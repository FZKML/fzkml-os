# boot

Loaders that hand the kernel a `BootInfoV1` (KOS-006).

- `uefi/`: UEFI loader for `x86_64-unknown-uefi` (KOS-104).
- `bios/`: custom BIOS loader, assembly up to long mode then Rust (KOS-106).

Both build BootInfo with `fzkml-boot-info` and load the kernel with
`fzkml-elf`, from the one disk image `tools/mkimage` writes (ADR 0004).
`tools/ci/os-qemu.sh` boots them under OVMF and SeaBIOS, including the
failure cases.

## Failure cases

Every error name in ADR 0004 and the `os-qemu.sh` cases that reach it. All of
them are emulator runs.

| Error | UEFI | BIOS |
|---|---|---|
| `unsupported-cpu` | no NX | no NX; no long mode |
| `no-lba` | not applicable | **not tested**: QEMU's disk BIOS always has the `INT 13h` extensions. Stage 1 prints only the letter `L` |
| `a20` | not applicable | **not tested**: QEMU always lets the loader enable A20 |
| `read-error` | command line too long; not UTF-8 | kernel past the end of the disk; kernel over 512 MiB; command line too long; not UTF-8 |
| `missing-kernel` | no `KERNEL.ELF` on the ESP | no `KERNEL.ELF` in the boot map |
| `invalid-elf` | an ELF `fzkml-elf` rejects | the same ELF |
| `stale-boot-map` | not applicable | kernel changed; initramfs changed |
| `out-of-memory` | 48 MiB initramfs in 64 MiB of memory | the same; 17 MiB of memory (no room for the files); 20 MiB (no room for the kernel image) |
| `exit-boot-services` | **not tested**: OVMF does not refuse the call | not applicable |
| `bootinfo` | no ACPI tables | **not tested**: SeaBIOS provides an RSDP even with QEMU's ACPI switched off |

A damaged boot map stops stage 1 with the letter `M`. A missing initramfs is
not a loader error: the kernel reports it.

**The UEFI loader does not check that `KERNEL.ELF` is the file the image was
built with.** It starts a changed kernel if the file still parses, and prints
its SHA-256. The boot map check on the BIOS path finds stale files, not
attacks. Refusing changed files on both paths needs signed images (KOS-702).
