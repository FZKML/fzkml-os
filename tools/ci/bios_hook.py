#!/usr/bin/env python3
"""Boot the BIOS loader on firmware answers SeaBIOS never gives (KOS-106).

    bios_hook.py write IMAGE MANIFEST OUT_DIR   write OUT_DIR/<name>.img for
                                                every case
    bios_hook.py check NAME SERIAL_LOG          compare the BootInfo map with
                                                the case

`write` puts a small boot sector in front of a good disk image. It hooks
INT 15h (and, for one case, INT 13h), then starts the image's own, unchanged
stage 1. The loader then sees the E820 map of the case instead of SeaBIOS's.
`check` holds the map the kernel printed against that map, by the rules of
ADR 0003 (bootinfo_diff.py).

This tests what the loader does with an answer. It does not show that any
firmware gives that answer, or how a real failure behaves: the A20 line and
the disk still work underneath. The other limits are in boot/README.md.
"""

from __future__ import annotations

import json
import os
import struct
import sys
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import bootinfo_diff as bd  # noqa: E402
from damage_image import write_sparse  # noqa: E402

SECTOR = 512
BOOT_CODE = 440  # what a boot sector may use in front of the partition table
STAGE1_LBA, TABLE_LBA = 34, 35  # unused sectors after the GPT (ADR 0004)
TABLE_SECTORS = 12
FIRST_USED_LBA = 2048
ENTRY = struct.Struct("<QQII")  # base, length, type, ACPI 3.0 attributes

A20_OFF, NO_LBA = 1, 2

# The hook, 16-bit code. It runs at 9000:0000, which the loader does not use,
# with the table at 9000:0200. Offsets 2, 3 and 5 are patched by `sector`.
CODE = bytes.fromhex("".join(line.split("#")[0] for line in """
    eb 1d                   # 000 jmp go
    00                      # 002 FLAGS: A20_OFF, NO_LBA
    00 00                   # 003 COUNT: entries in the table
    00 00                   # 005 WRAP: BX after the last entry; 0 ends the list
    00 00 00 00             # 007 the firmware's INT 15h vector
    00 00 00 00             # 00b the firmware's INT 13h vector
    10 00 01 00             # 00f disk address packet: 1 sector
    00 7c 00 00             # 013 to 0000:7c00
    22 00 00 00 00 00 00 00 # 017 from LBA 34
    # go: copy this sector to 9000:0000 and run there
    fa                      # 01f cli
    31 c0                   # 020 xor ax,ax
    8e d8                   # 022 mov ds,ax
    8e d0                   # 024 mov ss,ax
    bc 00 7c                # 026 mov sp,0x7c00
    89 e6                   # 029 mov si,sp
    b8 00 90                # 02b mov ax,0x9000
    8e c0                   # 02e mov es,ax
    31 ff                   # 030 xor di,di
    fc                      # 032 cld
    b9 00 01                # 033 mov cx,0x100
    f3 a5                   # 036 rep movs WORD PTR es:[di],WORD PTR ds:[si]
    ea 3d 00 00 90          # 038 jmp 0x9000:0x3d
    fb                      # 03d sti
    8e d8                   # 03e mov ds,ax
    # resident: read the real stage 1 to 0:7c00
    be 0f 00                # 040 mov si,0xf
    b4 42                   # 043 mov ah,0x42
    cd 13                   # 045 int 0x13
    72 65                   # 047 jb 0xae
    # read the table's 12 sectors to 9000:0200
    c6 06 11 00 0c          # 049 mov BYTE PTR ds:0x11,0xc
    c7 06 13 00 00 02       # 04e mov WORD PTR ds:0x13,0x200
    8c 1e 15 00             # 054 mov WORD PTR ds:0x15,ds
    ff 06 17 00             # 058 inc WORD PTR ds:0x17
    be 0f 00                # 05c mov si,0xf
    b4 42                   # 05f mov ah,0x42
    cd 13                   # 061 int 0x13
    72 49                   # 063 jb 0xae
    # INT 15h goes to `int15`
    fa                      # 065 cli
    31 c0                   # 066 xor ax,ax
    8e c0                   # 068 mov es,ax
    26 66 a1 54 00          # 06a mov eax,es:0x54
    66 a3 07 00             # 06f mov ds:0x7,eax
    26 c7 06 54 00 b1 00    # 073 mov WORD PTR es:0x54,0xb1
    26 8c 1e 56 00          # 07a mov WORD PTR es:0x56,ds
    # with NO_LBA, INT 13h goes to `int13`
    f6 06 02 00 02          # 07f test BYTE PTR ds:0x2,0x2
    74 15                   # 084 je 0x9b
    26 66 a1 4c 00          # 086 mov eax,es:0x4c
    66 a3 0b 00             # 08b mov ds:0xb,eax
    26 c7 06 4c 00 d6 00    # 08f mov WORD PTR es:0x4c,0xd6
    26 8c 1e 4e 00          # 096 mov WORD PTR es:0x4e,ds
    # with A20_OFF, switch A20 off
    f6 06 02 00 01          # 09b test BYTE PTR ds:0x2,0x1
    74 06                   # 0a0 je 0xa8
    e4 92                   # 0a2 in al,0x92
    24 fc                   # 0a4 and al,0xfc
    e6 92                   # 0a6 out 0x92,al
    fb                      # 0a8 sti
    # start the real stage 1, DL untouched
    ea 00 7c 00 00          # 0a9 jmp 0x0:0x7c00
    # bad: halt
    f4                      # 0ae hlt
    eb fd                   # 0af jmp 0xae
    # int15: E820, or AX=2401h with A20_OFF
    66 3d 20 e8 00 00       # 0b1 cmp eax,0xe820
    74 27                   # 0b7 je 0xe0
    3d 01 24                # 0b9 cmp ax,0x2401
    75 08                   # 0bc jne 0xc6
    2e f6 06 02 00 01       # 0be test BYTE PTR cs:0x2,0x1
    75 05                   # 0c4 jne 0xcb
    # else the firmware's INT 15h
    2e ff 2e 07 00          # 0c6 jmp DWORD PTR cs:0x7
    # refuse: AH = 1, carry set in the caller's flags
    55                      # 0cb push bp
    89 e5                   # 0cc mov bp,sp
    80 4e 06 01             # 0ce or BYTE PTR [bp+0x6],0x1
    5d                      # 0d2 pop bp
    b4 01                   # 0d3 mov ah,0x1
    cf                      # 0d5 iret
    # int13: AH=41h is refused, the rest is the firmware's
    80 fc 41                # 0d6 cmp ah,0x41
    74 f0                   # 0d9 je 0xcb
    2e ff 2e 0b 00          # 0db jmp DWORD PTR cs:0xb
    # e820: copy entry BX to ES:DI
    1e                      # 0e0 push ds
    56                      # 0e1 push si
    57                      # 0e2 push di
    0e                      # 0e3 push cs
    1f                      # 0e4 pop ds
    6b f3 18                # 0e5 imul si,bx,0x18
    81 c6 00 02             # 0e8 add si,0x200
    b9 0c 00                # 0ec mov cx,0xc
    fc                      # 0ef cld
    f3 a5                   # 0f0 rep movs WORD PTR es:[di],WORD PTR ds:[si]
    5f                      # 0f2 pop di
    5e                      # 0f3 pop si
    # BX = next entry, or WRAP after the last
    43                      # 0f4 inc bx
    3b 1e 03 00             # 0f5 cmp bx,WORD PTR ds:0x3
    72 04                   # 0f9 jb 0xff
    8b 1e 05 00             # 0fb mov bx,WORD PTR ds:0x5
    1f                      # 0ff pop ds
    # EAX = 'SMAP', ECX = 24, carry clear
    66 b8 50 41 4d 53       # 100 mov eax,0x534d4150
    66 b9 18 00 00 00       # 106 mov ecx,0x18
    55                      # 10c push bp
    89 e5                   # 10d mov bp,sp
    80 66 06 fe             # 10f and BYTE PTR [bp+0x6],0xfe
    5d                      # 113 pop bp
    cf                      # 114 iret
""".splitlines()))

K, M, G = 1 << 10, 1 << 20, 1 << 30
RAM, RESERVED, ACPI, NVS, BAD = 1, 2, 3, 4, 5

# A PC's low memory, and the end of the 256 MiB the test machine has:
# SeaBIOS keeps the ACPI tables in the last 128 KiB.
LOW = [(0, 0x9FC00, RAM), (0x9FC00, 0xA0000, RESERVED), (0xF0000, 1 * M, RESERVED)]
TOP = 256 * M - 256 * K
HIGH = [(TOP, 256 * M, RESERVED), (0xFFFC_0000, 4 * G, RESERVED)]
FILLER = [(2 * G + i * 64 * K, 2 * G + i * 64 * K + 4 * K, RESERVED) for i in range(123)]


# Where the loader puts the kernel, the initramfs and the command line, each
# from the start of a page.
FILES = 16 * M


@dataclass(frozen=True)
class Case:
    e820: list[tuple[int, int, int]]  # start, end, type
    skip: tuple[tuple[int, int, int], ...] = ()  # sent last, marked "ignore"
    endless: bool = False  # the last entry comes back for ever
    flags: int = 0

    def table(self) -> bytes:
        rows = [ENTRY.pack(s, e - s, t, 1) for s, e, t in self.e820]
        rows += [ENTRY.pack(s, e - s, t, 0) for s, e, t in self.skip]
        return b"".join(rows)


def ram(*holes: tuple[int, int, int], start: int = 1 * M) -> list[tuple[int, int, int]]:
    """Low memory, one RAM range up to the top, and `holes` on top of it."""
    return [*LOW, (start, TOP, RAM), *holes, *HIGH]


CASES = {
    # Every type, unsorted, with ranges that are not whole pages and one that
    # overlaps RAM. The skipped entry would take the memory of the files.
    "e820-kinds": Case(
        [(14 * M, TOP, RAM), (9 * M, 10 * M, ACPI), (10 * M, 11 * M, NVS), (11 * M, 12 * M, BAD),
         *LOW, (12 * M, 13 * M, 12), (1 * M, 8 * M + 0x800, RAM), (13 * M + 0x10, 13 * M + 0x20, NVS),
         (100 * M + 0x800, 101 * M + 0x800, ACPI), *HIGH],
        skip=((16 * M, 32 * M, RESERVED),)),
    # The loader has room for 128 entries and must not ignore a 129th: here
    # RAM, or a reserved page inside the kernel file. An entry marked "ignore"
    # does not count.
    "e820-ram-is-entry-128": Case([*FILLER[:122], *LOW, *HIGH, (1 * M, TOP, RAM)],
                                  skip=((0, 4 * K, RESERVED),)),
    "e820-ram-is-entry-129": Case([*FILLER, *LOW, *HIGH, (1 * M, TOP, RAM)]),
    "e820-reserved-is-entry-129": Case(
        [*FILLER[:122], *LOW, *HIGH, (1 * M, TOP, RAM), (16 * M + 64 * K, 16 * M + 68 * K, RESERVED)]),
    # Nothing but entries marked "ignore". Then lists that never end: one
    # with memory in it, one without.
    "e820-empty": Case([], skip=((0, 4 * K, RESERVED),) * 2),
    "e820-endless": Case(ram(), skip=((0, 4 * K, RESERVED),), endless=True),
    "e820-endless-empty": Case([], skip=((0, 4 * K, RESERVED),) * 2, endless=True),
    # One reserved page inside the kernel file. A RAM entry covers it too.
    "e820-hole-in-files": Case(ram((FILES + 64 * K, FILES + 68 * K, RESERVED))),
    # RAM that starts one page too late, and RAM in two adjacent entries.
    "e820-ram-above-files": Case(ram(start=16 * M + 4 * K)),
    "e820-ram-split": Case([*LOW, (1 * M, 16 * M + 64 * K, RAM), (16 * M + 64 * K, TOP, RAM), *HIGH]),
    # An entry that ends at 2^64: more than the page tables can map.
    "e820-ram-to-the-end": Case([*LOW, (1 * M, (1 << 64) - 1, RAM)]),
    # The bounce buffer and the first page tables lie at 0x70000-0x86fff.
    "e820-low-memory-ends-early": Case([(0, 0x86000, RAM), (0x86000, 0xA0000, RESERVED), (1 * M, TOP, RAM), *HIGH]),
    # A20 off at the start, and the firmware refuses to switch it on.
    "a20-off": Case(ram(), flags=A20_OFF),
    # AH=41h: no INT 13h extensions.
    "no-lba": Case(ram(), flags=NO_LBA),
}


def cases(manifest: dict) -> dict[str, Case]:
    """CASES, and one that depends on the size of the files in the image."""
    size = {f["path"].rsplit("\\", 1)[1]: f["bytes"] for f in manifest["files"]}
    end = FILES + sum(-(-size.get(f, 0) // (4 * K)) * 4 * K for f in ("KERNEL.ELF", "INITRD.IMG", "CMDLINE.TXT"))
    # One reserved page in the memory the loader takes right after the files,
    # for the kernel's segments. A RAM entry covers it too.
    hole = end + 64 * K
    return {**CASES, "e820-hole-after-files": Case(ram((hole, hole + 4 * K, RESERVED)))}


def sector(case: Case, original: bytes) -> bytes:
    """The hook for `case`, with the original sector's partition table."""
    code = bytearray(CODE)
    rows = len(case.e820) + len(case.skip)
    struct.pack_into("<BHH", code, 2, case.flags, rows, rows - 1 if case.endless else 0)
    return bytes(code).ljust(BOOT_CODE, b"\0") + original[BOOT_CODE:SECTOR]


def hooked(image: bytes, case: Case) -> bytes:
    table = case.table()
    end = (TABLE_LBA + TABLE_SECTORS) * SECTOR
    if len(table) > TABLE_SECTORS * SECTOR or end > FIRST_USED_LBA * SECTOR:
        raise ValueError("the E820 table does not fit")
    if image[510:512] != b"\x55\xaa" or image[2:8] != b"FZKST1":
        raise ValueError("sector 0 is not the BIOS loader's stage 1")
    if any(image[STAGE1_LBA * SECTOR : end]):
        raise ValueError("the sectors for the hook are in use")
    out = bytearray(image)
    out[STAGE1_LBA * SECTOR : TABLE_LBA * SECTOR] = image[:SECTOR]
    out[TABLE_LBA * SECTOR : TABLE_LBA * SECTOR + len(table)] = table
    out[:SECTOR] = sector(case, image)
    return bytes(out)


def check(name: str, log: str) -> bd.Report:
    r = bd.Report()
    bd.check_e820(bd.parse(log), CASES[name].e820, r)
    return r


def main(argv: list[str]) -> int:
    match argv:
        case ["write", image, manifest, out]:
            good = Path(image).read_bytes()
            for name, c in cases(json.loads(Path(manifest).read_text())).items():
                write_sparse(Path(out) / f"{name}.img", hooked(good, c))
                print(f"{name}: written")
            return 0
        case ["check", name, log] if name in CASES:
            try:
                r = check(name, Path(log).read_text(errors="replace"))
            except (OSError, bd.BadDump) as e:
                print(f"bios_hook.py: {log}: {e}", file=sys.stderr)
                return 2
            for d in r.defects:
                print(f"DEFECT: {name}: {d}")
            print(f"{name}: {len(r.defects)} defect(s); {'; '.join(r.notes)}")
            return 1 if r.defects else 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
