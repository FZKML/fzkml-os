#!/usr/bin/env python3
"""ELF64 corpus for fzkml-elf (KOS-102): valid images and malformed ones.

Every image is packed here by hand with `struct`, from the ELF64 and
x86-64 psABI layouts, without using the crate. MANIFEST names, per file, the
limits profile to parse it with and the result the parser must give. The
files also seed the fuzz target.

    elf_corpus.py write [--dir DIR]
    elf_corpus.py check [--dir DIR]

Exit status: 0 ok, 1 check failed, 2 usage error.
"""

import argparse
import pathlib
import struct
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
DEFAULT_DIR = ROOT / "crates/fzkml-elf/tests/corpus"

KERNEL_BASE = 0xFFFF_FFFF_8000_0000
USER_BASE = 0x40_0000
PAGE = 0x1000

ET_EXEC, ET_DYN = 2, 3
EM_X86_64, EM_AARCH64 = 62, 183
PT_LOAD, PT_DYNAMIC, PT_INTERP, PT_NOTE = 1, 2, 3, 4
PT_TLS = 7
PT_GNU_STACK = 0x6474_E551
PF_X, PF_W, PF_R = 1, 2, 4

EHDR = "<4sBBBBB7sHHIQQQIHHHHHH"  # 64 bytes
PHDR = "<IIQQQQQQ"  # 56 bytes
assert struct.calcsize(EHDR) == 64 and struct.calcsize(PHDR) == 56

# Error codes, as fzkml-elf numbers them.
CODES = (
    "TooShort FileTooLarge BadMagic BadClass BadEndianness BadVersion BadType "
    "BadMachine BadHeaderSize BadProgramHeaderTable BadLoadSegmentCount "
    "NotStatic BadSegment SegmentNotPageAligned SegmentOutsideWindow "
    "SegmentsUnsorted SegmentsOverlap WritableAndExecutable MemoryTooLarge "
    "BadEntry ThreadLocalStorage ExecutableStack"
).split()
CODE = {name: i for i, name in enumerate(CODES, start=1)}


def image(
    *,
    base=KERNEL_BASE,
    segments=None,
    extra=(),
    entry_off=0x1000,
    ident=None,
    e_type=ET_EXEC,
    machine=EM_X86_64,
    version=1,
    phentsize=56,
    phoff=64,
    phnum=None,
    file_size=None,
):
    """A static x86-64 executable laid out like a linked kernel: headers
    and .text in the first segment, then .rodata, then .data with .bss.
    `segments` are (p_type, flags, offset, vaddr_off, filesz, memsz, align);
    `extra` are appended program headers."""
    if segments is None:
        segments = [
            (PT_LOAD, PF_R | PF_X, 0x0000, 0x0000, 0x2000, 0x2000, PAGE),
            (PT_LOAD, PF_R, 0x2000, 0x2000, 0x1000, 0x1000, PAGE),
            (PT_LOAD, PF_R | PF_W, 0x3000, 0x3000, 0x0800, 0x5000, PAGE),
        ]
    headers = list(segments) + [
        (PT_GNU_STACK, PF_R | PF_W, 0, 0, 0, 0, 16)
    ] + list(extra)
    size = file_size if file_size is not None else 0x3800
    out = bytearray(size)
    # Recognisable segment contents: int3 in text, a counter elsewhere.
    for i in range(0x100 + 64 * 0, min(size, 0x2000)):
        out[i] = 0xCC
    for i in range(0x2000, size):
        out[i] = i & 0xFF
    if ident is None:
        ident = (b"\x7fELF", 2, 1, 1, 0, 0, bytes(7))
    struct.pack_into(
        EHDR, out, 0, *ident,
        e_type, machine, version,
        base + entry_off,  # e_entry
        phoff,
        0,  # e_shoff: no section headers
        0,  # e_flags
        64,  # e_ehsize
        phentsize,
        len(headers) if phnum is None else phnum,
        0, 0, 0,  # e_shentsize, e_shnum, e_shstrndx
    )
    if 0 <= phoff and phoff + len(headers) * 56 <= size:
        for i, (pt, fl, off, voff, fsz, msz, al) in enumerate(headers):
            vaddr = (base + voff) & 0xFFFF_FFFF_FFFF_FFFF
            struct.pack_into(
                PHDR, out, phoff + i * 56, pt, fl, off, vaddr, vaddr, fsz, msz, al
            )
    return bytes(out)


def seg(i, **change):
    """The default segments with segment i changed."""
    names = ("p_type", "flags", "offset", "vaddr_off", "filesz", "memsz", "align")
    s = [
        [PT_LOAD, PF_R | PF_X, 0x0000, 0x0000, 0x2000, 0x2000, PAGE],
        [PT_LOAD, PF_R, 0x2000, 0x2000, 0x1000, 0x1000, PAGE],
        [PT_LOAD, PF_R | PF_W, 0x3000, 0x3000, 0x0800, 0x5000, PAGE],
    ]
    for k, v in change.items():
        s[i][names.index(k)] = v
    return [tuple(x) for x in s]


def corpus():
    """(file, profile, expected) -> bytes, in MANIFEST order."""
    ok = image()
    files = [
        ("valid-kernel.elf", "kernel", "ok", ok),
        ("valid-one-segment.elf", "kernel", "ok", image(
            segments=[(PT_LOAD, PF_R | PF_X, 0, 0, 0x1000, 0x1000, PAGE)],
            entry_off=0x100, file_size=0x1000)),
        ("valid-small-profile.elf", "small", "ok", ok),
        # p_align 0 means "no alignment", as 1 does.
        ("valid-align-zero.elf", "kernel", "ok", image(segments=seg(1, align=0))),
        ("valid-process.elf", "process", "ok", image(base=USER_BASE)),
    ]

    def bad(name, code, data, profile="kernel"):
        files.append((f"bad-{CODE[code]:02}-{name}.elf", profile, code, data))

    bad("too-short", "TooShort", ok[:63])
    bad("file-too-large", "FileTooLarge", ok + bytes(0x1000), "small")
    bad("magic", "BadMagic", b"\x7fELG" + ok[4:])
    bad("class-32", "BadClass", image(ident=(b"\x7fELF", 1, 1, 1, 0, 0, bytes(7))))
    bad("big-endian", "BadEndianness", image(ident=(b"\x7fELF", 2, 2, 1, 0, 0, bytes(7))))
    bad("ident-version", "BadVersion", image(ident=(b"\x7fELF", 2, 1, 0, 0, 0, bytes(7))))
    bad("e-version", "BadVersion", image(version=2))
    bad("static-pie", "BadType", image(e_type=ET_DYN, base=0))
    bad("aarch64", "BadMachine", image(machine=EM_AARCH64))
    bad("phentsize", "BadHeaderSize", image(phentsize=64))
    bad("phnum-zero", "BadProgramHeaderTable", image(phnum=0))
    bad("phnum-xnum", "BadProgramHeaderTable", image(phnum=0xFFFF))
    bad("phoff-misaligned", "BadProgramHeaderTable", image(phoff=68))
    bad("phoff-past-end", "BadProgramHeaderTable", image(phoff=0x3800 - 56))
    bad("too-many-headers", "BadProgramHeaderTable", image(
        extra=[(PT_NOTE, PF_R, 0, 0, 0, 0, 4)] * 2), "small")
    bad("no-load", "BadLoadSegmentCount", image(segments=[
        (PT_NOTE, PF_R, 0, 0, 0, 0, 4)]))
    bad("too-many-loads", "BadLoadSegmentCount", image(
        extra=[(PT_LOAD, PF_R, 0x3000, 0x8000, 0x800, 0x1000, PAGE)]), "small")
    bad("interp", "NotStatic", image(extra=[(PT_INTERP, PF_R, 0x2000, 0x2000, 0x10, 0x10, 1)]))
    bad("dynamic", "NotStatic", image(extra=[(PT_DYNAMIC, PF_R | PF_W, 0x3000, 0x3000, 0x100, 0x100, 8)]))
    bad("filesz-over-memsz", "BadSegment", image(segments=seg(2, memsz=0x400)))
    bad("file-range-past-end", "BadSegment", image(segments=seg(2, filesz=0x1000)))
    bad("memsz-zero", "BadSegment", image(segments=seg(1, filesz=0, memsz=0)))
    bad("align-not-power-of-two", "BadSegment", image(segments=seg(1, align=0x3000)))
    bad("offset-vaddr-incongruent", "BadSegment", image(segments=seg(1, offset=0x2800)))
    bad("vaddr-wraps", "BadSegment", image(segments=seg(2, vaddr_off=0x7FFF_F000)))
    bad("not-page-aligned", "SegmentNotPageAligned", image(
        segments=seg(1, offset=0x2100, vaddr_off=0x2100, filesz=0xF00, memsz=0xF00, align=0x100)))
    bad("lower-half", "SegmentOutsideWindow", image(base=0x40_0000))
    bad("unsorted", "SegmentsUnsorted", image(segments=[seg(0)[1], seg(0)[0], seg(0)[2]]))
    bad("overlap", "SegmentsOverlap", image(segments=seg(0, memsz=0x3000)))
    bad("rwx", "WritableAndExecutable", image(segments=seg(2, flags=PF_R | PF_W | PF_X)))
    bad("memory-too-large", "MemoryTooLarge", image(segments=seg(2, memsz=0x400_0000)))
    bad("entry-in-rodata", "BadEntry", image(entry_off=0x2000))
    bad("entry-past-end", "BadEntry", image(entry_off=0x8000))
    bad("entry-zero", "BadEntry", image(entry_off=-KERNEL_BASE))
    bad("process-kernel-half", "SegmentOutsideWindow", ok, "process")
    bad("process-null-guard", "SegmentOutsideWindow", image(base=0xF000), "process")
    bad("process-rwx", "WritableAndExecutable", image(
        base=USER_BASE, segments=seg(2, flags=PF_R | PF_W | PF_X)), "process")
    bad("tls", "ThreadLocalStorage", image(
        base=USER_BASE, extra=[(PT_TLS, PF_R, 0x2000, 0x2000, 0x10, 0x10, 8)]), "process")
    bad("executable-stack", "ExecutableStack", image(
        base=USER_BASE, extra=[(PT_GNU_STACK, PF_R | PF_W | PF_X, 0, 0, 0, 0, 16)]), "process")
    return files


def manifest(files):
    lines = [
        "# fzkml-elf corpus (KOS-102). Generated by tools/fixtures/elf_corpus.py;",
        "# do not edit.",
        "# file<TAB>profile<TAB>expected",
        "#   profile: kernel = Limits::KERNEL; process = Limits::PROCESS;",
        "#            small = Limits::KERNEL with",
        "#            max_file_size 0x3800, max_program_headers 5,",
        "#            max_load_segments 3",
        '#   expected: "ok", or "<code> <name>" of fzkml_elf::ElfError',
    ]
    for name, profile, want, _ in files:
        w = want if want == "ok" else f"{CODE[want]} {want}"
        lines.append(f"{name}\t{profile}\t{w}")
    return "\n".join(lines) + "\n"


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("mode", choices=["write", "check"])
    ap.add_argument("--dir", type=pathlib.Path, default=DEFAULT_DIR)
    args = ap.parse_args(argv)

    files = corpus()
    names = [f[0] for f in files]
    assert len(names) == len(set(names)), "duplicate corpus name"
    wanted = {name: data for name, _, _, data in files}
    wanted["MANIFEST"] = manifest(files).encode()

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
            problems.append(f"{path.name}: not a generated corpus file")
    for p in problems:
        print(f"violation: {p}", file=sys.stderr)
    if problems:
        print("run: tools/fixtures/elf_corpus.py write", file=sys.stderr)
        return 1
    print(f"elf corpus: {len(wanted)} files ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
