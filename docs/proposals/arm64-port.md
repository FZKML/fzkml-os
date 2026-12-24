# Plan: ARM64 port (KOS-711)

Status: **deferred by the maintainer** until gate G3
([#43](https://github.com/FZKML/fzkml-os/issues/43)). Issue:
[#107](https://github.com/FZKML/fzkml-os/issues/107). This is an inventory and
an order of work, so that the port can start quickly if it is authorised. No
port code exists. The inventory was made from `main` at 44a322f.

The target is QEMU `virt` with UEFI. A physical ARM64 server is separate work
with its own hardware record. RISC-V is in [riscv64-port.md](riscv64-port.md)
and reuses the inventory here.

## What already builds

Built on 2026-12-24 with the pinned toolchain 1.100.1, crate by crate. Nothing
was run.

| Crate | `aarch64-unknown-none`, `-softfloat` | `aarch64-unknown-uefi` | `riscv64gc`, `riscv64imac` (bare metal) |
|---|---|---|---|
| `fzkml-boot-info`, `fzkml-elf`, `fzkml-memory`, `fzkml-abi`, `fzkml-acpi`, `fzkml-allocator` | builds | builds | builds |
| `fzkml-paging` | builds | builds | builds |
| `fzkml-sync` | **fails** | builds, **but is wrong** | **fails** |

**Building is not working.** Two results matter:

- `fzkml-paging` builds everywhere and still writes x86-64 page-table entries.
- `fzkml-sync` picks its simulated interrupt flag for every target that is not
  bare-metal x86-64. On `aarch64-unknown-uefi` that compiles, and "interrupts
  disabled" would then disable nothing. On bare metal it fails only because
  `std` is missing. The port should make an unsupported target a clear compile
  error.

## Architecture assumptions in the code

### Assembly and CPU

| Where | Assumes | ARM64 needs |
|---|---|---|
| `boot/bios` | BIOS, real mode, E820 | Nothing. There is no BIOS path; the crate is not built |
| `boot/uefi/src/arch.rs` | CPUID, `CR3`, port I/O, the jump to the kernel | System registers, cache cleaning, a jump with the argument in `X0` |
| `kernel/src/arch.rs`, `serial.rs` | Port I/O, COM1 at 0x3F8, PIT | PL011 through mapped memory |
| `kernel/src/cpu.rs` | GDT, TSS, IDT, CPUID, SMEP and SMAP | None of these. `VBAR_EL1`, PXN, PAN |
| `kernel/src/exceptions.rs` | 256 stubs, 15 registers, `iretq` | A 16-entry vector table, 31 registers, `eret`, `ESR_EL1` and `FAR_EL1` |
| `kernel/src/irq.rs`, `fzkml-sync` | `sti`, `cli`, `hlt`, `RFLAGS.IF` | `DAIF`, `wfi` |
| `kernel/src/stack.rs`, `diag.rs` | `RSP`, `RBP` chain | `SP`, `X29` chain |
| `kernel/src/cpu.rs`, interrupt stacks | The CPU switches stacks for double faults | It does not. The entry code must detect an overflowed stack itself |

### Page tables

| Where | Assumes | ARM64 needs |
|---|---|---|
| `fzkml-paging` entry format | P, RW, US, NX, PWT, PCD | Different bits: AP, UXN, PXN, AF, shareability, a MAIR index |
| `fzkml-paging` intermediate entries | Present and writable, never NX | A separate table descriptor type |
| `kernel/src/vm.rs` | One root in `CR3`; the kernel half is copied into every address space | Two roots, `TTBR0` and `TTBR1`. The kernel half is shared without copying |
| Changing a live entry | Write it, then `invlpg` | Break-before-make: clear, `dsb`, `tlbi`, `dsb`, write |
| Memory types | PAT | `MAIR_EL1`; device memory as nGnRE |
| Loading code | Caches agree by themselves | Clean the data cache and invalidate the instruction cache after copying the kernel |

The addresses in ADR 0003 and ADR 0006 (physmap at `0xFFFF_8000_0000_0000`,
kernel in the top 2 GiB) also fit a 48-bit `TTBR1` range with 4 KiB pages. The
layout can stay.

### Interrupts and time

| Where | Assumes | ARM64 needs |
|---|---|---|
| `kernel/src/apic.rs` | 8259, local APIC, I/O APIC, ISA IRQs | GICv3: distributor, redistributor, system registers |
| `fzkml-acpi` MADT parser | APIC entries only | GIC entries, and the GTDT table for the timer |
| `kernel/src/clock.rs` | TSC, HPET, PIT, calibration | The generic timer. It reports its own frequency, so most of this file is not needed |
| ADR 0009, MSI | Message addresses `0xFEE0_0000`–`0xFEEF_FFFF` | The GIC's ITS |

### ELF

`fzkml-elf` accepts only `e_machine` 62. The other rules (static, page-aligned,
W^X, top 2 GiB) hold on both ports. The accepted machine should be a field of
`Limits`, so that each caller names it and x86-64 keeps refusing everything
else.

### Boot protocol

| Assumption | On ARM64 |
|---|---|
| BootInfo v1 requires an ACPI RSDP | QEMU's UEFI provides ACPI. Machines with only a device tree would need a new version |
| `devicetree_phys` must be zero | Stays zero with ACPI |
| Header field `boot_source` is UEFI or BIOS | UEFI |
| Entry in `RDI`, `CR3` holding the tables | New entry section in ADR 0003: exception level, `X0`, both `TTBR`s, caches |
| Entropy flags name RDRAND and RDSEED | `RNDR` needs its own bit |
| No architecture field | v1 has none; the ELF check catches a wrong kernel |

QEMU may enter UEFI at EL2 or EL1. The loader must handle both or refuse one
clearly.

### Memory ordering

x86-64 hides many missing barriers and ARM64 does not. Before the port, every
`Relaxed` atomic in `fzkml-sync` and the kernel needs review, and so does every
table the CPU or a device reads after ordinary stores. The Loom tests of
`fzkml-sync` help for its own locks only.

### System calls, tools and tests

- ADR 0008 names x86 registers. The ARM64 register table is a new section. The
  numbers and structures in `fzkml-abi` do not change.
- The harness runs `qemu-system-x86_64 -M q35` and reads the result from
  `isa-debug-exit`, an x86 port. `virt` has no such device; semihosting's exit
  call gives a result code.
- `.cargo/config.toml`, `rust-toolchain.toml`, `deny.toml`,
  `compliance/dependencies.toml` and `pins.json` name x86-64 targets.
- The package versions pinned today have ARM64 counterparts in Ubuntu 24.04:
  `qemu-system-arm` 8.2.2 and `qemu-efi-aarch64` 2024.02.

## Where the boundary goes

Move first, abstract second:

1. x86-64 code moves to `kernel/src/arch/x86_64/` without changes.
2. The rest of the kernel calls a small set of functions in `arch`, chosen at
   compile time. No trait objects, no runtime choice.

```text
arch::init()                  tables, vectors, protection features
arch::interrupts::{enable, disable, enabled, wait}
arch::paging::{Entry format, flush, activate}
arch::irq::{init, route, end_of_interrupt}
arch::time::{now, set_timer}
arch::console::write_byte
arch::context::{switch, enter_user}
```

`fzkml-paging` keeps its walking and checking logic and takes the entry format
as a type parameter. The x86-64 host tests stay as they are and prove the move
changed nothing.

**Not now.** Step 1 touches every kernel file that sessions are working on,
and G1 to G3 are x86-64 gates. The boundary should be cut after G3, when
context switch and system calls exist and show what it must contain.

## Order of work

Each step ends with something that runs. It starts with the ADR.

| # | Step | Shows it works |
|---|---|---|
| 1 | ADR: the boundary, ARM64 entry state, BootInfo changes | Maintainer accepts it |
| 2 | Move x86-64 code behind `arch` | Kernel tests pass on both x86 paths; code unchanged but for the move |
| 3 | `Limits` names the machine; `fzkml-sync` refuses unknown targets; ARM64 interrupt masking | Host tests |
| 4 | ARM64 entry format in `fzkml-paging` | The same host tests, for both formats |
| 5 | Harness: `virt`, UEFI, exit code | A stub passes, fails and times out as told |
| 6 | UEFI loader for ARM64 | Loader prints the kernel's SHA-256; the negative cases of #21 |
| 7 | Kernel: console, vectors, page tables | Banner, a caught fault, W^X tests |
| 8 | GICv3 and timer | Interrupt and clock tests |
| 9 | Context switch, system calls, user space | Kernel suite |
| 10 | virtio and the pilot | Pilot-a1 conformance: #107's acceptance test |

Steps 3 and 4 are host-side and small, but they still edit shared crates, so
they wait too.

## Risks

- **An emulator hides ordering and cache mistakes.** QEMU's software emulation
  does not model caches and is stricter than hardware on ordering. A port that
  passes on `virt` may fail on a real machine. No hardware claim follows from
  it.
- **Two architectures double the test time** of the kernel lanes.
- **More unsafe code to review,** all of it needing the signed sign-off.

## Decisions for the maintainer

| # | Question | Proposed answer |
|---|---|---|
| P1 | ACPI or device tree? | ACPI under UEFI |
| P2 | Which GIC? | GICv3 only |
| P3 | Is a physical ARM64 machine planned? | Decides whether steps 7 and 8 need hardware evidence |
