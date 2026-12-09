#!/usr/bin/env python3
"""Check that machine binaries are freestanding: nothing to import from a host OS.

    python3 -I tools/ci/freestanding.py FILE...

ELF files (the kernel) must be 64-bit little-endian
x86-64 with the System V ABI byte (not GNU/Linux), no program interpreter,
no dynamic segment, no dynamic-linking or PLT sections, no glibc ABI note,
and no undefined symbols. PE files (the UEFI loader) must be x86-64 EFI
applications with empty import and delay-import tables: at run time they
get firmware services only through the system table, never by import.

The BIOS loader stages are not checked here: their linker scripts emit flat
binaries (OUTPUT_FORMAT(binary)), which have no headers, no symbols and no
way to name an import; their linker scripts assert their size and layout.

Exits 1 and names every problem when a file fails. Run by os-build after
the freestanding builds; tested by tools/ci/test_acceptance.py.
"""

from __future__ import annotations

import struct
import sys

PT_DYNAMIC, PT_INTERP = 2, 3
SHT_SYMTAB = 2
HOST_SECTIONS = {
    ".interp", ".dynamic", ".dynsym", ".dynstr", ".plt", ".plt.got", ".plt.sec",
    ".got.plt", ".rela.plt", ".gnu.version", ".gnu.version_r", ".gnu.version_d",
    ".gnu.hash", ".hash", ".note.ABI-tag", ".init_array.host",
}


def check_elf(data: bytes) -> list[str]:
    problems: list[str] = []
    if len(data) < 64:
        return ["truncated ELF header"]
    if data[4] != 2:
        problems.append("not ELF64")
    if data[5] != 1:
        problems.append("not little-endian")
    if data[7] != 0:
        problems.append(f"OS ABI is {data[7]}, not System V (0); 3 is GNU/Linux")
    (e_type, e_machine, _v, _entry, e_phoff, e_shoff, _flags, _ehsize,
     e_phentsize, e_phnum, e_shentsize, e_shnum, e_shstrndx) = struct.unpack_from(
        "<HHIQQQIHHHHHH", data, 16)
    if e_machine != 62:
        problems.append(f"machine is {e_machine}, not x86-64 (62)")
    if e_type == 3:
        problems.append("position-independent executable or shared object (ET_DYN)")
    for i in range(e_phnum):
        (p_type,) = struct.unpack_from("<I", data, e_phoff + i * e_phentsize)
        if p_type == PT_INTERP:
            problems.append("has a program interpreter (PT_INTERP)")
        if p_type == PT_DYNAMIC:
            problems.append("has a dynamic segment (PT_DYNAMIC)")
    if e_shnum == 0:
        return problems
    sections = []
    for i in range(e_shnum):
        sh = struct.unpack_from("<IIQQQQIIQQ", data, e_shoff + i * e_shentsize)
        sections.append(sh)
    names = sections[e_shstrndx]
    name_of = lambda off: data[names[4] + off:data.index(b"\0", names[4] + off)].decode()  # noqa: E731
    for sh in sections:
        name = name_of(sh[0])
        if name in HOST_SECTIONS:
            problems.append(f"has host-linking section {name}")
        if sh[1] == SHT_SYMTAB:
            strtab = sections[sh[6]]
            for j in range(1, sh[5] // 24):
                st_name, _info, _other, st_shndx = struct.unpack_from(
                    "<IBBH", data, sh[4] + j * 24)
                if st_shndx == 0:
                    start = strtab[4] + st_name
                    sym = data[start:data.index(b"\0", start)].decode(errors="replace")
                    problems.append(f"undefined symbol {sym or '(unnamed)'}")
    return problems


def check_pe(data: bytes) -> list[str]:
    (pe_off,) = struct.unpack_from("<I", data, 0x3C)
    if data[pe_off:pe_off + 4] != b"PE\0\0":
        return ["no PE signature"]
    problems: list[str] = []
    machine, = struct.unpack_from("<H", data, pe_off + 4)
    if machine != 0x8664:
        problems.append(f"machine is {machine:#x}, not x86-64")
    opt = pe_off + 24
    magic, = struct.unpack_from("<H", data, opt)
    if magic != 0x20B:
        return problems + ["not PE32+"]
    subsystem, = struct.unpack_from("<H", data, opt + 68)
    if subsystem != 10:
        problems.append(f"subsystem is {subsystem}, not an EFI application (10)")
    count, = struct.unpack_from("<I", data, opt + 108)
    dirs = [struct.unpack_from("<II", data, opt + 112 + 8 * i) for i in range(count)]
    for index, what in ((1, "import"), (13, "delay-import")):
        if index < count and dirs[index][1] != 0:
            problems.append(f"has a non-empty {what} table")
    return problems


def check(path: str) -> list[str]:
    with open(path, "rb") as f:
        data = f.read()
    if data[:4] == b"\x7fELF":
        return check_elf(data)
    if data[:2] == b"MZ":
        return check_pe(data)
    return ["neither ELF nor PE"]


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    failed = False
    for path in argv[1:]:
        try:
            problems = check(path)
        except (OSError, struct.error, ValueError, IndexError) as e:
            problems = [f"unreadable: {e}"]
        if problems:
            failed = True
            for p in problems:
                print(f"{path}: {p}")
        else:
            print(f"{path}: freestanding")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
