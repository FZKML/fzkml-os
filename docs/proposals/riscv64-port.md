# Plan: RISC-V 64 port (KOS-712)

Status: **deferred by the maintainer** until the ARM64 port
([#107](https://github.com/FZKML/fzkml-os/issues/107)). Issue:
[#108](https://github.com/FZKML/fzkml-os/issues/108). No port code exists.

Read [arm64-port.md](arm64-port.md) first. Its inventory of x86-64 assumptions
and its `arch` boundary apply here. This page lists what is different on
RISC-V. The target is QEMU `virt` with OpenSBI, kernel in supervisor mode.

## What is harder than on ARM64

**1. No UEFI target in the toolchain.** Rust 1.100.1 has bare-metal RISC-V
targets but no `riscv64` UEFI target. The UEFI loader cannot simply be rebuilt.

| Option | For | Against |
|---|---|---|
| A small loader started by OpenSBI, `riscv64imac-unknown-none-elf` | Builds with the pinned toolchain; the path #108 asks for | A new loader that must find its files by itself |
| The kernel started by OpenSBI directly | Least code | The kernel would need a second entry path without BootInfo, which ADR 0004 rules out |
| A custom UEFI target | Reuses `boot/uefi` | Needs a nightly toolchain or `build-std`; ADR 0004 already declined that once |

Proposed: the first. QEMU's `-kernel` and `-initrd` put the loader and one
bundle of files in memory, so no disk driver is needed.

**2. BootInfo v1 cannot describe the machine.** It requires an ACPI RSDP and a
zero `devicetree_phys`. OpenSBI passes a device tree and no ACPI. This needs
BootInfo v2 and a parser for device trees: a new parser of outside input, with
fuzzing.

**3. The address layout needs Sv48.** The physmap at `0xFFFF_8000_0000_0000`
is not a valid address with Sv39 paging, and Sv39's 256 GiB kernel half cannot
hold a 64 TiB physmap. Either require Sv48, or write a second layout for ADR
0006. Proposed: require Sv48 and stop with a clear error without it. QEMU has
it; many small boards do not.

**4. No message interrupts on the PLIC.** ADR 0009 allows PCI devices to use
MSI or be polled. The basic `virt` machine has a PLIC, which cannot receive
MSIs. Either use QEMU's `aia=aplic-imsic` machine option, or use virtio over
MMIO with PLIC lines, which needs an ADR 0009 amendment.

## Differences by area

| Area | RISC-V |
|---|---|
| Entry | `a0` = hart ID, `a1` = device tree address, paging off |
| Exceptions | One entry point in `stvec`; the cause is in `scause`. The entry code saves everything |
| Stack for faults | No hardware switch. `sscratch` holds a spare stack, checked by the entry code |
| Page-table entry | Separate R, W and X bits, so W^X is direct. A and D bits must be set in advance: some CPUs fault instead of setting them |
| TLB | `sfence.vma`. Other harts are flushed through an SBI call |
| Memory types | Fixed by the platform, unless the CPU has `Svpbmt` |
| User access from the kernel | The `SUM` bit, off by default, like SMAP |
| Instruction cache | `fence.i` after copying code, on every hart |
| Memory ordering | Weak, as on ARM64 |
| Timer | `time` counter and an SBI call; the frequency is in the device tree |
| Interrupt masking | `sstatus.SIE`; `wfi` to wait |
| Console | NS16550 through mapped memory: same registers as COM1, different access. The SBI console works before that |
| ELF | `e_machine` 243. `e_flags` must match the ABI the kernel is built for, which `fzkml-elf` does not look at today |
| Floating point | Build the kernel for `riscv64imac`, which has none. `riscv64gc` uses floating-point registers |
| Starting other CPUs | An SBI call |
| Ending a test in QEMU | The `sifive_test` device returns an exit code |

## Trust

OpenSBI runs in machine mode, below the kernel, all the time. It joins the
trusted computing base (ADR 0002), like SMM on x86 but in constant use. Its
version must be pinned and recorded. Ubuntu 24.04 has `qemu-system-misc` 8.2.2
and `opensbi` 1.7.

## Order of work

After #107, whose steps 1 to 4 (boundary, move, entry formats) are shared.

| # | Step | Shows it works |
|---|---|---|
| 1 | ADR amendment: entry state, BootInfo v2, Sv48, interrupts, OpenSBI in the trusted base | Maintainer accepts it |
| 2 | Device-tree parser | Host tests, fuzzing |
| 3 | RISC-V entry format in `fzkml-paging` | Shared host tests |
| 4 | Harness: `virt`, pinned OpenSBI, exit device | A stub passes, fails and times out as told |
| 5 | Loader | Prints the kernel's SHA-256; negative cases |
| 6 | Kernel: console, traps, page tables | Banner, a caught fault, W^X tests |
| 7 | PLIC or IMSIC, timer | Interrupt and clock tests |
| 8 | Context switch, system calls, virtio, pilot | Kernel suite and pilot-a1: #108's acceptance test |

## Decisions for the maintainer

| # | Question | Proposed answer |
|---|---|---|
| R1 | Require Sv48? | Yes |
| R2 | Loader under OpenSBI, or a UEFI target? | Loader under OpenSBI |
| R3 | PLIC or AIA? | AIA, so that ADR 0009 holds unchanged |
| R4 | Which board, if any? | Decide after the virtual target is stable |
