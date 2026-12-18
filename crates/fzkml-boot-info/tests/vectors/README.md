# BootInfo v1 golden fixtures (KOS-101)

Raw BootInfo v1 images ([ADR 0003](../../../../docs/adr/0003-boot-protocol.md)).
`MANIFEST` lists each file with the result a validator must give: `ok`, or
the rejection code and name.

| File | What it is |
|---|---|
| `valid-uefi.bin` | A UEFI BootInfo with every optional feature: initramfs, framebuffer, SMBIOS, ACPI 2.0 RSDP, firmware entropy seed, command line |
| `valid-bios.bin` | A BIOS BootInfo with none of them: ACPI 1.0 RSDP, empty firmware vendor and command line |
| `reject-NN-Name.bin` | `valid-uefi.bin` with the smallest change that makes check NN fail first |

The files are written by
[`tools/fixtures/boot_info_vectors.py`](../../../../tools/fixtures/boot_info_vectors.py),
which packs every field at the offset in the ADR's tables and does not use
the crate. They are the independent check that ADR 0003 asks for: the
crate's tests require its encoder to reproduce the two valid files byte for
byte, and its validator to give the MANIFEST result for all 27.

Each file starts at the first byte of BootInfo and is exactly `total_size`
bytes long, except `reject-01-TooShort.bin` (319 bytes) and
`reject-05-BadTotalSize.bin`, whose `total_size` field is wrong on purpose.

To change a fixture, change the script, then:

```bash
tools/fixtures/boot_info_vectors.py write
```

CI runs `tools/fixtures/boot_info_vectors.py check`, which fails if a file
differs from the script's output, is missing, or is not one of its files.

The loaders (KOS-104, KOS-106) and the kernel's BootInfo check (KOS-107) use
the same files.
