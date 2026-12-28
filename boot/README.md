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
| `no-lba` | not applicable | the hook refuses `AH=41h`; stage 1 prints only the letter `L` |
| `a20` | not applicable | **not tested**; see below |
| `read-error` | command line too long; not UTF-8 | kernel past the end of the disk; LBA overflow; kernel over 512 MiB, also by the high half of its length; command line too long; not UTF-8 |
| `missing-kernel` | no `KERNEL.ELF` on the ESP | no `KERNEL.ELF` in the boot map |
| `invalid-elf` | an ELF `fzkml-elf` rejects | the same ELF |
| `stale-boot-map` | not applicable | kernel changed; initramfs changed |
| `out-of-memory` | 48 MiB initramfs in 64 MiB of memory | the same; 17 MiB of memory (no room for the files); enough for the files, but not for the kernel and page tables; a 512 MiB kernel in 256 MiB; the hook's memory maps, below |
| `exit-boot-services` | **not tested**; see below | not applicable |
| `bootinfo` | no ACPI tables | **not tested**: SeaBIOS provides an RSDP even with QEMU's ACPI switched off |

Stage 1 has room for one letter: `M` for a damaged boot map or an impossible
stage 2 length, `R` for a failed read, `L` for `no-lba`. A missing initramfs
is not a loader error: the kernel reports it.

### Memory maps SeaBIOS never reports

`tools/ci/bios_hook.py` puts a boot sector in front of the image that answers
`INT 15h` itself and then starts the unchanged stage 1. The BIOS loader must:

- give every E820 type its ADR 0003 kind, whatever the order, the rounding
  and the overlaps, and leave out an entry marked "ignore";
- refuse to copy a file, or to allocate, where any entry that is not usable
  overlaps, and refuse when 0x70000-0x86fff, which it uses itself, is not usable;
- refuse a list it cannot read to its end: more than 128 entries, or no end
  after 1024 calls. An entry left out could reserve memory that another entry
  calls usable.

A file that crosses two adjacent usable entries is refused, although it would
fit.

### What these runs do not show

The hook tests the loader's reaction to an answer. No firmware failed here.

- **A20.** The loader is tested with A20 off and an `INT 15h` that refuses to
  switch it on: it uses port 0x92 and boots. The `a20` error itself needs a
  machine where that port fails too, which QEMU cannot be.
- **LBA.** SeaBIOS always has the `INT 13h` extensions. The `no-lba` case only
  shows what stage 1 does when told there are none.
- **`ExitBootServices`.** OVMF does not refuse the call, so neither the retry
  nor the error has run.
- **COM1.** The loader stops waiting for a serial port that is never ready.
  QEMU's port is always ready, so that limit has not run.

**The UEFI loader does not check that `KERNEL.ELF` is the file the image was
built with.** It starts a changed kernel if the file still parses, and prints
its SHA-256. The boot map check on the BIOS path finds stale files, not
attacks. Refusing changed files on both paths needs signed images (KOS-702).
