#!/usr/bin/env python3
"""Compare the BootInfo the UEFI and the BIOS loader handed to one kernel.

KOS-110. Run by tools/ci/os-kernel.sh on the serial logs of the two in-kernel
suite boots; tested by tools/ci/test_bootinfo_diff.py.

    python3 -I tools/ci/bootinfo_diff.py [--tolerance-kib N] [--bios-e820 FIRMWARE_LOG] [--uefi-raw] [--out DIR] UEFI_LOG BIOS_LOG

Each log holds one dump, printed by the kernel test `boot-info.dump`
(crates/fzkml-boot-info/src/dump.rs). Every difference is either *expected*,
with its class, or a *defect*. Anything no rule here names is a defect, so a
new field or a new kind of difference has to be looked at before it passes.

Classes of expected difference (ADR 0003, "Comparing the two paths"):

    boot source       which loader ran, and its name
    firmware info     firmware strings and revisions, RSDP and SMBIOS
                      addresses, ACPI revision, firmware entropy seed, and
                      memory the firmware keeps for itself
    framebuffer       present on the UEFI path only
    map granularity   the same free memory cut into different entries, and
                      the counts and sizes that follow from it
    loader placement  where each loader put the kernel, BootInfo, page
                      tables, stack and initramfs

Two bounds keep "expected" from hiding a wrong map. Both use the tolerance:

- free memory, `Usable` plus `LoaderReclaimable`, agrees in total. ADR 0003
  lets the kernel reuse both kinds immediately; `Usable` alone would mostly
  measure how much memory the firmware's boot services were using;
- so does, separately in each direction, the memory one path treats as RAM
  the kernel owns and the other as the firmware's.

The bounds still let a range of the wrong kind through if it is smaller than
the tolerance. --bios-e820 closes that for the BIOS path: it takes SeaBIOS's
debug log, which lists the E820 map the firmware built, and compares page by
page with no tolerance. Every page the kernel owns must be RAM there, every
whole page of RAM there must be the kernel's, and everything else must have
the kind ADR 0003 gives its E820 type.

--uefi-raw does the same for the UEFI path. OVMF logs no memory map, but the
loader's qemu-test build prints the bytes of each descriptor GetMemoryMap
returned, before it reads them ("uefi-map: " lines in the UEFI log). This tool
decodes them itself, and every range must have the kind ADR 0003 gives its
UEFI type, or be the loader's own allocation.

Exit code: 0 when every difference is expected, 1 on a defect, 2 when a log
has no complete, well-formed dump or firmware map. With --out, also writes uefi.txt, bios.txt
(the dumps alone) and report.txt.
"""

from __future__ import annotations

import argparse
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

PREFIX = "bootinfo-dump: "
FORMAT = "1"

# Set from the first measured Q35 dumps (ADR 0003, Q4): OVMF 2024.02 keeps
# 5848 KiB more than SeaBIOS 1.16.3. An absolute size, because the firmware's
# share does not grow with the machine's memory.
TOLERANCE_KIB = 8192

UEFI, BIOS = 1, 2
FLAG_INITRAMFS, FLAG_FRAMEBUFFER, FLAG_SMBIOS = 1, 2, 4
ENTROPY_FIRMWARE_SEED = 4

# Every field of a dump, in the order the kernel prints them.
INT_FIELDS = (
    "version", "header_size", "total_size", "flags", "boot_source", "bootinfo_phys",
    "physmap_virt_base", "page_table_root_phys", "memory_map_count", "memory_map_entry_size",
    "kernel_phys_start", "kernel_virt_start", "kernel_size", "kernel_entry_virt",
    "stack_phys", "stack_size", "initramfs_phys", "initramfs_size", "rsdp_phys", "rsdp_len",
    "smbios_phys", "fb_phys", "fb_size", "fb_width", "fb_height", "fb_stride", "fb_format",
    "firmware_revision", "uefi_revision", "entropy_flags", "entropy_seed_len",
)
TEXT_FIELDS = ("rsdp", "firmware_vendor", "loader_name", "cmdline")

FREE = {"Usable", "LoaderReclaimable"}
LOADED = {"KernelImage", "BootInfo", "BootStructures", "BootStack", "Initramfs"}
FIRMWARE = {"AcpiReclaimable", "AcpiNvs", "Reserved", "FirmwareRuntime"}
KINDS = FREE | LOADED | FIRMWARE | {"BadMemory"}
# Kinds whose size comes from the image or the protocol, not from the loader.
SAME_SIZE = ("KernelImage", "BootStack", "Initramfs")
GAP = "(not reported)"

BOOT_SOURCE = "boot source"
FIRMWARE_INFO = "firmware info"
FRAMEBUFFER = "framebuffer"
GRANULARITY = "map granularity"
PLACEMENT = "loader placement"


class BadDump(ValueError):
    """The log has no complete, well-formed dump."""


@dataclass
class Dump:
    lines: list[str]
    values: dict[str, int | str]
    map: list[tuple[int, int, str]]  # start, end, kind

    def __getitem__(self, name: str) -> int | str:
        return self.values[name]

    def total(self, kinds) -> int:
        return sum(end - start for start, end, kind in self.map if kind in kinds)


def parse(log: str) -> Dump:
    lines = [l.rstrip("\r") for l in log.split("\n")]
    lines = [l for l in lines if l.startswith(PREFIX)]
    if not lines:
        raise BadDump("no bootinfo-dump lines")
    body = [l[len(PREFIX):] for l in lines]
    if body[0] != f"begin {FORMAT}":
        raise BadDump(f"starts with {body[0]!r}, not 'begin {FORMAT}'")
    if sum(l.startswith("begin ") for l in body) != 1:
        raise BadDump("more than one dump in the log")
    if body[-1] != f"end {len(body) - 2}":
        raise BadDump(f"truncated: ends with {body[-1]!r} after {len(body) - 2} lines")

    values: dict[str, int | str] = {}
    entries: list[tuple[int, int, str]] = []
    for line in body[1:-1]:
        name, _, value = line.partition(" ")
        if name == "map":
            m = re.fullmatch(r"(0x[0-9a-f]{16}) (0x[0-9a-f]{16}) (\S+)", value)
            if not m or m[3] not in KINDS:
                raise BadDump(f"bad map line {line!r}")
            start = int(m[1], 16)
            entries.append((start, start + int(m[2], 16), m[3]))
        elif name in values:
            raise BadDump(f"field {name} appears twice")
        elif name in INT_FIELDS:
            try:
                values[name] = int(value, 0)
            except ValueError:
                raise BadDump(f"bad number in {line!r}") from None
        elif name in TEXT_FIELDS:
            values[name] = value
        else:
            raise BadDump(f"unknown field {name!r}")
    missing = [f for f in INT_FIELDS + TEXT_FIELDS if f not in values]
    if missing:
        raise BadDump(f"missing {', '.join(missing)}")
    if len(entries) != values["memory_map_count"]:
        raise BadDump(f"{len(entries)} map lines, memory_map_count {values['memory_map_count']}")
    for (_, end, _), (start, _, _) in zip(entries, entries[1:]):
        if start < end:
            raise BadDump("map entries unsorted or overlapping")
    if not re.fullmatch(r"(?:[0-9a-f]{2})+", str(values["rsdp"])) or (
        len(str(values["rsdp"])) != 2 * int(values["rsdp_len"])
        or values["rsdp_len"] not in (20, 36)
    ):
        raise BadDump("rsdp bytes do not match rsdp_len")
    return Dump(lines, values, entries)


@dataclass
class Report:
    expected: list[tuple[str, str]] = field(default_factory=list)
    defects: list[str] = field(default_factory=list)
    notes: list[str] = field(default_factory=list)

    def expect(self, klass: str, text: str) -> None:
        self.expected.append((klass, text))

    def defect(self, text: str) -> None:
        self.defects.append(text)

    def judge(self, ok: bool, klass: str, text: str) -> None:
        self.expect(klass, text) if ok else self.defect(text)


def shown(name: str, value: int | str) -> str:
    if isinstance(value, str):
        return value
    if name in ("version", "boot_source", "rsdp_len") or name.endswith(("_count", "_size", "_len")):
        return str(value)
    return hex(value)


def compare_fields(u: Dump, b: Dump, r: Report) -> None:
    if (u["boot_source"], b["boot_source"]) == (UEFI, BIOS):
        r.expect(BOOT_SOURCE, "boot_source: 1 (UEFI) / 2 (BIOS)")
    else:
        r.defect(
            f"boot_source: {u['boot_source']} / {b['boot_source']}; "
            "expected a UEFI dump (1), then a BIOS dump (2)"
        )

    # What ADR 0003 fixes for the BIOS path, where no firmware provides it.
    for name, value in [
        ("firmware_vendor", '""'), ("firmware_revision", 0), ("uefi_revision", 0),
        ("entropy_seed_len", 0),
    ]:
        if b[name] != value:
            r.defect(f"{name}: {shown(name, b[name])} on the BIOS path, which has none")

    # Flag words, bit by bit.
    fu, fb = int(u["flags"]), int(b["flags"])
    if (fu ^ fb) & FLAG_SMBIOS:
        r.expect(FIRMWARE_INFO, f"flags.SMBIOS: {bool(fu & 4)} / {bool(fb & 4)}")
    has_fb = bool(fu & FLAG_FRAMEBUFFER), bool(fb & FLAG_FRAMEBUFFER)
    if has_fb == (True, False):
        r.expect(FRAMEBUFFER, f"present ({u['fb_width']}x{u['fb_height']}) / absent")
    elif has_fb[1]:
        r.defect("framebuffer: present on the BIOS path, which provides none in v1")
    rest = (fu ^ fb) & ~(FLAG_SMBIOS | FLAG_FRAMEBUFFER)
    if rest:
        r.defect(f"flags: bits {rest:#x} differ ({fu:#x} / {fb:#x})")
    eu, eb = int(u["entropy_flags"]), int(b["entropy_flags"])
    if (eu ^ eb) & ENTROPY_FIRMWARE_SEED:
        r.judge(
            bool(eu & ENTROPY_FIRMWARE_SEED), FIRMWARE_INFO,
            f"firmware entropy seed: {bool(eu & 4)} / {bool(eb & 4)}",
        )
    if (eu ^ eb) & ~ENTROPY_FIRMWARE_SEED:
        r.defect(f"entropy_flags: CPU bits differ on one CPU model ({eu:#x} / {eb:#x})")

    compare_rsdp(u, b, r)

    handled = {"boot_source", "flags", "entropy_flags", "rsdp", "rsdp_len"}
    classes = {
        "loader_name": BOOT_SOURCE,
        "firmware_vendor": FIRMWARE_INFO,
        "firmware_revision": FIRMWARE_INFO,
        "uefi_revision": FIRMWARE_INFO,
        "entropy_seed_len": FIRMWARE_INFO,
        "rsdp_phys": FIRMWARE_INFO,
        "smbios_phys": FIRMWARE_INFO,
        "memory_map_count": GRANULARITY,
        "total_size": GRANULARITY,  # follows from the map and the strings
        "bootinfo_phys": PLACEMENT,
        "page_table_root_phys": PLACEMENT,
        "kernel_phys_start": PLACEMENT,
        "stack_phys": PLACEMENT,
        "initramfs_phys": PLACEMENT,
    }
    if has_fb == (True, False):
        handled |= {f for f in INT_FIELDS if f.startswith("fb_")}
    for name in INT_FIELDS + TEXT_FIELDS:
        if name in handled or u[name] == b[name]:
            continue
        text = f"{name}: {shown(name, u[name])} / {shown(name, b[name])}"
        if name in classes:
            r.expect(classes[name], text)
        else:
            r.defect(text)


def compare_rsdp(u: Dump, b: Dump, r: Report) -> None:
    """The two firmwares build their own RSDP for the same machine: it must
    name the same OEM, and may differ in revision, checksums and the
    addresses of the tables."""
    ru, rb = bytes.fromhex(str(u["rsdp"])), bytes.fromhex(str(b["rsdp"]))
    if (ru[:8], ru[9:15]) != (rb[:8], rb[9:15]):
        r.defect(f"rsdp: signature or OEM ID differ ({ru[9:15]!r} / {rb[9:15]!r})")
    if ru[15] != rb[15]:
        r.expect(FIRMWARE_INFO, f"rsdp revision: {ru[15]} / {rb[15]} ({len(ru)} / {len(rb)} bytes)")
    tables = [
        " and ".join(
            f"{name} {int.from_bytes(raw[a:z], 'little'):#x}"
            for name, a, z in [("rsdt", 16, 20), ("xsdt", 24, 32)]
            if len(raw) >= z
        )
        for raw in (ru, rb)
    ]
    if tables[0] != tables[1]:
        r.expect(FIRMWARE_INFO, f"rsdp tables at: {tables[0]} / {tables[1]}")
    elif ru != rb and ru[:8] + ru[9:16] == rb[:8] + rb[9:16]:
        r.defect(f"rsdp: bytes differ in no known field ({ru.hex()} / {rb.hex()})")


def overlay(u: Dump, b: Dump) -> list[tuple[int, int, str, str]]:
    """Both maps cut at every boundary: (start, end, UEFI kind, BIOS kind),
    where at least one path reports the range."""
    cuts = sorted({p for d in (u, b) for s, e, _ in d.map for p in (s, e)})

    def kinds(d: Dump) -> list[str]:
        out, i = [], 0
        for start in cuts[:-1]:
            while i < len(d.map) and d.map[i][1] <= start:
                i += 1
            inside = i < len(d.map) and d.map[i][0] <= start
            out.append(d.map[i][2] if inside else GAP)
        return out

    merged: list[tuple[int, int, str, str]] = []
    for start, end, ku, kb in zip(cuts, cuts[1:], kinds(u), kinds(b)):
        if merged and merged[-1][1:] == (start, ku, kb):
            merged[-1] = (merged[-1][0], end, ku, kb)
        elif (ku, kb) != (GAP, GAP):
            merged.append((start, end, ku, kb))
    return merged


def classify_kinds(ku: str, kb: str) -> str | None:
    """The class of a range that has two different kinds, or None if it is a
    defect."""
    pair = {ku, kb}
    if pair <= FREE:
        return GRANULARITY
    if pair <= FREE | LOADED:
        return PLACEMENT
    if pair <= FREE | LOADED | FIRMWARE:
        return FIRMWARE_INFO
    if GAP in pair and pair <= {GAP, "Reserved", "FirmwareRuntime"}:
        # A gap means "not RAM, or not reported".
        return FIRMWARE_INFO
    # Faulty memory seen by one path only, or RAM the other does not report.
    return None


def kib(n: int) -> str:
    return f"{n // 1024} KiB"


def compare_maps(u: Dump, b: Dump, r: Report, tolerance: int) -> None:
    summary: dict[tuple[str, str, str], list[int]] = {}
    uefi_only = bios_only = 0
    for start, end, ku, kb in overlay(u, b):
        if ku == kb:
            continue
        klass = classify_kinds(ku, kb)
        if klass is None:
            r.defect(f"memory {start:#x}-{end:#x}: {ku} / {kb}")
            continue
        summary.setdefault((klass, ku, kb), []).append(end - start)
        owned = FREE | LOADED
        if ku in owned and kb in FIRMWARE:
            uefi_only += end - start
        elif kb in owned and ku in FIRMWARE:
            bios_only += end - start
    for (klass, ku, kb), sizes in sorted(summary.items()):
        r.expect(klass, f"memory {ku} / {kb}: {kib(sum(sizes))} in {len(sizes)} range(s)")

    for kind in SAME_SIZE:
        su, sb = u.total({kind}), b.total({kind})
        if su != sb:
            r.defect(f"{kind} entries: {kib(su)} / {kib(sb)}; the same image gives the same size")

    def bound(what: str, value: int) -> None:
        text = f"{what}: {kib(value)}, tolerance {kib(tolerance)}"
        r.notes.append(text) if value <= tolerance else r.defect(text)

    fu, fb = u.total(FREE), b.total(FREE)
    r.notes.append(
        f"free memory (Usable + LoaderReclaimable): {kib(fu)} / {kib(fb)}; "
        f"Usable alone: {kib(u.total({'Usable'}))} / {kib(b.total({'Usable'}))}"
    )
    bound("free memory differs by", abs(fu - fb))
    bound("the kernel's on UEFI, the firmware's on BIOS", uefi_only)
    bound("the kernel's on BIOS, the firmware's on UEFI", bios_only)


def compare(u: Dump, b: Dump, tolerance_kib: int = TOLERANCE_KIB) -> Report:
    r = Report()
    compare_fields(u, b, r)
    compare_maps(u, b, r, tolerance_kib * 1024)
    return r


def render(r: Report) -> str:
    out = ["BootInfo, UEFI / BIOS", ""]
    for klass in (BOOT_SOURCE, FIRMWARE_INFO, FRAMEBUFFER, GRANULARITY, PLACEMENT):
        items = [text for k, text in r.expected if k == klass]
        if items:
            out += [f"expected, {klass}:", *(f"  {i}" for i in items)]
    out += ["", "memory totals:", *(f"  {n}" for n in r.notes), ""]
    out += [f"DEFECT: {d}" for d in r.defects]
    verdict = f"{len(r.defects)} defect(s)" if r.defects else "no unclassified difference"
    out.append(f"bootinfo-diff: {len(r.expected)} expected difference(s), {verdict}")
    return "\n".join(out) + "\n"


PAGE = 4096
E820_RAM = 1


def parse_e820(log: str) -> list[tuple[int, int, int]]:
    """The E820 map in a SeaBIOS debug log: start, end, type."""
    lines = log.replace("\r", "").split("\n")
    heads = [i for i, l in enumerate(lines) if re.fullmatch(r"e820 map has \d+ items:", l)]
    if len(heads) != 1:
        raise BadDump(f"{len(heads)} E820 maps in the firmware log, expected 1")
    count = int(lines[heads[0]].split()[3])
    out = []
    for i, line in enumerate(lines[heads[0] + 1 : heads[0] + 1 + count]):
        m = re.fullmatch(rf"\s*{i}: ([0-9a-f]{{16}}) - ([0-9a-f]{{16}}) = (\d+) .*", line)
        if not m:
            raise BadDump(f"bad E820 line {line!r}")
        out.append((int(m[1], 16), int(m[2], 16), int(m[3])))
    if len(out) != count:
        raise BadDump(f"E820 map cut short: {len(out)} of {count} lines")
    return out


def outside(ranges: list[tuple[int, int]], cover: list[tuple[int, int]]) -> list[tuple[int, int]]:
    """The parts of `ranges` that `cover` does not reach."""
    out = []
    for start, end in ranges:
        for a, b in sorted(cover):
            if b <= start or a >= end:
                continue
            if a > start:
                out.append((start, a))
            start = max(start, b)
        if start < end:
            out.append((start, end))
    return out


# ADR 0003, "Translation rules". Any other type: Reserved.
E820_KINDS = {E820_RAM: "Usable", 3: "AcpiReclaimable", 4: "AcpiNvs", 5: "BadMemory"}
# Where ranges overlap after rounding, the first of these wins.
STRICTEST_FIRST = ("BadMemory", "Reserved", "AcpiNvs", "AcpiReclaimable", "Usable")


def translate_e820(e820: list[tuple[int, int, int]]) -> list[tuple[int, int, str]]:
    """The canonical map ADR 0003 gives for `e820`, before the loader takes
    memory for itself. Written from the ADR, not from the loader."""
    ranges = []
    for start, end, t in e820:
        kind = E820_KINDS.get(t, "Reserved")
        if kind == "Usable":
            start, end = -(-start // PAGE) * PAGE, end // PAGE * PAGE
        else:
            start, end = start // PAGE * PAGE, -(-end // PAGE) * PAGE
        if start < end:
            ranges.append((start, end, kind))
    cuts = sorted({p for s, e, _ in ranges for p in (s, e)})
    out: list[tuple[int, int, str]] = []
    for start, end in zip(cuts, cuts[1:]):
        here = {kind for s, e, kind in ranges if s <= start and end <= e}
        if not here:
            continue
        kind = next(k for k in STRICTEST_FIRST if k in here)
        if out and out[-1][1:] == (start, kind):
            out[-1] = (out[-1][0], end, kind)
        else:
            out.append((start, end, kind))
    return out


def check_e820(bios: Dump, e820: list[tuple[int, int, int]], r: Report) -> None:
    """Every range must have the kind ADR 0003 gives the firmware's entry.
    RAM may be any kind the kernel or the loader owns."""
    want_map = translate_e820(e820)
    owned = FREE | LOADED
    for s, e, want, kind in overlay(Dump([], {}, want_map), bios):
        if kind == want or (want == "Usable" and kind in owned):
            continue
        if kind in owned:
            r.defect(f"BIOS map gives the kernel {s:#x}-{e:#x}, which is not RAM in the firmware's E820 map")
        elif want == "Usable":
            r.defect(f"BIOS map keeps {s:#x}-{e:#x} from the kernel, which is RAM in the firmware's E820 map")
        else:
            r.defect(f"BIOS map has {s:#x}-{e:#x} as {kind}; the firmware's E820 map means {want}")
    ram = sum(e - s for s, e, kind in want_map if kind == "Usable")
    r.notes.append(f"BIOS map checked against the firmware's {len(e820)} E820 entries: {kib(ram)} of RAM")


# ADR 0003, "Memory kinds and ownership at handoff". Any other type: Reserved.
UEFI_KINDS = {
    1: "LoaderReclaimable", 2: "LoaderReclaimable", 3: "LoaderReclaimable", 4: "LoaderReclaimable",
    5: "FirmwareRuntime", 6: "FirmwareRuntime", 7: "Usable", 8: "BadMemory",
    9: "AcpiReclaimable", 10: "AcpiNvs",
}
LOADER_DATA = 2


def parse_uefi_map(log: str) -> list[tuple[int, int, int]]:
    """The raw UEFI memory map in a serial log: start, end, type."""
    lines = [l.rstrip("\r") for l in log.split("\n") if l.startswith("uefi-map: ")]
    body = [l[len("uefi-map: "):] for l in lines]
    if not body or body.count("begin") != 1 or body[0] != "begin":
        raise BadDump("no single raw UEFI memory map in the log")
    if body[-1] != f"end {len(body) - 2}":
        raise BadDump("raw UEFI memory map cut short")
    out = []
    for line in body[1:-1]:
        # Type u32, padding, PhysicalStart, VirtualStart, NumberOfPages, Attribute.
        if not re.fullmatch(r"[0-9a-f]{80,}", line) or len(line) % 2:
            raise BadDump(f"bad UEFI descriptor {line!r}")
        raw = bytes.fromhex(line)
        start, pages = (int.from_bytes(raw[i : i + 8], "little") for i in (8, 24))
        if pages:
            out.append((start, start + pages * PAGE, int.from_bytes(raw[:4], "little")))
    out.sort()
    for (_, end, _), (start, _, _) in zip(out, out[1:]):
        if start < end:
            raise BadDump("raw UEFI memory map overlaps")
    return out


def check_uefi_map(uefi: Dump, raw: list[tuple[int, int, int]], r: Report) -> None:
    whole = [(s, e) for s, e, _ in raw]
    for s, e in outside([(s, e) for s, e, _ in uefi.map], whole):
        r.defect(f"UEFI map reports {s:#x}-{e:#x}, which the firmware's map does not")
    for s, e in outside(whole, [(s, e) for s, e, _ in uefi.map]):
        r.defect(f"UEFI map leaves out {s:#x}-{e:#x}, which the firmware's map reports")
    for start, end, efi in raw:
        want = UEFI_KINDS.get(efi, "Reserved")
        for s, e, kind in uefi.map:
            s, e = max(s, start), min(e, end)
            if s < e and kind != want and not (kind in LOADED and efi == LOADER_DATA):
                r.defect(f"UEFI map has {s:#x}-{e:#x} as {kind}; the firmware's type {efi} means {want}")
    r.notes.append(f"UEFI map checked against the firmware's {len(raw)} raw descriptors")


def main(argv: list[str]) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--tolerance-kib", type=int, default=TOLERANCE_KIB)
    p.add_argument("--bios-e820", type=Path, metavar="FIRMWARE_LOG")
    p.add_argument("--uefi-raw", action="store_true")
    p.add_argument("--out", type=Path)
    p.add_argument("uefi", type=Path)
    p.add_argument("bios", type=Path)
    a = p.parse_args(argv)
    dumps = []
    for path in (a.uefi, a.bios):
        try:
            dumps.append(parse(path.read_text(errors="replace")))
        except (OSError, BadDump) as e:
            print(f"bootinfo_diff.py: {path}: {e}", file=sys.stderr)
            return 2
    r = compare(*dumps, a.tolerance_kib)
    if a.bios_e820:
        try:
            check_e820(dumps[1], parse_e820(a.bios_e820.read_text(errors="replace")), r)
        except (OSError, BadDump) as e:
            print(f"bootinfo_diff.py: {a.bios_e820}: {e}", file=sys.stderr)
            return 2
    if a.uefi_raw:
        try:
            check_uefi_map(dumps[0], parse_uefi_map(a.uefi.read_text(errors="replace")), r)
        except (OSError, BadDump) as e:
            print(f"bootinfo_diff.py: {a.uefi}: {e}", file=sys.stderr)
            return 2
    text = render(r)
    print(text, end="")
    if a.out:
        a.out.mkdir(parents=True, exist_ok=True)
        for name, d in zip(("uefi.txt", "bios.txt"), dumps):
            (a.out / name).write_text("\n".join(d.lines) + "\n")
        (a.out / "report.txt").write_text(text)
    return 1 if r.defects else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
