# ADR 0002: Microkernel architecture and trusted computing base

Status: proposed (KOS-005, [#6](https://github.com/FZKML/fzkml-os/issues/6)).
Decision owner: maintainer. Approval: pending.

Scope and claims: [ADR 0001](0001-scope-and-independence.md) (KOS-002,
[#3](https://github.com/FZKML/fzkml-os/issues/3)), proposed in
[#116](https://github.com/FZKML/fzkml-os/pull/116). Every claim this ADR
allows (isolation, TCB) is read against ADR 0001 D4. If ADR 0001 changes the
scope (for example, by rejecting the separate repository), this ADR is
revisited.

Review: maintainer approval. No independent reviewer has been appointed for
this repository. This ADR has been reviewed only by its author and the
maintainer.

## Question

Which mechanisms run in the kernel, and which run as user-space services?
Which components must be trusted for an isolation claim to hold, and where
does the hardware limit what the kernel can enforce?

## Decision

**FZKML OS uses a hybrid microkernel, written in Rust.** The kernel runs in
ring 0 and holds only:

| In the kernel | What it covers |
|---|---|
| Address spaces | Page tables, mapping and unmapping, user/kernel separation, page-fault delivery |
| Threads and scheduling | Thread objects, context switch, one scheduling policy (fixed priority with round robin) |
| IPC | Synchronous endpoints with bounded messages, asynchronous notifications, shared-memory regions |
| Capabilities | Per-process capability tables, transfer, derivation with reduced rights, revocation |
| Interrupts and exceptions | IDT, local APIC and I/O APIC, delivery of device interrupts to drivers as notifications |
| Timer and clock | One timer source for preemption, a monotonic clock |
| Physical memory | Frame allocation for kernel objects and user memory, charged to the requesting process's quota |
| Boot handoff | Validating BootInfo v1 (ADR 0003), taking ownership of memory from the loader, starting `init` |
| Diagnostic console | Serial and early framebuffer output for panics and the kernel log, until a console service exists |

**Everything else runs as an isolated user-space service,** in ring 3 with
its own address space and only the capabilities it was given. That covers:

- device drivers;
- the network stack (`netd`);
- filesystems and persistence;
- cryptography and key custody (`cryptod`);
- the verifier (`verifyd`);
- the AI runtime (`model-runtime`);
- the shell and any user interface;
- the federated-runtime roles.

**Why "hybrid".** The design follows the microkernel rule that policy lives in
user space. It deliberately keeps four policies in the kernel that a minimal
microkernel such as seL4 leaves to user space:

1. scheduling policy;
2. physical-memory allocation, with quotas, instead of user-managed untyped
   memory;
3. the boot handoff;
4. a diagnostic console.

Each one keeps the first gates reachable for a small team. Each is listed
under open questions below, with the issue that may move it out.

**The trusted computing base is inventoried below.** Every isolation claim
names the TCB it depends on.

**Until IOMMU isolation is evidenced, a driver that can make a device
bus-master, and that device, are trusted.** An isolation claim made before
that point says so, and names those drivers.

## Context

- The roadmap and the audit (G2) require isolated user programs. One can
  fault and be restarted while its peer survives, and access to kernel pages
  or to endpoints a program has no capability for must fail. That needs
  hardware privilege separation and a kernel that mediates all authority.
- The workload is FZKML: a verifier, a prover, federated roles and model
  inference. None of it needs to run in ring 0. Most of its attack surface is
  parsers, network input and model files. Containing those in separate
  address spaces is the point of the design.
- The team is small, and the kernel's unsafe code must be reviewed line by
  line (docs/UNSAFE-POLICY.md, KOS-008). The kernel has to stay small enough
  for that review to happen.
- Nothing in this repository is formally verified. Choosing a microkernel
  shape makes the TCB smaller and easier to see. It does not make the kernel
  correct.

## Boot path

Two loaders, one kernel. The same kernel ELF is loaded on both paths, and its
hash is the G1 check (KOS-113, [#30](https://github.com/FZKML/fzkml-os/issues/30)).
Dashed boxes stay resident and keep running after the kernel starts.

```mermaid
flowchart TD
    PWR["Power on or reset"] --> UCODE["CPU microcode<br/>vendor-signed, applied by firmware"]
    UCODE --> FW{"Platform firmware"}

    FW -->|"UEFI"| UEFI["UEFI firmware<br/>(OVMF in QEMU)"]
    FW -->|"legacy BIOS or CSM"| BIOS["BIOS firmware<br/>(SeaBIOS in QEMU)"]

    UEFI --> UL["FZKML UEFI loader<br/>BOOTX64.EFI, KOS-104"]
    BIOS --> BL["FZKML BIOS loader<br/>boot sector and stages, KOS-106"]

    UL --> LOAD
    BL --> LOAD
    LOAD["Load kernel ELF from the shared disk image (KOS-105)<br/>bounded ELF parse, page tables, long mode<br/>build BootInfo v1 (ADR 0003)"]

    LOAD -->|"UEFI path: ExitBootServices first"| KENTRY["Kernel entry<br/>identical kernel ELF on both paths"]

    KENTRY --> VALID{"Validate BootInfo<br/>(KOS-107)"}
    VALID -->|"invalid or wrong version"| HALT["Diagnostic on serial, then halt"]
    VALID -->|"valid"| KINIT["CPU setup, frame allocator,<br/>interrupts, timer"]
    KINIT --> INIT["init and supervisor<br/>(from the initramfs, KOS-310)"]
    INIT --> SVC["Drivers and services,<br/>each started with only its capabilities"]

    SMM["SMM handlers<br/>(firmware, resident)"]:::resident
    MGMT["Management controllers<br/>ME/CSME, PSP, BMC"]:::resident
    FW -.-> SMM
    FW -.-> MGMT

    classDef resident stroke-dasharray: 5 5
```

What each stage trusts:

| Stage | Runs at | Trusts | Hands on |
|---|---|---|---|
| Microcode and firmware | Before us; SMM and management controllers stay resident | — | Memory map, ACPI tables, boot device |
| UEFI loader | Ring 0, UEFI boot services | Firmware, for the memory map, disk reads and framebuffer | BootInfo v1 and the kernel image, after `ExitBootServices` |
| BIOS loader | Real mode, then protected and long mode | Firmware, for INT 13h disk reads and the E820 memory map | BootInfo v1 and the kernel image |
| Kernel | Ring 0 | The loader, for the image and BootInfo, which it validates but cannot verify until signed boot exists (KOS-702) | Capabilities to `init` |
| `init` | Ring 3 | The kernel | A chosen subset of its capabilities to each service |

The kernel does not call UEFI runtime services. That way, no firmware code
runs on the kernel's behalf after boot, although SMM handlers still run
whenever the platform triggers them. This is a recommended default; see open
questions.

## Runtime trust boundaries

```mermaid
flowchart TB
    subgraph HW["Hardware and firmware: trusted, not ours, not inspectable"]
        CPU["CPU and microcode"]
        SMMR["SMM firmware"]
        MGMTR["ME/CSME, PSP, BMC"]
        DEV["DMA-capable devices<br/>NIC, storage controller"]
        MEM[("Physical memory")]
    end

    subgraph R0["Ring 0: FZKML kernel (TCB)"]
        K["Address spaces, threads, scheduler, IPC,<br/>capabilities, interrupts, timer, frame allocator"]
    end

    subgraph DMA["Ring 3, trusted until IOMMU isolation is evidenced"]
        BLK["Block or storage driver"]
        NICD["Network driver"]
    end

    subgraph AUTH["Ring 3, trusted for the authority it hands out"]
        INIT2["init and supervisor"]
        KEYS["cryptod, key custody<br/>(trusted for key secrecy only)"]
    end

    subgraph UNTRUSTED["Ring 3, contained by capabilities"]
        NETD["netd"]
        FS["VFS and persistence"]
        VER["verifyd"]
        MODEL["model-runtime"]
        ROLES["Federated roles and workloads"]
    end

    K ==>|"MMIO, IRQ and DMA-buffer capabilities"| DMA
    K ==>|"all initial capabilities"| INIT2
    INIT2 -->|"delegates subsets"| DMA
    INIT2 -->|"delegates subsets"| KEYS
    INIT2 -->|"delegates subsets"| UNTRUSTED

    UNTRUSTED <-->|"IPC through kernel endpoints only"| DMA
    UNTRUSTED <-->|"IPC through kernel endpoints only"| KEYS

    BLK --- DEV
    NICD --- DEV
    DEV -.->|"bus-master DMA:<br/>any address until IOMMU"| MEM
    SMMR -.->|"reads and writes any memory"| MEM
    MGMTR -.->|"independent DMA"| MEM
```

A thick arrow is authority the kernel grants. A dashed arrow is access the
kernel cannot stop.

A compromised service in the bottom group can use the capabilities it holds
and nothing else. A compromised driver in the DMA group can program its
device to read or write any physical memory, which includes the kernel. The
kernel's isolation guarantees therefore do not cover the DMA group until the
IOMMU is in use.

## Trusted computing base

"Trusted" means that if this component is wrong or malicious, the isolation
claim fails. It does not mean the component has been checked. Different claims
have different TCBs. The table marks which claims each component is in the
TCB for.

| Component | Why it is trusted | In the TCB for | What we do about it | Where |
|---|---|---|---|---|
| CPU and microcode | Enforces privilege levels and paging; microcode is vendor-signed and opaque | Everything | Record CPU model and microcode revision for every physical run | KOS-003 ([#4](https://github.com/FZKML/fzkml-os/issues/4)), ADR 0005 |
| Platform firmware (UEFI or BIOS), including option ROMs | Runs first; produces the memory map and ACPI tables; can leave code resident | Everything | Record vendor and revision; do not call runtime services; validate what it hands over | KOS-003, KOS-104, KOS-106 |
| SMM handlers | Run in a mode above ring 0, at any time, with access to all memory | Everything | Nothing can be done in software; recorded as part of the firmware revision | KOS-003 |
| Management controllers (Intel ME/CSME, AMD PSP, BMC) | Separate processors with their own DMA and network access | Everything | Record whether present and how configured on the reference board | KOS-003 |
| QEMU, OVMF and SeaBIOS | Emulate the CPU, devices and firmware for emulator runs | Emulator results only | Pinned and hashed (tools/qemu/pins.json); an emulator result is never a hardware claim | KOS-011, KOS-009 |
| Loaders (UEFI and BIOS) | Ring 0 before the kernel; build its page tables and BootInfo | Everything | Allow-listed unsafe code with an inventory; bounded ELF parser; BootInfo validated by the kernel | KOS-104, KOS-106, KOS-008 |
| Kernel, and every crate linked into it | Ring 0; enforces all isolation | Everything | Small scope (this ADR); unsafe policy and inventory; guest-class dependencies reviewed for unsafe code | KOS-008, KOS-009 |
| Drivers holding a DMA capability | Can program a bus-mastering device to reach any memory | Everything, until IOMMU isolation is evidenced | Run in ring 3 anyway, so a bug that does not involve DMA is still contained; bounded, pinned DMA buffers from the kernel; named in every isolation claim | KOS-401 ([#63](https://github.com/FZKML/fzkml-os/issues/63)), KOS-402 |
| DMA-capable devices and their firmware | The device itself performs the DMA; NIC and storage firmware is opaque | Everything, until IOMMU isolation is evidenced | Record PCI IDs and firmware versions; decide which device firmware may be redistributed | KOS-003, KOS-401 |
| `init` and supervisor | Receives every initial capability and decides who gets what | Authority distribution | Small, declarative service manifest; no network or parsing of untrusted input | KOS-310 ([#53](https://github.com/FZKML/fzkml-os/issues/53)) |
| `cryptod` and key custody | Holds signing and session keys | Key secrecy and signatures only; not other services' isolation | Separate service with no device access; keys never leave it | KOS-409, KOS-507 |
| Build toolchain and dependencies | rustc, LLVM and crates produce every binary above | Everything | Pinned toolchain; dependency ledger and cargo-deny; reproducible builds later | KOS-004, KOS-009, KOS-704 |

**Not in the TCB for isolation:** `netd`, the VFS and persistence services,
`verifyd`, `model-runtime`, the shell, the federated roles and any workload. If
one is compromised, the attacker has its capabilities, and no others. Each can
still be in the TCB of a specific result. For example, a verification receipt
is only as good as `verifyd`, and ADR 0005 already requires that a result name
the binary that produced it.

## Hardware boundary: interrupts, MMIO and DMA

How the kernel hands device access to a ring-3 driver. The details belong to
ADR 0009 (KOS-401). This ADR fixes the shape:

- **Interrupts.** The kernel owns the IDT and the interrupt controllers. A
  device interrupt is masked, then delivered to the driver holding that IRQ's
  capability as a notification. The driver acknowledges it with a syscall,
  which unmasks the line. A driver never touches the interrupt controller.
- **MMIO.** The PCI service (KOS-403) enumerates devices. The kernel maps a
  device's register ranges into one driver's address space, and only through
  a device-memory capability. Those pages are never mapped as ordinary memory,
  and never into a second process.
- **Port I/O.** It is granted per port range, through the TSS I/O permission
  bitmap, only to the driver that needs it.
- **DMA buffers.** The kernel allocates them from a bounded per-driver quota
  and pins them. It tells the driver their physical addresses.

**Without an IOMMU, none of this restrains the device.** A driver can write any
physical address into a descriptor, and the device will use it. MSI writes can
also be forged without interrupt remapping. Therefore:

1. Until the kernel programs the IOMMU (Intel VT-d or AMD-Vi) and a negative
   test shows that a device's DMA to an unmapped page is blocked on that
   machine, every driver with a DMA capability and its device are in the TCB.
2. Each isolation claim lists those drivers, for example: "isolation holds
   for all services except `virtio-blk` and its device, which are trusted
   (no IOMMU)".
3. A QEMU IOMMU result shows only that QEMU's IOMMU model blocks DMA. On
   physical hardware, the evidence has to come from the reference board (ADR
   0005).

Even with an IOMMU, firmware SMM and management controllers stay outside the
kernel's control. No claim in this repository may say otherwise.

## seL4 as a reference

seL4 and its [Rust userspace](https://docs.sel4.systems/projects/rust/)
are an **architectural reference only**. This design borrows:

- endpoints and notifications as the only IPC primitives;
- device interrupts delivered as notifications;
- drivers in user space;
- authority that is explicit and held as capabilities;
- revocation through derivation trees.

**None of seL4's assurance transfers.** Its proofs of functional correctness,
integrity and confidentiality cover seL4's own C implementation, on specific
configurations and hardware, under stated assumptions. They say nothing
about this kernel, which is a different program in a different language with
a different object model. Nothing in this repository may cite seL4's proofs,
or its use of capabilities, as evidence about FZKML OS.

## Alternatives considered

| Alternative | Why not |
|---|---|
| **Monolithic Rust kernel**, with drivers, network stack and filesystems in ring 0 | Faster to bring up, but every driver bug and every malformed packet runs in ring 0. Rust's memory safety does not make that code part of a smaller TCB (docs/UNSAFE-POLICY.md). The G2 isolation demonstration would not be meaningful. |
| **A minimal microkernel in the seL4 mould**: untyped memory managed by user space, scheduling contexts, no policy in the kernel | The smallest kernel, but the largest design and ABI surface before the first gate, and user-level memory management is hard to get right without proofs. Its ideas are adopted where cheap (capabilities, notifications); moving more policy out is left open (see open questions). |
| **Run on seL4 itself**, with FZKML services on its Rust userspace | The strongest alternative on assurance grounds: a verified kernel for its supported configurations. It conflicts with the charter's requirements for an FZKML kernel and for BIOS and UEFI paths booting the same FZKML kernel. It would also make this repository's kernel work a port. Recorded so ADR 0001 can revisit it if the charter changes. |
| **Unikernel or library OS**: one address space, the workload linked with the kernel | No isolation between federated roles, the verifier and the model runtime, which G2 requires. |

## Consequences

- **IPC is on hot paths.** Storage and network traffic cross address spaces
  at least twice. G2 (KOS-312, [#55](https://github.com/FZKML/fzkml-os/issues/55))
  measures IPC latency, and G4 and G5 measure throughput. If a path is too
  slow, shared-memory capabilities (KOS-307) are the first remedy. Moving a
  service into the kernel is not.
- **Drivers can be restarted.** A driver that crashes without corrupting
  memory through DMA can be restarted by the supervisor, as other services
  can.
- **The kernel ABI is a long-lived interface.** Syscall numbers, message
  formats and capability types are fixed by ADR 0008 (KOS-302) and
  versioned.
- **The kernel stays small enough to review.** Its scope is the table above.
  Adding a mechanism to the kernel needs an amendment to this ADR.
- **Allow-listed unsafe code.** The kernel, the loaders and the
  memory, synchronisation and device-access crates are the crates expected
  to join the unsafe allow-list (docs/UNSAFE-POLICY.md). Everything else in
  user space stays unsafe-free.
- **Single core first.** The kernel starts on one core (G2). SMP (KOS-211)
  adds per-CPU run queues and changes nothing in the kernel/user split.

## Open questions

Each has a recommended default, which applies unless the named decision
changes it.

| Question | Recommended default | Decided in | Evidence needed | Needed before |
|---|---|---|---|---|
| Who allocates memory for kernel objects? | Kernel heap and frame allocator, with a per-process quota charged at creation | ADR 0007 (KOS-301, [#44](https://github.com/FZKML/fzkml-os/issues/44)) | Quota exhaustion test: one process cannot starve another | G2 |
| Does the kernel call UEFI runtime services (time, variables, reset)? | No. The clock comes from the platform timer, and reset uses ACPI or the keyboard controller | ADR 0004 (KOS-007, [#8](https://github.com/FZKML/fzkml-os/issues/8)) | — | G1 |
| ACPI: static tables only, or an AML interpreter? | Static tables only (MADT, HPET, MCFG); no AML interpreter, so no ACPI power management yet | ADR 0009 (KOS-401) | Boots on the reference board without AML | G1 on hardware |
| Where does the console live after boot? | Kernel keeps a log ring buffer and serial panic output; an interactive console is a user-space service | ADR 0008 (KOS-302) | — | G2 |
| Scheduling policy in the kernel? | Yes: fixed priority with round robin; budgets and deadlines are deferred | ADR 0006 (KOS-201, [#32](https://github.com/FZKML/fzkml-os/issues/32)) | Progress measurement in G2 | G2 |
| When is the IOMMU used? | Designed in ADR 0009; implemented before any claim about driver isolation | ADR 0009 (KOS-401) | Negative DMA test on the reference board | First claim of driver isolation |
| Is the reference board's management controller disabled or isolated? | Record its state; make no claim about it | KOS-003 ([#4](https://github.com/FZKML/fzkml-os/issues/4)) | Board record | G1 on hardware |

## What this ADR does not decide

- The BootInfo layout (ADR 0003).
- The UEFI and BIOS boot strategy (ADR 0004).
- Memory management (ADR 0006).
- The capability model (ADR 0007).
- The syscall and IPC ABI (ADR 0008).
- Driver isolation details (ADR 0009).
- Secure boot, measured boot and attestation (ADR 0014; KOS-702, KOS-705).
  Those are separate claims with separate evidence.
- Other architectures. The ARM64 and RISC-V ports (KOS-711, KOS-712)
  inherit the kernel/user split, but need their own TCB inventory: their
  firmware is different (OpenSBI, for example).
