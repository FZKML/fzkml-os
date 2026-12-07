# boot

Loaders that hand the kernel a `BootInfoV1` (KOS-006).

- `uefi/`: UEFI loader for `x86_64-unknown-uefi` (KOS-104).
- `bios/`: custom BIOS loader, assembly up to long mode then Rust (KOS-106).

Empty until those issues land.
