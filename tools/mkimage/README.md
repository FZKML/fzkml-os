# fzkml-mkimage

Builds the one disk image both boot paths use (KOS-105,
[#22](https://github.com/FZKML/fzkml-os/issues/22); layout in
[ADR 0004](../../docs/adr/0004-boot-strategy.md), "Disk layout").

```bash
cargo run -p fzkml-mkimage -- \
  --loader-efi BOOTX64.EFI --kernel kernel.elf \
  [--initrd initrd.img | --file NAME=PATH ... [--initramfs-out FILE]] \
  [--cmdline cmdline.txt] [--esp-mib 128] \
  [--bios-stage1 stage1.bin --bios-stage2 stage2.bin] \
  --out disk.img [--manifest manifest.json]
```

| LBA | Contents |
|---|---|
| 0 | Protective MBR; bytes 0–439 hold BIOS stage 1 with stage 2's LBA patched in, or zeros when no stages are given |
| 1–33 | Primary GPT |
| 2048–4095 | Partition 1, BIOS boot: the boot map at 2048, then stage 2 at 2049 |
| 8192– | Partition 2, ESP: FAT32, label `FZKML`, `\EFI\BOOT\BOOTX64.EFI`, `\FZKML\KERNEL.ELF`, `\FZKML\INITRD.IMG`, `\FZKML\CMDLINE.TXT` |
| last 33 | Backup GPT |

`--file` builds the initramfs: an uncompressed cpio archive ("newc") of the
files given, under the names given, as [`fzkml-cpio`](../../crates/fzkml-cpio)
reads it (KOS-308). The kernel starts the file named `init`. The manifest has
the digest of the archive, which the kernel also prints, and of each file.
`--initrd` takes a file as it is.

**Deterministic.** Same inputs, same bytes:
- the disk and partition GUIDs, the FAT volume ID and every timestamp
  (1980-01-01 00:00) are fixed;
- directories are allocated first, then files in a fixed order, each in
  contiguous clusters;
- the manifest records sizes, positions and SHA-256s, but no input paths
  and no times.

**Contiguous files and the boot map.** The BIOS loader reads files by LBA from the boot map instead of parsing FAT. The boot map gives the start LBA, length and SHA-256 of the kernel, initramfs and command line (ADR 0004, "Boot map").

**Checks.** mkimage rejects these inputs:
- a loader with no `MZ` header;
- a kernel with no ELF magic;
- a command line over 4096 bytes or not UTF-8;
- an ESP too small for FAT32, which is under about 33 MiB.

It does not validate the kernel ELF: the loaders do that with `fzkml-elf`.

## Evidence

- `tools/ci/os-image.sh` (`os-image` workflow) is the KOS-105 acceptance test:
  - it builds two images from the same inputs, in separate directories and processes, and requires equal digests;
  - it cuts the kernel and the initramfs out of the image by the manifest's LBA and by the boot map's LBA with `dd`, and requires each to hash to its input;
  - it checks both BIOS stages in the image, and the manifest's SHA-256 of every input.
- `tools/ci/os-qemu.sh` boots mkimage images under the pinned OVMF and SeaBIOS. One image reaches the kernel through both loaders.
- Unit tests cover:
  - CRC-32 and GUID encoding;
  - 8.3 names and FAT32 geometry;
  - contiguity and FAT chains;
  - GPT headers and CRCs;
  - the boot map;
  - argument handling.
- Checked by hand when this was written, with no failure: `sgdisk -v`, `fsck.fat -n`, and `mdir`/`mcopy`, which listed every file and read back a kernel identical to its input.

## Limits

- Every FZKML image has the same GUIDs, so two FZKML disks in one machine collide. KOS-703's A/B layout revisits this.
- Without `--bios-stage1` and `--bios-stage2` the image boots by UEFI only, and the boot map's stage-2 length is 0.
- The image is the whole disk, written out in full: about 133 MiB by default.
