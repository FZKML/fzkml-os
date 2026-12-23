# ADR 0004: UEFI and BIOS boot strategy

Status: accepted (KOS-007, [#8](https://github.com/FZKML/fzkml-os/issues/8)).
Decision owner: maintainer. Approval: given by the maintainer merging the pull
request that set this line.

Review: maintainer approval. No independent reviewer has been appointed
([ADR 0001](0001-scope-and-independence.md), U1).

Related records:

- scope and claims: [ADR 0001](0001-scope-and-independence.md);
- TCB: [ADR 0002](0002-microkernel-and-tcb.md);
- the contract both loaders implement:
  [ADR 0003](0003-boot-protocol.md), BootInfo v1 and the machine state at
  kernel entry;
- evidence: [ADR 0005](0005-testing-and-evidence.md).

This ADR decides how the two paths reach that contract, and what is on the
disk.

## Question

How does one kernel ELF get from a disk to its entry point on both UEFI and
legacy-BIOS machines? What is the disk layout, and what is built in which
language? Which third boot paths, if any, are allowed?

## Decision

**Decision:** FZKML boots through **two loaders that this repository owns,
into one kernel ELF, through one BootInfo**:

- a UEFI loader (KOS-104, [#21](https://github.com/FZKML/fzkml-os/issues/21));
- a BIOS loader (KOS-106, [#23](https://github.com/FZKML/fzkml-os/issues/23));
- the kernel ELF, read from the **same sectors of the same disk image** on
  both paths;
- BootInfo, built and checked by the single `fzkml-boot-info` crate (KOS-101).

**The UEFI path lands first and the BIOS path second.**

**The BIOS loader** is assembly only where the CPU mode requires it: real
mode and the switch through protected mode into long mode. From there on it is
64-bit Rust built for `x86_64-unknown-none`. **No 16-bit or 32-bit custom Rust
target is introduced.**

**The disk** is GPT, with a FAT32 EFI System Partition and a BIOS boot
partition.

**No third boot path:** neither Limine, nor GRUB or Multiboot2, nor anything
else. That holds even for development.

**Secure Boot, measured boot and attestation are out of scope here.** They are
decided in ADR 0014 (KOS-701, [#97](https://github.com/FZKML/fzkml-os/issues/97)).

## Why UEFI first

- **UEFI firmware does more of the work.** It enters 64-bit mode, supplies the
  memory map and the framebuffer, reads files from FAT, and runs a PE32+
  application built by stock Rust (`x86_64-unknown-uefi`, already in the
  pinned toolchain). The first kernel boot is days away, not weeks.
- **It is the main path on current hardware.** Many recent boards have no
  compatibility support module (CSM), and so no legacy BIOS boot at all
  (ADR 0001, U3).
- **By the time the BIOS loader starts,** `fzkml-boot-info`, `fzkml-elf` and
  the kernel's validation have already been exercised by the UEFI path. The
  BIOS loader then has to match a working reference, not define one.

The BIOS path is kept because the roadmap and the audit make dual boot the
first release criterion (gate G1, KOS-113,
[#30](https://github.com/FZKML/fzkml-os/issues/30)). It is also the only path
that runs on machines without UEFI, and it exercises the boot protocol
against a second, independent producer.

## Disk layout

One image serves both paths. It is written by `tools/mkimage` (KOS-105,
[#22](https://github.com/FZKML/fzkml-os/issues/22)), deterministically:
fixed GUIDs, timestamps and file order, so the same inputs give the same
image hash.

**Logical sectors are 512 bytes.** Disks with 4 KiB logical sectors are not
supported in v1. BIOS `INT 13h` support for them is unreliable.

| LBA (512-byte sectors) | Size | Contents |
|---|---|---|
| 0 | 1 sector | **Protective MBR.** Bytes 0–439 hold **BIOS stage 1**. One partition entry of type `0xEE` covers the disk, with its boot indicator set to `0x00`, as the UEFI specification requires. Signature `55 AA` |
| 1 | 1 sector | GPT header |
| 2–33 | 32 sectors | GPT partition entries (128 entries × 128 bytes) |
| 34–2047 | — | Unused; zero |
| 2048–4095 | 1 MiB | **Partition 1: BIOS boot partition.** Type GUID `21686148-6449-6E6F-744E-656564454649`. Holds the **boot map** at its first sector, then **BIOS stage 2**. Not a filesystem |
| 8192– | 128 MiB by default; set by `mkimage` | **Partition 2: EFI System Partition.** Type GUID `C12A7328-F81F-11D2-BA4B-00A0C93EC93B`. FAT32, label `FZKML` |
| … | — | Free. Later partitions, such as A/B system slots (KOS-703) and data (KOS-406), are added after partition 2 |
| last 33 | — | Backup GPT entries and header |

Partition numbers 1 and 2 are fixed in v1. A later partition never moves them.

### Files on the ESP

The names are 8.3, upper case, as written by `mkimage`:

| Path | Contents | Used by |
|---|---|---|
| `\EFI\BOOT\BOOTX64.EFI` | UEFI loader | UEFI firmware (removable-media default path) |
| `\FZKML\KERNEL.ELF` | Kernel ELF (ADR 0003, kernel image requirements) | Both loaders |
| `\FZKML\INITRD.IMG` | Initramfs (KOS-308); optional | Both loaders |
| `\FZKML\CMDLINE.TXT` | Kernel command line, UTF-8, ≤ 4096 bytes; optional, empty by default (ADR 0003, Q3) | Both loaders |

The UEFI loader is found through the **removable-media path**, so booting
needs no NVRAM boot entry. Nothing writes UEFI variables, and the OVMF
variables file copied per run stays as it was.

`mkimage` writes each file in **contiguous clusters**, which is what makes
the boot map possible.

### Boot map

The BIOS loader does not parse FAT32. Instead, `mkimage` records where each
file's bytes are in the first sector of the BIOS boot partition. Stage 2 reads
them by LBA.

| Offset | Size | Field |
|---|---|---|
| 0 | 8 | Magic `FZKBMAP1` |
| 8 | 4 | Version, `1` |
| 12 | 4 | Stage 2 length in sectors |
| 16 | 3 × 48 | One record each for `KERNEL.ELF`, `INITRD.IMG` and `CMDLINE.TXT`: start LBA (`u64`), byte length (`u64`) and SHA-256 (32 bytes). An absent file has length 0 |
| 160 | 352 | Zero |

All integers are little-endian. The 64-bit part of the BIOS loader hashes
each file it read and compares the result with the boot map. A mismatch stops
the loader with `stale boot map`. That happens when someone has changed a
file on the ESP without rebuilding the image.

**The hash is an integrity check against stale or damaged images, not a
security control.** Anyone who can change the ESP can change the boot map
too. Authenticity is ADR 0014's job (KOS-702).

## The UEFI path (KOS-104)

1. The firmware loads `\EFI\BOOT\BOOTX64.EFI`. The loader is a PE32+ image
   built for `x86_64-unknown-uefi` with the `uefi` crate. That crate is
   admitted through the dependency ledger as `guest` class, and its unsafe
   code is read on admission.
2. It checks the CPU baseline (see below).
3. Through the simple file system protocol on the device it was loaded from,
   it reads `KERNEL.ELF`, `INITRD.IMG` and `CMDLINE.TXT`.
4. It validates and loads the ELF with `fzkml-elf` (KOS-102), and collects
   the GOP framebuffer, the RSDP and SMBIOS entry points, the firmware vendor
   and revision, and an `EFI_RNG_PROTOCOL` seed.
5. It allocates the page tables, stack and BootInfo, and builds the page
   tables required by ADR 0003.
6. It disables the watchdog, takes the final memory map, and calls
   `ExitBootServices`. If that fails because the map changed, it takes the
   map again and retries, at most a fixed number of times.
7. It translates the memory map (ADR 0003 translation rules) and builds
   BootInfo with `fzkml-boot-info`.
8. It loads `CR3` and enters the kernel per ADR 0003. After step 6 it never
   touches boot services. It never calls runtime services.

## The BIOS path (KOS-106)

```text
 firmware ──► stage 1 (LBA 0) ──► stage 2, 16/32-bit ──► stage 2, 64-bit Rust ──► kernel
  INT 19h     real mode, ≤ 440 B  real → unreal → long     x86_64-unknown-none
```

| Stage | Mode and language | Does | Loaded at (physical) |
|---|---|---|---|
| **Stage 1** | Real mode, assembly, ≤ 440 bytes | Sets segments and stack, keeps the boot drive (`DL`), checks the `INT 13h` extensions (`AH=41h`), reads the boot map and stage 2 by LBA (`AH=42h`), and jumps. `mkimage` patches stage 2's LBA into a fixed field. Errors print one letter by `INT 10h` and halt | `0x7C00` (firmware) |
| **Stage 2, 16/32-bit part** | Real mode, then unreal mode; assembly | Enables A20 (`INT 15h AX=2401h`, then port `0x92`, then a check that it took effect), initialises COM1, collects E820, checks the CPU baseline, and reads the kernel, initramfs and command line by LBA through a bounce buffer below 1 MiB, copying them above 1 MiB in unreal mode. It then builds temporary identity page tables for the low 4 GiB and enters long mode | `0x10000`–`0x6FFFF` (≤ 384 KiB). Bounce buffer `0x70000`–`0x7FFFF`. Stack below `0x7C00` |
| **Stage 2, 64-bit part** | Long mode; Rust, `x86_64-unknown-none` | Checks the boot-map hashes, loads the ELF with `fzkml-elf`, finds the RSDP (EBDA, then `0xE0000`–`0xFFFFF`) and SMBIOS (`0xF0000`–`0xFFFFF`), translates E820, builds the final page tables and BootInfo, and enters the kernel per ADR 0003 | Linked into stage 2 |

**No BIOS call is made after leaving unreal mode for long mode.** All disk
reads happen before that point. So the 64-bit part never returns to real
mode.

**How the assembly is built.** It lives in `.s` files included with
`global_asm!` in the BIOS loader crate. It is assembled by LLVM's integrated
assembler (`.code16`, `.code32` and `.code64`) and linked with `rust-lld` and a
linker script into flat binaries (`--oformat=binary`). That means:

- no NASM or GNU `as`;
- no custom target;
- no new toolchain component.

All of it is unsafe code under docs/UNSAFE-POLICY.md. The BIOS loader crate
joins the unsafe allow-list in its own reviewed PR, and every `asm` block
documents what state it reads and writes.

**Framebuffer.** The BIOS path sets no VBE mode in v1 (ADR 0003, Q2). Serial
output is mandatory on this path.

## CPU baseline

Both loaders check that the CPU supports long mode (`CPUID 80000001h`
`EDX.LM`), NX (`EDX.NX`) and PAE. They stop with `unsupported CPU` otherwise.
The kernel is built for the `x86_64-unknown-none` default (x86-64 baseline,
soft-float), so no other feature is required. `RDRAND` and `RDSEED` are only
reported (ADR 0003 entropy fields).

## Loader failure reporting

A loader that cannot continue writes a line to COM1 and halts:

```text
FZKML-LOADER-ERROR <name>: <detail>
```

The UEFI loader also writes it to the firmware console, and BIOS stage 2 to
the screen by `INT 10h`, while that is still possible.

The names are stable, and the negative tests in KOS-104 and KOS-106 match on
them:

- `unsupported-cpu`
- `no-lba`: the `INT 13h` extensions are missing; BIOS only
- `a20`: BIOS only
- `read-error`
- `missing-kernel`
- `invalid-elf`
- `stale-boot-map`: BIOS only
- `out-of-memory`
- `exit-boot-services`: UEFI only
- `bootinfo`: the BootInfo the loader built fails its own validation

**Both loaders print the SHA-256 of the kernel ELF bytes they loaded,** as
`kernel-sha256 <hex>`, before entering the kernel. The harness keeps the
serial log in the evidence record. Two records, one from each path, showing
the same hash, are the direct evidence for G1's "identical kernel hash
through dual boot". They do not depend on the kernel reporting on itself.

## Running both paths under QEMU

Once `mkimage` exists, every kernel run boots the **disk image file** on both
paths with `fzkml-qemu run --disk`:

- OVMF for UEFI;
- SeaBIOS for BIOS.

The `--efi-app` mode, which serves a directory as a virtual FAT drive, stays
for test stubs only. A kernel result is never produced through it, because it
bypasses the image layout this ADR defines.

Physical runs write the same image to a disk or USB stick, unchanged:

- UEFI cold boot on the reference board: KOS-111
  ([#28](https://github.com/FZKML/fzkml-os/issues/28));
- physical BIOS boot: KOS-112
  ([#29](https://github.com/FZKML/fzkml-os/issues/29)), possibly on a second
  board (ADR 0001, U3).

## Limine and other third paths

**Not allowed, not even for development.** Limine would be a second boot ABI.
The kernel would need a Limine entry path that neither of our loaders
exercises, and results obtained through it would not be results for FZKML's
boot path. That is exactly the kind of claim ADR 0001 forbids. The same
reasoning rules out GRUB and Multiboot2 (ADR 0003, alternatives). Design
ideas from Limine and from the `bootloader` crate are borrowed where they fit.
Their code and protocol are not used.

## Out of scope

- **Secure Boot.** The UEFI loader is unsigned in v1, so Secure Boot must be
  disabled on physical machines. The pinned OVMF build does not enforce it.
  Signing, measured boot (TPM 2.0), attestation and the verified boot chain
  are ADR 0014 (KOS-701, KOS-702, KOS-705), each with separate evidence.
- **Network boot** (PXE, UEFI HTTP boot) and **optical media** (El Torito).
- **4 KiB logical-sector disks,** booting from a second disk, and RAID.
- **The ARM64 and RISC-V ports** (KOS-711, KOS-712), which boot through
  UEFI, or OpenSBI on RISC-V, and need their own ADR amendments.

## Alternatives considered

| Alternative | Why not |
|---|---|
| **UEFI only** | It drops the dual-boot criterion that the roadmap and the audit require, and the second, independent producer of BootInfo that the BIOS path gives us. It stays the fallback if BIOS proves impossible on the available hardware: G1 would then be re-scoped by the maintainer, not quietly narrowed. |
| **BIOS stage 2 parses FAT32** | A FAT32 reader in 16-bit assembly, or in the 64-bit part with a way back to real mode for disk reads, is more loader code in the TCB. Contiguous files and a boot map give the same bytes with far less code. The hash check covers the boot map's one weakness, staleness. |
| **Stage 2 in the gap after the GPT (LBA 34–2047)** | Partitioning tools treat that area as free and may overwrite it. A typed BIOS boot partition is visible and protected. |
| **A custom 16-bit or 32-bit Rust target** | A target JSON needs nightly or `build-std` to build `core`, and it adds a toolchain surface to the TCB. The real-mode and protected-mode code is small, so assembly is simpler. |
| **NASM or GNU `as`** | One more toolchain dependency for code that LLVM's integrated assembler already handles. |
| **Protective MBR with the boot indicator set to `0x80`** | Some legacy BIOSes only boot an MBR with an active partition, but the UEFI specification requires `0x00`, and some UEFI firmware rejects `0x80`. v1 follows the specification. If the physical BIOS board needs `0x80`, that is recorded in KOS-112 as a board-specific image variant, not changed silently. |

## Open questions

| # | Question | Recommended default | Decided by | Needed before |
|---|---|---|---|---|
| B1 | ESP size | 128 MiB, configurable in `mkimage`. Raise it when kernel plus initramfs passes half of it | Session A, KOS-105 | KOS-105 |
| B2 | Disk and partition GUIDs | Fixed constants in v1 for reproducibility. Revisit when two FZKML disks can be attached to one machine | Session A, KOS-105 | KOS-105 |
| B3 | Boot indicator on physical BIOS machines | `0x00` (specification); a variant only if KOS-112 measures a need | Session A, KOS-112 | KOS-112 |
| B4 | Kernel hash in BootInfo, so the kernel can report it too | Not in v1. ADR 0003's layout has no field for it, and the loaders' serial line is the evidence. Consider for v2 | Sessions A and B | G1 freeze |
| B5 | Maximum stage 2 size | 384 KiB, the low-memory window above. Measured once the 64-bit part exists | Session A, KOS-106 | KOS-106 |

## Consequences

- `mkimage` (KOS-105) must write contiguous files, the boot map with hashes,
  stage 1 into the protective MBR with stage 2's LBA patched in, and both
  partitions at fixed positions, all deterministically.
- `fzkml-boot-info`, `fzkml-elf` and a SHA-256 implementation are linked into
  both loaders. They are `guest` class in the dependency ledger, along with
  the `uefi` crate on the UEFI path.
- The BIOS loader adds the repository's largest block of assembly. It is
  allow-listed and inventoried like the kernel, and has its own reviewer
  requirement.
- The QEMU harness boots kernels from the disk image only, so emulator
  evidence covers the same layout as physical runs.
