# ADR 0009: Driver isolation, HAL and DMA trust

Status: accepted (KOS-401, [#63](https://github.com/FZKML/fzkml-os/issues/63)).
Decision owner: maintainer. Approval: given by the maintainer merging the pull
request that set this line.

Required review: maintainer approval. No independent reviewer has been
appointed ([ADR 0001](0001-scope-and-independence.md), U1).

Related records:

- scope and claims: [ADR 0001](0001-scope-and-independence.md);
- the hardware boundary and the TCB: [ADR 0002](0002-microkernel-and-tcb.md),
  "Hardware boundary: interrupts, MMIO and DMA", which fixes the shape this
  ADR fills in;
- DMA memory management: [ADR 0006](0006-memory.md), "DMA region policy";
- capabilities and revocation: [ADR 0007](0007-capabilities.md);
- syscalls, reports and StartInfo: [ADR 0008](0008-process-and-ipc-abi.md).

**This ADR is the test oracle for:**

- device capabilities, KOS-402 ([#64](https://github.com/FZKML/fzkml-os/issues/64));
- the PCI service, KOS-403 ([#65](https://github.com/FZKML/fzkml-os/issues/65));
- the VirtIO and physical drivers: KOS-404 ([#66](https://github.com/FZKML/fzkml-os/issues/66)),
  KOS-405 ([#67](https://github.com/FZKML/fzkml-os/issues/67)),
  KOS-502 ([#77](https://github.com/FZKML/fzkml-os/issues/77)) and
  KOS-503 ([#78](https://github.com/FZKML/fzkml-os/issues/78)).

Where an implementation and this document disagree, the implementation is
wrong, or this document is amended first.

## Question

What does a user-space driver hold, who gives it that, and what can it still
damage? How do services use a disk or a network card without depending on one
driver? What happens to the device, its memory and its clients when a driver
crashes? What may be claimed about isolation before an IOMMU is in use?

## Decision

**Decision:**

1. **Every device driver is a ring-3 process.** It holds capabilities to its
   own device's registers, interrupts and DMA memory, and nothing else. The
   kernel drives only the devices listed in "What the kernel keeps".
2. **One service, `driver-manager`, owns the PCI bus** (KOS-403). It alone can
   reach PCI configuration space. It starts each driver, is its supervisor,
   and owns its DMA memory.
3. **PCI devices interrupt with MSI or MSI-X only, or are polled.** Legacy
   INTx is not used.
4. **DMA memory can be created only through a new capability, `DmaPool`,**
   which only `driver-manager` holds. A driver gets finished buffers.
5. **DMA memory outlives the driver.** After a crash, `driver-manager` stops
   the device, clears the same buffers and gives them to the new instance.
6. **Until an IOMMU is in use and tested on the machine in question, every
   bus-mastering driver, its device and `driver-manager` are in the TCB.**
   Every isolation claim names them.
7. **Services use devices through `fzkml-hal` traits** for block, network and
   console devices. The same trait is implemented by the driver and by a
   client that reaches it over IPC.
8. **A restart is visible.** Clients learn that the driver restarted, and must
   treat everything that was in flight as unknown.

## What the kernel keeps

This answers ADR 0007's C6. The kernel drives these itself and never gives out
a capability that covers them:

| Resource | Why |
|---|---|
| Local APIC and I/O APIC pages; the MSI address range `0xFEE0_0000`–`0xFEEF_FFFF` | A write there raises any interrupt |
| HPET page, or PIT ports `0x40`–`0x43` and `0x61` | The kernel's clock and timer |
| PIC ports `0x20`–`0x21`, `0xA0`–`0xA1`, and `0x4D0`–`0x4D1` | Interrupt routing |
| COM1, ports `0x3F8`–`0x3FF` | Backs `KernelLog` (ADR 0008) |
| IOMMU registers (DMAR or IVRS) | They will enforce isolation from drivers |
| Port `0xB2`–`0xB3` | Raises a system-management interrupt: runs firmware code we do not control |
| The framebuffer, if BootInfo has one | Panic output. D8 asks when it is released |

**Everything else is described to `init` as follows.**

- **Ports.** The remaining ranges of `0x0000`–`0xFFFF`, one `IoPortRange`
  each. The PCI configuration ports `0xCF8`–`0xCFF` are a range of their own.
  That range includes the reset port `0xCF9`, so holding it means being able
  to reset the machine.
- **Memory.** One `MmioRegion` for each physical range that **no** memory-map
  entry covers, below the CPU's physical address width, less the pages above.
  Addresses in an entry of any kind, `Reserved` included, are not given out:
  a device register block that firmware placed inside one is refused.
- **PCI configuration space (ECAM).** One `MmioRegion` for each range in the
  ACPI MCFG table, even when the memory map marks it `Reserved`.
- **Interrupts.** One `Irq` for each I/O APIC input the kernel does not use,
  and a pool of MSI `Irq` objects ("Interrupts").

These gaps also contain chipset registers that no table describes. Whoever
holds a whole range can reach them. This is why only `init` and
`driver-manager` do, and why both are in the TCB.

**ACPI: static tables only.** This confirms ADR 0002's default: MADT, HPET and
MCFG now, DMAR or IVRS with the IOMMU, and no AML interpreter. Three things
follow: no INTx routing (below), no ACPI power-off, and no hot-plug.

## Who holds what

```mermaid
flowchart TD
    K["Kernel"] -->|"all device ranges, DmaPool"| I["init"]
    I -->|"PCI configuration space,<br/>device ranges, MSI pool, DmaPool"| M["driver-manager"]
    M -->|"this device's registers,<br/>its MSI vectors, finished DMA buffers"| D1["block driver"]
    M -->|"the same, for its device"| D2["network driver"]
    D1 <-->|"fzkml-hal over IPC"| S["services"]
    D2 <-->|"fzkml-hal over IPC"| S
```

| Process | Holds | Does not hold |
|---|---|---|
| `init` | Everything the kernel gives out. It passes on all device authority at start, and keeps its own capabilities so that it can revoke | — |
| `driver-manager` | PCI configuration space, the device ranges, the MSI pool, `DmaPool`, and every driver's `Process` | Client data |
| A driver | Windows on its own device's BARs; its `Irq`s; its DMA buffers, each mapped with a known physical address; the endpoint it serves | PCI configuration space, `DmaPool`, any other device |
| A client | `SEND` on the driver's endpoint, and a memory region it shares with the driver | Any device or DMA capability, any physical address |

**Matching.** `driver-manager` matches PCI vendor and device IDs, or a class
code, against a static manifest in the initramfs. A device with no entry gets
no driver, and its bus mastering stays off. There is no driver loading at run
time.

**Rules for `driver-manager`:**

- At start, it clears **Bus Master Enable** on every PCI function except
  bridges, before it starts any driver. It sets the bit for one function only
  when that function's driver is about to start.
- It uses the BAR addresses firmware assigned. A device with an unassigned BAR
  is not supported in v0.
- **BARs smaller than a page.** If any other device's registers share the
  page, the driver is not started: a mapping cannot be narrower than 4 KiB.
- A driver asks it by IPC for the few configuration-space changes a device
  needs. It accepts a fixed list and never writes a value a driver chose to
  a BAR, to the command register or to an MSI capability.

## Interrupts

**Why no INTx.** Which I/O APIC input a PCI device's INTx pin reaches is
described only in AML (`_PRT`), which we do not interpret. The "interrupt
line" register holds what firmware set up for the legacy PIC, not an I/O APIC
input. Guessing would work on some machines and misroute on others. MSI and
MSI-X need no routing table. `driver-manager` therefore sets **Interrupt
Disable** on every function. A device with neither MSI nor MSI-X is polled,
or not supported.

**MSI objects.** At boot, the kernel creates a fixed pool of `Irq` objects for
MSI (32 by default, D3), each with an interrupt vector of its own.

- In StartInfo, `base` for an MSI `Irq` carries the message `driver-manager`
  must program: the address in the low 32 bits, the data in the high 32 bits.
  For an I/O APIC input the high half is zero. The two cannot be confused,
  because the data of an MSI always holds a vector, and no vector is zero.
- `driver-manager` writes the message into the device's MSI capability or
  MSI-X table, then gives the `Irq` to the driver.
- **An MSI-X table is part of the device's own registers.** `driver-manager`
  maps that page, writes it and unmaps it before the driver starts. It then
  leaves the page out of the driver's window if the driver needs nothing else
  on it. Otherwise the driver can rewrite the table and forge interrupts,
  which only interrupt remapping prevents ("With the IOMMU").

**Delivery** is ADR 0008's `irq_bind` and `irq_ack`, with one difference:

| | I/O APIC input | MSI |
|---|---|---|
| On interrupt | The kernel masks the input, then signals | The kernel signals, and marks the `Irq` unacknowledged |
| Another one before `irq_ack` | Cannot arrive: masked | Remembered, not signalled |
| `irq_ack` | Unmasks | Signals again if one was remembered |
| Unbound | Masked | Dropped |

An MSI cannot be masked from the kernel's side. A faulty device can therefore
cost the kernel one short handler run per message, for as long as its driver
runs. v0 has no interface that reports such a storm.

**Drivers must not rely on one signal per event.** Signals are coalesced
(ADR 0008), so after each wait a driver drains its queues until they are
empty.

## DMA

**Creating DMA memory** (ADR 0007's C9). A new object type, `DmaPool`, is
created by the kernel at boot. Only a holder of `CONTROL` on it can create a
`MemoryRegion` with the `dma` attribute, through one new syscall that also
returns the region's physical address. The region is contiguous, zeroed and
pinned, up to 4 MiB, with an optional address limit (ADR 0006).

**Who pays.** The region is charged to the process named in the call, which in
practice is `driver-manager`. It reads each driver's bound from its manifest,
and refuses to start a driver whose buffers do not fit. **This is the
"per-driver DMA quota" of ADR 0006:** `driver-manager` enforces it per driver,
and the kernel enforces `driver-manager`'s own quota.

**Who learns physical addresses.** `driver-manager`, from the syscall, and the
driver it tells. Clients never do.

**Clients' memory is never given to a device.** A driver copies between the
client's shared region and its own DMA buffer. That costs one copy per
transfer. In return, a client's region can be revoked at any moment without
stopping a device, and a device can reach only buffers its own driver was
given, once an IOMMU enforces that. D4 asks when to revisit it.

**When DMA memory is freed** (ADR 0007's C7, ADR 0006's M6). A `dma` region
that is destroyed is **quarantined until reboot**, always. The normal path
never destroys one, because `driver-manager` keeps the regions across driver
restarts.

### Trust before the IOMMU

A bus-mastering device can read and write all of physical memory, and its
driver decides where. Ring 3 does not change that. It still contains every
driver bug that does not involve a wrong DMA address.

**Until the conditions below are met on a machine, every isolation claim about
that machine carries this sentence, with the names filled in:**

> Isolation holds for all processes except `init`, `driver-manager` and these
> drivers, which are trusted together with their devices because no IOMMU is
> in use: *list*.

A claim that leaves it out is wrong, whatever tests passed. A system with no
bus-mastering driver running says "none", and shows that Bus Master Enable was
clear on every function other than bridges.

### With the IOMMU

This is design only. It is implemented before the first claim that a driver is
isolated (ADR 0002). All of the following are required:

1. **Deny by default.** The kernel turns translation on with every device
   blocked, before `init` starts.
2. **One domain per driver.** Only that driver's DMA regions are mapped in it.
   Memory leaves the domain, and the IOMMU's cached translations are
   invalidated, before it is used for anything else.
3. **Interrupt remapping is on.** Without it, a device can forge any MSI by
   writing to the MSI address range.
4. **Groups, not devices.** PCI functions that can reach each other without
   passing the IOMMU are one group, and go to one driver.
5. **Address Translation Services stay off,** so a device cannot claim that an
   address is already translated.
6. **Firmware's reserved ranges are listed.** Some machines require
   identity mappings for certain devices (RMRR). A device that has one is
   named in the claim, or gets no driver.
7. **A negative test passes on that machine:** a device told to write to a
   page outside its domain does not change it, and the kernel reports the
   fault. A pass under QEMU counts for QEMU only.

System-management mode and management controllers (the BMC, Intel ME) stay
outside all of this (ADR 0002).

## `fzkml-hal`

`fzkml-hal` is a `no_std` crate without `unsafe`. It defines one trait per
device class, one IPC protocol per trait, and for each trait:

- a **server loop** that serves any implementation of the trait on an endpoint;
- a **client** that implements the same trait by calling that endpoint;
- a **fake** in host memory, with fault injection, for tests.

A service is written against the trait. It cannot tell a VirtIO disk from an
NVMe disk, or either from the fake. The shape of the traits (names may change
in the crate; the guarantees may not):

```rust
pub trait Block {
    fn info(&self) -> BlockInfo; // block size, block count, write cache, read-only
    fn read(&mut self, first: u64, buf: &mut [u8]) -> Result<(), BlockError>;
    fn write(&mut self, first: u64, buf: &[u8]) -> Result<(), BlockError>;
    fn flush(&mut self) -> Result<(), BlockError>;
}

pub trait Network {
    fn info(&self) -> NetworkInfo; // MAC address, largest frame
    fn link(&mut self) -> Result<Link, NetworkError>;
    fn send(&mut self, frame: &[u8]) -> Result<(), NetworkError>;
    fn receive(&mut self, buf: &mut [u8]) -> Result<Option<usize>, NetworkError>;
}

pub trait Console {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, ConsoleError>;
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, ConsoleError>;
}
```

**Block guarantees:**

- A request covers whole blocks and either succeeds completely or returns an
  error. After a failed write, the affected blocks may hold old data, new data
  or a mix of whole blocks. Whether one block can tear is a property of the
  device, and is recorded, not assumed.
- **A successful `write` is not durable. Only a successful `flush` is,** and
  only for writes that completed before it was called. `write cache` in
  `BlockInfo` says whether the device reports a volatile cache.
- What the device itself promises about `flush` is recorded per device
  (KOS-405). Only power-cut tests on that device support a durability claim
  (KOS-411).
- A failed `flush` means that every write since the last successful one is in
  doubt. Calling `flush` again and getting success does not repair that.

**Network guarantees:** none about delivery. Frames may be lost, repeated or
reordered. `send` returns `WouldBlock` when the queue is full, and never
drops a frame silently. `receive` returns `None` when nothing is waiting. A
notification tells the client when to try again.

**Console:** for a user-space console (KOS-707). The kernel log does not use
it.

**Common rules:**

- **Every error enum includes** `Restarted` ("Crash and restart"), `Gone` (the
  device is no longer usable) and `Device` (it reported a failure).
- **Requests are bounded.** Each class has a largest transfer and a fixed
  number of outstanding requests. v0 handles one request at a time per
  client (D5).
- **Nothing from outside is trusted.** The driver reads each request once, and
  checks it before use. It also checks everything the device writes, such as
  lengths, indices and completion IDs, before using it: a malfunctioning
  device must not cause a wrong memory access in the driver.
- **Clients are told apart by badge.** Which client may use which blocks is
  the driver's policy, set by its manifest. v0 gives each disk to one client.

## Crash and restart

`driver-manager` creates the endpoint each driver serves, gives the driver
`RECEIVE`, and gives clients `SEND`. The endpoint therefore outlives the
driver, and clients keep the capability they have.

When a driver faults, exits, or stops answering (D6), `driver-manager`:

1. **Kills the process.** The kernel unmaps its registers and buffers, unbinds
   its interrupts and clears its ports before the call returns (ADR 0007). A
   client whose request had been received gets `ObjectDestroyed`. A client
   still waiting to send keeps waiting.
2. **Stops the device.** It clears Bus Master Enable, waits up to a fixed time
   for the function to report no pending transactions, then resets the
   function (function-level reset, where the device has it). Until this step
   ends, the device may still write to its DMA buffers. That is harmless,
   because they still exist and nothing else uses them.
3. **Gives up if it cannot stop it.** The device is marked failed, bus
   mastering stays off, its buffers are never reused, and clients get `Gone`.
4. **Clears the DMA buffers.**
5. **Checks the restart budget** (3 restarts in 60 s by default, D7). Over
   budget, the device is marked failed as in step 3.
6. **Starts a new process** with the same capabilities and the next
   **generation** number.

**What a client sees.** Each reply carries the generation. The client library
turns `ObjectDestroyed`, or a changed generation, into `Restarted`, exactly
once per restart, on the next call. After `Restarted`:

- **a request that was in flight may or may not have happened;**
- **block:** every write since the last successful `flush` is in doubt, as
  after a power cut. The storage service (KOS-408) handles both with the same
  recovery code;
- **network:** queued frames are lost, and the link may have to come up again.

The library never retries by itself. Only the service knows whether repeating
a request is safe.

**A failure of `driver-manager` itself is not recoverable in v0.** Its drivers
are its child processes and die with it. The DMA regions are quarantined, and
devices may still be running. `init` reports it and does not start it again.
Services that need no device keep running.

**What restart does not cover:** a driver that has already corrupted memory
through DMA. Without an IOMMU, a clean restart is not evidence that nothing
else was damaged.

## Changes to ADR 0007 and ADR 0008

The KOS-402 pull request makes these changes in the ADRs, in `fzkml-abi` and
in the kernel together, as ADR 0008's compatibility policy requires. The
numbers are reserved here.

| Where | Change |
|---|---|
| ADR 0007, object types | Code 11, `DmaPool`: created by the kernel at boot, no badge or window, never destroyed during a boot. Rights: `COPY`, `CONTROL` |
| ADR 0008, syscalls | Number 60, `dma_create`: a0 process slot to charge (`CREATE`); a1 pool slot (`CONTROL`); a2 destination slot; a3 size in pages; a4 highest allowed physical address, or 0 for no limit. Result r0: the physical address |
| ADR 0008, StartInfo | `base` of an `Irq` entry: an I/O APIC input, or an MSI message as in "Interrupts" |
| ADR 0008, "Devices (56–59)" | The MSI column of the table in "Interrupts" |
| ADR 0006, DMA quota | Enforced per driver by `driver-manager`; the kernel charges `driver-manager` |

## Evidence required

| Property | Test | Issue |
|---|---|---|
| A driver cannot reach registers outside its windows | Access faults; the driver is killed; its peer survives | KOS-402 |
| Two processes cannot map one device page | The second attempt returns `Busy` | KOS-402 |
| `dma_create` fails without the pool capability, and beyond the quota | One case per error | KOS-402 |
| An MSI that arrives before `irq_ack` is not lost | Two messages back to back give a signal after the acknowledge | KOS-402 |
| Bus mastering is off for every function without a running driver | Read back from configuration space after start, and after a kill | KOS-403 |
| No kernel-kept resource appears in any capability | Compare what `init` receives with the table above | KOS-402 |
| A killed block driver restarts and its client sees `Restarted` once | Kill during a write; the peer keeps answering | KOS-404 |
| A device that will not stop is not restarted | Fake device that never becomes idle | KOS-403 |
| Service code runs unchanged on two drivers | One test suite on the fake, VirtIO and the physical driver | KOS-404, KOS-405 |
| The IOMMU blocks a stray DMA write | The negative test above, on QEMU and on the reference board, as separate records | Before the first driver-isolation claim |

## Alternatives considered

| Alternative | Why not |
|---|---|
| **Drivers in the kernel** | ADR 0002 decided this. A driver bug would run in ring 0 |
| **Each driver reads its own configuration space** | One ECAM page belongs to one function, so it could be mapped separately. But writing it can move a BAR over other addresses, turn on bus mastering or redirect an MSI. One small trusted service is easier to review than every driver |
| **An AML interpreter, for INTx routing** | A large interpreter running firmware-supplied programs with hardware access, to support interrupts that current devices do not need |
| **The kernel enumerates PCI** | Puts a parser of device-supplied data in ring 0 |
| **Drivers own their DMA memory** | Every crash would quarantine it until reboot, so restarts would leak memory. Or the kernel would have to be told when a device is idle, which needs another trusted interface |
| **Devices write straight into client memory** | Saves a copy, but revoking a client's memory would then need the device stopped first, and clients would learn physical addresses |
| **Hide restarts from clients** | A lost write would look like a successful one. ADR 0001 D4 does not allow that kind of claim |
| **An asynchronous HAL from the start** | Queues and completions in every trait before any measurement shows that they are needed (D5) |
| **Wait for the IOMMU before writing drivers** | Blocks storage and networking for a long time. The honest statement above costs nothing |

## Open questions

Each has a recommended default, which applies unless the named owner decides
otherwise.

| # | Question | Recommended default | Owner | Evidence needed | Needed before |
|---|---|---|---|---|---|
| D1 | Accept `DmaPool` as a new object type, and syscall 60 | Yes. DMA authority should not come with ordinary memory authority | Maintainer | — | This ADR's approval |
| D2 | When is the IOMMU implemented? | Before the first driver-isolation claim. Not required for G4 | Maintainer | Negative DMA test on the reference board | First such claim |
| D3 | Size of the MSI pool | 32 | Session B | Vectors used on the reference board | KOS-402 |
| D4 | Zero-copy between clients and devices | No, until a measurement shows the copy limits a gate | Session B | Throughput with and without the copy | After G4 |
| D5 | More than one request in flight | No in v0 | Session D | NVMe and network throughput | KOS-405 |
| D6 | How a hung driver is detected | The client library's timeout: a client reports it to `driver-manager`, which asks the driver to answer within 1 s, and otherwise kills it | Session D | A hang test in KOS-404 | KOS-404 |
| D7 | Restart budget | 3 in 60 s, then failed until reboot | Session C, with KOS-310 | — | KOS-404 |
| D8 | When the kernel releases the framebuffer | Not in v0. An ADR for the desktop decides (KOS-713) | Maintainer | — | KOS-713 |
| D9 | A machine whose storage or network device has neither MSI nor MSI-X | Poll it | Session D | Capability list from the reference board | KOS-405, KOS-503 |

## Consequences

- KOS-402 adds one object type, one syscall and the MSI rules, and stays small:
  the kernel knows nothing about PCI except how to find ECAM.
- KOS-403 becomes security-critical. `driver-manager` is in the TCB, IOMMU or
  not, because it decides which device a driver gets.
- `fzkml-acpi` gains an MCFG parser in KOS-402, with a fuzz target.
- KOS-408 must treat `Restarted` like a power cut.
- The reference board's record (KOS-003) has to show MSI or MSI-X and
  function-level reset for its storage and network controllers.
- Each driver costs one extra copy, and at least two context switches, per
  request. G4 measures it.

## What this ADR does not decide

- The storage contract and format (ADR 0010, KOS-406), and the network
  architecture (ADR 0011, KOS-501).
- The manifest format (KOS-310).
- USB, graphics, audio, Wi-Fi and hot-plug (ADR 0001 D5).
- Which device firmware may be redistributed (ADR 0001 U4).
- Any claim that this design is correct. Nothing here has been implemented or
  tested yet.
