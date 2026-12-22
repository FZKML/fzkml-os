# boot

Loaders that hand the kernel a `BootInfoV1` (KOS-006).

- `uefi/`: UEFI loader for `x86_64-unknown-uefi` (KOS-104).
- `bios/`: custom BIOS loader, assembly up to long mode then Rust (KOS-106).

Both build BootInfo with `fzkml-boot-info` and load the kernel with
`fzkml-elf`, from the one disk image `tools/mkimage` writes (ADR 0004).
`tools/ci/os-qemu.sh` boots them under OVMF and SeaBIOS, including the
failure cases.
