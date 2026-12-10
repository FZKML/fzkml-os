#!/usr/bin/env python3
"""Golden BootInfo v1 fixtures for fzkml-boot-info (KOS-101).

The fixtures are the independent check on the crate's encoder and validator
(ADR 0003, "Consequences"). So this script does not use the crate: every
field is packed by hand at the offset given in ADR 0003's tables. The crate's
tests then check that its encoder reproduces the valid files byte for byte,
and that its validator gives the result MANIFEST names for every file.

    boot_info_vectors.py write [--dir DIR]   regenerate the files
    boot_info_vectors.py check [--dir DIR]   fail if any file differs, is
                                             missing, or is not ours

Exit status: 0 ok, 1 check failed, 2 usage error.
"""

import argparse
import pathlib
import struct
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
DEFAULT_DIR = ROOT / "crates/fzkml-boot-info/tests/vectors"

HEADER_SIZE = 320
PAGE = 4096
MIB = 1 << 20

# ADR 0003, "Header (320 bytes)": field -> (offset, struct format).
HEADER = {
    "magic": (0x000, "8s"),
    "version": (0x008, "<I"),
    "header_size": (0x00C, "<I"),
    "total_size": (0x010, "<I"),
    "flags": (0x014, "<I"),
    "boot_source": (0x018, "<I"),
    "reserved0": (0x01C, "<I"),
    "bootinfo_phys": (0x020, "<Q"),
    "physmap_virt_base": (0x028, "<Q"),
    "page_table_root_phys": (0x030, "<Q"),
    "memory_map_off": (0x038, "<I"),
    "memory_map_count": (0x03C, "<I"),
    "memory_map_entry_size": (0x040, "<I"),
    "reserved1": (0x044, "<I"),
    "kernel_phys_start": (0x048, "<Q"),
    "kernel_virt_start": (0x050, "<Q"),
    "kernel_size": (0x058, "<Q"),
    "kernel_entry_virt": (0x060, "<Q"),
    "stack_phys": (0x068, "<Q"),
    "stack_size": (0x070, "<Q"),
    "initramfs_phys": (0x078, "<Q"),
    "initramfs_size": (0x080, "<Q"),
    "rsdp_phys": (0x088, "<Q"),
    "rsdp": (0x090, "36s"),
    "rsdp_len": (0x0B4, "<I"),
    "smbios_phys": (0x0B8, "<Q"),
    "devicetree_phys": (0x0C0, "<Q"),
    "fb_phys": (0x0C8, "<Q"),
    "fb_size": (0x0D0, "<Q"),
    "fb_width": (0x0D8, "<I"),
    "fb_height": (0x0DC, "<I"),
    "fb_stride": (0x0E0, "<I"),
    "fb_format": (0x0E4, "<I"),
    "firmware_vendor_off": (0x0E8, "<I"),
    "firmware_vendor_len": (0x0EC, "<I"),
    "firmware_revision": (0x0F0, "<I"),
    "uefi_revision": (0x0F4, "<I"),
    "loader_name_off": (0x0F8, "<I"),
    "loader_name_len": (0x0FC, "<I"),
    "cmdline_off": (0x100, "<I"),
    "cmdline_len": (0x104, "<I"),
    "entropy_flags": (0x108, "<I"),
    "entropy_seed_len": (0x10C, "<I"),
    "entropy_seed": (0x110, "32s"),
    "reserved2": (0x130, "16s"),
}

# ADR 0003, "Memory map entry (24 bytes)" and "Memory kinds".
ENTRY = "<QQII"
ENTRY_SIZE = 24
KIND = {
    name: code
    for code, name in enumerate(
        "Usable KernelImage BootInfo BootStructures BootStack Initramfs "
        "LoaderReclaimable AcpiReclaimable AcpiNvs Reserved FirmwareRuntime "
        "BadMemory".split(),
        start=1,
    )
}

# ADR 0003, "Validation and rejection".
CODES = (
    "TooShort BadMagic UnsupportedVersion BadHeaderSize BadTotalSize "
    "ReservedNotZero BadBootSource BadSelfAddress BadMemoryMapBounds "
    "BadMemoryRange UnknownMemoryKind MemoryMapUnsorted MemoryMapOverlap "
    "MemoryMapNotCanonical NoUsableMemory BadString BadSelfRange "
    "BadKernelRange BadPageTableRoot BadStack BadInitramfs BadRsdp BadSmbios "
    "BadFramebuffer BadEntropy"
).split()

KERNEL_WINDOW = 0xFFFF_FFFF_8000_0000
BOOTINFO_PHYS = 0x60_0000
PT_ROOT = 0x60_1000


def rsdp(revision):
    """An ACPI RSDP with correct checksums, and its valid length."""
    r = bytearray(36)
    r[0:8] = b"RSD PTR "
    r[9:15] = b"FZKML "
    r[15] = revision
    r[16:20] = struct.pack("<I", 0x07EE_0000)  # RsdtAddress
    if revision == 0:
        r[8] = -sum(r[:20]) & 0xFF
        return bytes(r), 20
    r[20:24] = struct.pack("<I", 36)  # Length
    r[24:32] = struct.pack("<Q", 0x07EE_0100)  # XsdtAddress
    r[8] = -sum(r[:20]) & 0xFF
    r[32] = -sum(r[:36]) & 0xFF
    return bytes(r), 36


def common_header(boot_source):
    return {
        "magic": b"FZKBINFO",
        "version": 1,
        "header_size": HEADER_SIZE,
        "boot_source": boot_source,
        "bootinfo_phys": BOOTINFO_PHYS,
        "physmap_virt_base": 0xFFFF_8000_0000_0000,
        "page_table_root_phys": PT_ROOT,
        "kernel_phys_start": 2 * MIB,
        "kernel_virt_start": KERNEL_WINDOW,
        "kernel_size": 4 * MIB,
        "kernel_entry_virt": KERNEL_WINDOW + 0x1000,
        "stack_phys": 0x60_7000,
        "stack_size": 0x1_0000,
        "rsdp_phys": 0x000F_6A20,
    }


def uefi():
    h = common_header(1)
    raw, n = rsdp(2)
    h.update(
        flags=0b111,  # INITRAMFS | FRAMEBUFFER | SMBIOS
        initramfs_phys=0x61_7000,
        initramfs_size=0xF_F123,
        rsdp=raw,
        rsdp_len=n,
        smbios_phys=0x000F_0000,
        fb_phys=0x8000_0000,
        fb_size=4096 * 768,
        fb_width=1024,
        fb_height=768,
        fb_stride=4096,
        fb_format=1,
        firmware_revision=0x0001_0000,
        uefi_revision=0x0002_0046,
        entropy_flags=0b111,
        entropy_seed_len=32,
        entropy_seed=bytes(range(1, 33)),
    )
    memory_map = [
        (0, 0x9_F000, "Usable"),
        (0xE_0000, 0x2_0000, "Reserved"),
        (MIB, MIB, "LoaderReclaimable"),
        (2 * MIB, 4 * MIB, "KernelImage"),
        (BOOTINFO_PHYS, 0x1000, "BootInfo"),
        (PT_ROOT, 0x6000, "BootStructures"),
        (0x60_7000, 0x1_0000, "BootStack"),
        (0x61_7000, 0x10_0000, "Initramfs"),
        (0x71_7000, 0x07EE_0000 - 0x71_7000, "Usable"),
        (0x07EE_0000, 0x1_0000, "AcpiReclaimable"),
        (0x07EF_0000, 0x1_0000, "AcpiNvs"),
        (0x07F0_0000, MIB, "FirmwareRuntime"),
        (0x8000_0000, 0x1000_0000, "Reserved"),
        (0x1_0000_0000, 0x4000_0000, "Usable"),
    ]
    strings = [b"fzkml-loader-uefi 0.1.0", b"EDK II", b"console=ttyS0"]
    return h, memory_map, strings


def bios():
    h = common_header(2)
    raw, n = rsdp(0)
    h.update(rsdp=raw, rsdp_len=n, entropy_flags=0b001)
    memory_map = [
        (0, 0x9_F000, "Usable"),
        (0x9_F000, 0x6_1000, "Reserved"),
        (MIB, MIB, "LoaderReclaimable"),
        (2 * MIB, 4 * MIB, "KernelImage"),
        (BOOTINFO_PHYS, 0x1000, "BootInfo"),
        (PT_ROOT, 0x6000, "BootStructures"),
        (0x60_7000, 0x1_0000, "BootStack"),
        (0x61_7000, 0x07FE_0000 - 0x61_7000, "Usable"),
        (0x07FE_0000, 0x2_0000, "AcpiReclaimable"),
        (0xFFFC_0000, 0x4_0000, "Reserved"),
    ]
    return h, memory_map, [b"fzkml-loader-bios 0.1.0", b"", b""]


def encode(header, memory_map, strings):
    """Header, map at 320, then loader name, firmware vendor and command
    line back to back, zero-padded to a multiple of 8."""
    h = dict(header)
    body = bytearray()
    for start, length, kind in memory_map:
        body += struct.pack(ENTRY, start, length, KIND[kind], 0)
    at = HEADER_SIZE + len(body)
    for name, s in zip(("loader_name", "firmware_vendor", "cmdline"), strings):
        h[name + "_off"], h[name + "_len"] = (at, len(s)) if s else (0, 0)
        body += s
        at += len(s)
    body += bytes(-(HEADER_SIZE + len(body)) % 8)
    h.update(
        total_size=HEADER_SIZE + len(body),
        memory_map_off=HEADER_SIZE,
        memory_map_count=len(memory_map),
        memory_map_entry_size=ENTRY_SIZE,
    )
    out = bytearray(HEADER_SIZE) + body
    for name, value in h.items():
        put(out, name, value)
    return out


def put(buf, field, value):
    off, fmt = HEADER[field]
    struct.pack_into(fmt, buf, off, value)


def get(buf, field):
    off, fmt = HEADER[field]
    return struct.unpack_from(fmt, buf, off)[0]


def put_entry(buf, index, *, start=None, length=None, kind=None):
    off = get(buf, "memory_map_off") + index * ENTRY_SIZE
    s, n, k, r = struct.unpack_from(ENTRY, buf, off)
    struct.pack_into(
        ENTRY, buf, off,
        s if start is None else start,
        n if length is None else length,
        k if kind is None else kind,
        r,
    )


def swap_entries(buf, i, j):
    off = get(buf, "memory_map_off")
    a = slice(off + i * ENTRY_SIZE, off + (i + 1) * ENTRY_SIZE)
    b = slice(off + j * ENTRY_SIZE, off + (j + 1) * ENTRY_SIZE)
    buf[a], buf[b] = bytes(buf[b]), bytes(buf[a])


def rejections(valid):
    """One input per code: `valid` with the smallest change that makes that
    check fail first (ADR 0003 order)."""
    def edit(f):
        b = bytearray(valid)
        f(b)
        return b

    def field(name, value):
        return edit(lambda b: put(b, name, value))

    def no_usable(b):
        for i in range(get(b, "memory_map_count")):
            off = get(b, "memory_map_off") + i * ENTRY_SIZE
            if struct.unpack_from("<I", b, off + 16)[0] == KIND["Usable"]:
                put_entry(b, i, kind=KIND["LoaderReclaimable"])

    def empty_loader_name(b):
        put(b, "loader_name_off", 0)
        put(b, "loader_name_len", 0)

    return {
        "TooShort": valid[: HEADER_SIZE - 1],
        "BadMagic": field("magic", b"FZKBINFX"),
        "UnsupportedVersion": field("version", 2),
        "BadHeaderSize": field("header_size", 312),
        "BadTotalSize": field("total_size", 65536 + 8),
        "ReservedNotZero": field("reserved0", 1),
        "BadBootSource": field("boot_source", 3),
        "BadSelfAddress": field("bootinfo_phys", BOOTINFO_PHYS + 0x800),
        "BadMemoryMapBounds": field("memory_map_entry_size", 32),
        "BadMemoryRange": edit(lambda b: put_entry(b, 0, length=0x9_F800)),
        "UnknownMemoryKind": edit(lambda b: put_entry(b, 1, kind=13)),
        "MemoryMapUnsorted": edit(lambda b: swap_entries(b, 0, 1)),
        "MemoryMapOverlap": edit(lambda b: put_entry(b, 0, length=0xE_1000)),
        "MemoryMapNotCanonical": edit(
            lambda b: put_entry(b, 1, kind=KIND["LoaderReclaimable"])
        ),
        "NoUsableMemory": edit(no_usable),
        "BadString": edit(empty_loader_name),
        "BadSelfRange": field("bootinfo_phys", PT_ROOT),
        "BadKernelRange": field("kernel_entry_virt", KERNEL_WINDOW + 4 * MIB),
        "BadPageTableRoot": field("page_table_root_phys", BOOTINFO_PHYS),
        "BadStack": field("stack_size", 0x8000),
        "BadInitramfs": field("flags", 0b110),
        "BadRsdp": edit(lambda b: b.__setitem__(0x090 + 8, (b[0x090 + 8] + 1) & 0xFF)),
        "BadSmbios": field("smbios_phys", 0),
        "BadFramebuffer": field("fb_stride", 1024 * 4 - 4),
        "BadEntropy": field("entropy_seed_len", 16),
    }


def fixtures():
    """(file name, bytes, expected MANIFEST result), in MANIFEST order."""
    valid = encode(*uefi())
    out = [
        ("valid-uefi.bin", bytes(valid), "ok"),
        ("valid-bios.bin", bytes(encode(*bios())), "ok"),
    ]
    rej = rejections(valid)
    assert list(rej) == CODES
    for code, name in enumerate(CODES, start=1):
        out.append((f"reject-{code:02}-{name}.bin", bytes(rej[name]), f"{code} {name}"))
    return out


def manifest(entries):
    lines = [
        "# fzkml-boot-info golden fixtures (KOS-101). Generated by",
        "# tools/fixtures/boot_info_vectors.py; do not edit.",
        '# file<TAB>expected: "ok", or "<code> <name>" as in ADR 0003.',
    ]
    lines += [f"{name}\t{want}" for name, _, want in entries]
    return "\n".join(lines) + "\n"


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("mode", choices=["write", "check"])
    ap.add_argument("--dir", type=pathlib.Path, default=DEFAULT_DIR)
    args = ap.parse_args(argv)

    entries = fixtures()
    wanted = {name: data for name, data, _ in entries}
    wanted["MANIFEST"] = manifest(entries).encode()

    if args.mode == "write":
        args.dir.mkdir(parents=True, exist_ok=True)
        for name, data in wanted.items():
            (args.dir / name).write_bytes(data)
        print(f"wrote {len(wanted)} files to {args.dir}")
        return 0

    problems = []
    for name, data in wanted.items():
        path = args.dir / name
        if not path.is_file():
            problems.append(f"{name}: missing")
        elif path.read_bytes() != data:
            problems.append(f"{name}: differs from the generator")
    allowed = set(wanted) | {"README.md"}
    for path in sorted(args.dir.iterdir()) if args.dir.is_dir() else []:
        if path.name not in allowed:
            problems.append(f"{path.name}: not a generated fixture")
    for p in problems:
        print(f"violation: {p}", file=sys.stderr)
    if problems:
        print("run: tools/fixtures/boot_info_vectors.py write", file=sys.stderr)
        return 1
    print(f"boot-info fixtures: {len(wanted)} files ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
