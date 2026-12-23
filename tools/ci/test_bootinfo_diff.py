#!/usr/bin/env python3
"""Tests for bootinfo_diff.py, the comparison of the two boot paths (KOS-110).

    python3 -I tools/ci/test_bootinfo_diff.py

Synthetic dumps only. The fixture pair has every class of expected difference
and must pass; each controlled defect must fail and be named. The dumps the
Rust writer is tested against must parse, so the two sides share one format.
Standard library only.
"""

from __future__ import annotations

import io
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

HERE = Path(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, str(HERE))

import bootinfo_diff as bd  # noqa: E402

GOLDEN = HERE.parents[1] / "crates/fzkml-boot-info/tests/dumps"
K, M = 1 << 10, 1 << 20


def rsdp(revision: int, rsdt: int, xsdt: int = 0, oem: bytes = b"BOCHS ") -> str:
    raw = b"RSD PTR \0" + oem + bytes([revision]) + rsdt.to_bytes(4, "little")
    if revision >= 2:
        raw += (36).to_bytes(4, "little") + xsdt.to_bytes(8, "little") + bytes(4)
    return raw.hex()


COMMON = {
    "version": 1, "header_size": 320, "physmap_virt_base": 0xFFFF_8000_0000_0000,
    "memory_map_entry_size": 24, "kernel_virt_start": 0xFFFF_FFFF_8000_0000,
    "kernel_size": 448 * K, "kernel_entry_virt": 0xFFFF_FFFF_8000_0000,
    "stack_size": 64 * K, "initramfs_size": 21, "cmdline": '"fzkml.test=ktest"',
    "fb_phys": 0, "fb_size": 0, "fb_width": 0, "fb_height": 0, "fb_stride": 0, "fb_format": 0,
}


def loaded(base: int) -> list[tuple[int, int, str]]:
    """The loader's allocations, back to back from `base`: 640 KiB."""
    out, at = [], base
    for kind, size in [("KernelImage", 448 * K), ("BootStack", 64 * K), ("BootInfo", 64 * K),
                       ("BootStructures", 60 * K), ("Initramfs", 4 * K)]:
        out.append((at, at + size, kind))
        at += size
    return out


def uefi() -> tuple[dict, list]:
    values = COMMON | {
        "flags": 7, "boot_source": 1, "total_size": 700, "bootinfo_phys": 32 * M + 512 * K,
        "page_table_root_phys": 32 * M + 576 * K, "kernel_phys_start": 32 * M,
        "stack_phys": 32 * M + 448 * K, "initramfs_phys": 32 * M + 636 * K,
        "rsdp_phys": 0x3F00000, "rsdp": rsdp(2, 0x3F01000, 0x3F02000), "rsdp_len": 36,
        "smbios_phys": 0x3E00000, "firmware_vendor": '"EDK II"', "firmware_revision": 0x10000,
        "uefi_revision": 0x20046, "loader_name": '"fzkml-boot-uefi 0.0.0"',
        "entropy_flags": 7, "entropy_seed_len": 32,
        "fb_phys": 0x8000_0000, "fb_size": 3 * M, "fb_width": 1024, "fb_height": 768,
        "fb_stride": 4096, "fb_format": 1,
    }
    map_ = [
        (0, 640 * K, "Usable"), (1 * M, 16 * M, "Usable"), (16 * M, 32 * M, "LoaderReclaimable"),
        *loaded(32 * M), (32 * M + 640 * K, 58 * M, "Usable"), (58 * M, 60 * M, "FirmwareRuntime"),
        (60 * M, 61 * M, "AcpiReclaimable"), (61 * M, 63 * M, "AcpiNvs"), (63 * M, 64 * M, "Usable"),
        (0xE000_0000, 0xF000_0000, "Reserved"),
    ]
    return values, map_


def bios() -> tuple[dict, list]:
    values = COMMON | {
        "flags": 1, "boot_source": 2, "total_size": 500, "bootinfo_phys": 16 * M + 512 * K,
        "page_table_root_phys": 16 * M + 576 * K, "kernel_phys_start": 16 * M,
        "stack_phys": 16 * M + 448 * K, "initramfs_phys": 16 * M + 636 * K,
        "rsdp_phys": 0xF52C0, "rsdp": rsdp(0, 0x3FE1000), "rsdp_len": 20, "smbios_phys": 0,
        "firmware_vendor": '""', "firmware_revision": 0, "uefi_revision": 0,
        "loader_name": '"fzkml-boot-bios 0.0.0"', "entropy_flags": 3, "entropy_seed_len": 0,
    }
    map_ = [
        (0, 32 * K, "LoaderReclaimable"), (32 * K, 636 * K, "Usable"), (636 * K, 640 * K, "Reserved"),
        (960 * K, 1 * M, "Reserved"), (1 * M, 16 * M, "Usable"), *loaded(16 * M),
        (16 * M + 640 * K, 64 * M - 128 * K, "Usable"), (64 * M - 128 * K, 64 * M, "Reserved"),
        (0xB000_0000, 0xC000_0000, "Reserved"),
    ]
    return values, map_


def text(side: tuple[dict, list]) -> str:
    values, map_ = side
    values = values | {"memory_map_count": len(map_)}
    lines = [f"{k} {v}" for k, v in values.items()]
    lines += [f"map {s:#018x} {e - s:#018x} {kind}" for s, e, kind in map_]
    body = "".join(f"{bd.PREFIX}{l}\r\n" for l in lines)
    return (
        f"FZKML kernel 0.0.0\r\n{bd.PREFIX}begin 1\r\n{body}{bd.PREFIX}end {len(lines)}\r\n"
        "fzkml-test: ktest.boot-info.dump pass\r\n"
    )


def diff(u, b) -> bd.Report:
    return bd.compare(bd.parse(text(u)), bd.parse(text(b)))


def replace(map_: list, start: int, *new: tuple[int, int, str]) -> list:
    """`map_` with the entry at `start` replaced."""
    assert any(e[0] == start for e in map_), hex(start)
    return [n for e in map_ for n in (new if e[0] == start else (e,))]


class Expected(unittest.TestCase):
    def test_every_class_and_no_defect(self):
        r = diff(uefi(), bios())
        self.assertEqual(r.defects, [])
        self.assertEqual(
            {k for k, _ in r.expected},
            {bd.BOOT_SOURCE, bd.FIRMWARE_INFO, bd.FRAMEBUFFER, bd.GRANULARITY, bd.PLACEMENT},
        )
        self.assertIn("no unclassified difference", bd.render(r))

    def test_no_framebuffer_on_either_path(self):
        u, um = uefi()
        u |= {f: 0 for f in u if f.startswith("fb_")} | {"flags": 5}
        r = diff((u, um), bios())
        self.assertEqual(r.defects, [])
        self.assertNotIn(bd.FRAMEBUFFER, {k for k, _ in r.expected})


class Defects(unittest.TestCase):
    def assertDefect(self, r: bd.Report, *words: str) -> None:
        self.assertEqual(len(r.defects), len(words), r.defects)
        for word in words:
            self.assertTrue(any(word in d for d in r.defects), (word, r.defects))

    def test_fields_that_must_agree(self):
        for name, value in [
            ("kernel_size", 452 * K), ("kernel_virt_start", 0xFFFF_FFFF_8020_0000),
            ("kernel_entry_virt", 0xFFFF_FFFF_8000_1000), ("cmdline", '"other"'),
            ("initramfs_size", 22), ("stack_size", 128 * K), ("physmap_virt_base", 0),
            ("version", 2), ("header_size", 328), ("memory_map_entry_size", 32),
        ]:
            with self.subTest(name):
                b, bm = bios()
                self.assertDefect(diff(uefi(), (b | {name: value}, bm)), name + ":")

    def test_what_the_bios_path_cannot_have(self):
        fb = {f: v for f, v in uefi()[0].items() if f.startswith("fb_")}
        for change, words in [
            ({"firmware_vendor": '"SeaBIOS"'}, ["firmware_vendor"]),
            ({"uefi_revision": 1}, ["uefi_revision"]),
            ({"entropy_seed_len": 32}, ["entropy_seed_len"]),
            (fb | {"flags": 3}, ["framebuffer"]),
        ]:
            with self.subTest(change):
                b, bm = bios()
                self.assertDefect(diff(uefi(), (b | change, bm)), *words)

    def test_flag_bits(self):
        b, bm = bios()
        self.assertDefect(diff(uefi(), (b | {"flags": 0}, bm)), "flags: bits 0x1")
        self.assertDefect(diff(uefi(), (b | {"entropy_flags": 1}, bm)), "entropy_flags")

    def test_rsdp_of_another_machine(self):
        b, bm = bios()
        self.assertDefect(diff(uefi(), (b | {"rsdp": rsdp(0, 1, oem=b"OTHER ")}, bm)), "rsdp")

    def test_logs_swapped_or_from_one_path(self):
        self.assertTrue(any("boot_source" in d for d in diff(bios(), uefi()).defects))
        self.assertDefect(diff(bios(), bios()), "boot_source")

    def test_ram_one_path_does_not_report(self):
        # The BIOS map loses 4 KiB: far below the tolerance, still a defect.
        b, bm = bios()
        bm = replace(bm, 1 * M, (1 * M, 16 * M - 4 * K, "Usable"))
        self.assertDefect(diff(uefi(), (b, bm)), "Usable / (not reported)")

    def test_faulty_memory_on_one_path(self):
        b, bm = bios()
        bm = replace(bm, 1 * M, (1 * M, 2 * M, "BadMemory"), (2 * M, 16 * M, "Usable"))
        self.assertDefect(diff(uefi(), (b, bm)), "Usable / BadMemory")

    def test_free_memory_beyond_the_tolerance(self):
        b, bm = bios()
        bm = replace(bm, 1 * M, (1 * M, 14 * M + 512 * K, "Reserved"), (14 * M + 512 * K, 16 * M, "Usable"))
        self.assertDefect(
            diff(uefi(), (b, bm)), "free memory differs", "the kernel's on UEFI, the firmware's on BIOS"
        )

    def test_opposite_errors_do_not_cancel(self):
        # Each path loses 9 MiB, in different places: the totals still agree.
        (u, um), (b, bm) = uefi(), bios()
        um = replace(um, 16 * M, (16 * M, 23 * M, "LoaderReclaimable"), (23 * M, 32 * M, "Reserved"))
        bm = replace(bm, 1 * M, (1 * M, 10 * M, "Reserved"), (10 * M, 16 * M, "Usable"))
        self.assertDefect(
            diff((u, um), (b, bm)),
            "the kernel's on UEFI, the firmware's on BIOS",
            "the kernel's on BIOS, the firmware's on UEFI",
        )

    def test_kernel_image_range_of_another_size(self):
        b, bm = bios()
        at = 16 * M + 640 * K
        bm = replace(bm, at, (at, at + 4 * K, "KernelImage"), (at + 4 * K, 64 * M - 128 * K, "Usable"))
        self.assertDefect(diff(uefi(), (b, bm)), "KernelImage entries")


class Parsing(unittest.TestCase):
    def refused(self, log: str, why: str) -> None:
        with self.assertRaises(bd.BadDump) as e:
            bd.parse(log)
        self.assertIn(why, str(e.exception))

    def test_golden_dumps_of_the_rust_writer(self):
        for name, source in [("valid-uefi", 1), ("valid-bios", 2)]:
            with self.subTest(name):
                d = bd.parse((GOLDEN / f"{name}.txt").read_text())
                self.assertEqual(d["boot_source"], source)
                self.assertEqual(len(d.map), d["memory_map_count"])

    def test_malformed_logs(self):
        good = text(bios())
        lines = good.split("\r\n")
        self.refused("FZKML kernel\n", "no bootinfo-dump lines")
        self.refused("\r\n".join(lines[:20]), "truncated")
        self.refused("\r\n".join(lines[:5] + lines[6:]), "truncated")
        self.refused(good + good, "more than one dump")
        self.refused(good.replace("begin 1", "begin 2"), "begin 2")
        self.refused(good.replace("version 1", "surprise 1"), "unknown field")
        self.refused(good.replace("header_size 320", "version 1"), "twice")
        self.refused(good.replace("KernelImage", "kind-13"), "bad map line")
        self.refused(good.replace("rsdp_len 20", "rsdp_len 36"), "rsdp_len")
        self.refused(good.replace("stack_size 65536", "stack_size many"), "bad number")

    def test_overlapping_map(self):
        b, bm = bios()
        self.refused(text((b, replace(bm, 1 * M, (1 * M, 17 * M, "Usable")))), "overlapping")


class CommandLine(unittest.TestCase):
    def run_main(self, u: str, b: str) -> tuple[int, Path]:
        d = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (d / "u.log").write_text(u, newline="")
        (d / "b.log").write_text(b, newline="")
        with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            return bd.main(["--out", str(d / "out"), str(d / "u.log"), str(d / "b.log")]), d / "out"

    def test_exit_codes_and_files(self):
        code, out = self.run_main(text(uefi()), text(bios()))
        self.assertEqual(code, 0)
        self.assertEqual(sorted(p.name for p in out.iterdir()), ["bios.txt", "report.txt", "uefi.txt"])
        bd.parse((out / "uefi.txt").read_text())
        b, bm = bios()
        code, out = self.run_main(text(uefi()), text((b | {"kernel_size": 0}, bm)))
        self.assertEqual(code, 1)
        self.assertIn("DEFECT: kernel_size", (out / "report.txt").read_text())
        self.assertEqual(self.run_main(text(uefi()), "")[0], 2)

    def test_bad_firmware_log_is_an_error(self):
        for log in ("", e820_log() * 2, e820_log().replace("= 1 RAM", "RAM", 1),
                    "\n".join(e820_log().split("\n")[:3])):
            with self.subTest(log[:40]), self.assertRaises(bd.BadDump):
                bd.parse_e820(log)


# What SeaBIOS logs for the machine bios() describes: conventional memory ends
# at 0x9fc00, inside a page.
E820 = [(0, 0x9FC00, 1), (0x9FC00, 640 * K, 2), (960 * K, 1 * M, 2),
        (1 * M, 64 * M - 128 * K, 1), (64 * M - 128 * K, 64 * M, 2), (0xB000_0000, 0xC000_0000, 2)]


def e820_log() -> str:
    rows = [f"  {i}: {s:016x} - {e:016x} = {t} {'RAM' if t == 1 else 'RESERVED'}"
            for i, (s, e, t) in enumerate(E820)]
    return "\n".join(["SeaBIOS", f"e820 map has {len(rows)} items:", *rows, "enter handle_19:", ""])


class FirmwareMap(unittest.TestCase):
    """The BIOS map against the firmware's own, with no tolerance."""

    def defects(self, map_: list) -> list[str]:
        r = bd.Report()
        bd.check_e820(bd.parse(text((bios()[0], map_))), bd.parse_e820(e820_log()), r)
        return r.defects

    def test_the_real_map_agrees(self):
        self.assertEqual(self.defects(bios()[1]), [])

    def test_reserved_memory_given_to_the_kernel(self):
        at = 64 * M - 128 * K
        found = self.defects(replace(bios()[1], at, (at, 64 * M, "Usable")))
        self.assertEqual(len(found), 1)
        self.assertIn("0x3fe0000-0x4000000, which is not RAM", found[0])

    def test_one_page_of_ram_lost(self):
        end = 16 * M
        for kind in ("Reserved", None):
            page = [(end - 4 * K, end, kind)] if kind else []
            found = self.defects(replace(bios()[1], 1 * M, (1 * M, end - 4 * K, "Usable"), *page))
            with self.subTest(kind):
                self.assertEqual(len(found), 1)
                self.assertIn("keeps 0xfff000-0x1000000 from the kernel", found[0])

    def test_the_partial_page_is_not_ram(self):
        found = self.defects(replace(bios()[1], 636 * K, (636 * K, 640 * K, "Usable")))
        self.assertEqual(len(found), 1)


class E820Kinds(unittest.TestCase):
    """Firmware memory must have exactly the kind ADR 0003 gives its type."""

    # RAM, then ACPI tables, ACPI NVS, a faulty page, an unknown type, RAM.
    LOG = [(0, 16 * M, 1), (16 * M, 17 * M, 3), (17 * M, 18 * M, 4), (18 * M, 18 * M + 4 * K, 5),
           (18 * M + 4 * K, 19 * M, 12), (19 * M, 32 * M, 1), (0xFFFC_0000, 1 << 32, 2)]
    MAP = [(0, 16 * M, "Usable"), (16 * M, 17 * M, "AcpiReclaimable"), (17 * M, 18 * M, "AcpiNvs"),
           (18 * M, 18 * M + 4 * K, "BadMemory"), (18 * M + 4 * K, 19 * M, "Reserved"),
           (19 * M, 32 * M, "Usable"), (0xFFFC_0000, 1 << 32, "Reserved")]

    def defects(self, map_: list, e820: list | None = None) -> list[str]:
        r = bd.Report()
        bd.check_e820(bd.Dump([], {}, map_), e820 or self.LOG, r)
        return r.defects

    def test_every_type_has_its_kind(self):
        self.assertEqual(self.defects(self.MAP), [])

    def test_every_other_kind_is_a_defect(self):
        """Each firmware range with each wrong kind, and left out."""
        for i, (start, end, want) in enumerate(self.MAP):
            for kind in sorted(bd.KINDS - {want}) + [None]:
                if want == "Usable" and kind in bd.FREE | bd.LOADED:
                    continue
                changed = self.MAP[:i] + ([(start, end, kind)] if kind else []) + self.MAP[i + 1:]
                with self.subTest(want=want, kind=kind):
                    self.assertEqual(len(self.defects(changed)), 1)

    def test_memory_the_firmware_did_not_report(self):
        extra = self.MAP[:6] + [(64 * M, 65 * M, "Reserved")] + self.MAP[6:]
        self.assertEqual(len(self.defects(extra)), 1)

    def test_the_stricter_kind_wins_an_overlap(self):
        e820 = [(0, 8 * M, 1), (4 * M, 5 * M, 2), (4 * M, 6 * M, 3)]
        good = [(0, 4 * M, "Usable"), (4 * M, 5 * M, "Reserved"), (5 * M, 6 * M, "AcpiReclaimable"),
                (6 * M, 8 * M, "Usable")]
        self.assertEqual(self.defects(good, e820), [])
        self.assertEqual(len(self.defects([(0, 8 * M, "Usable")], e820)), 2)

    def test_partial_pages(self):
        """RAM shrinks to whole pages; everything else grows to them."""
        e820 = [(0x200, 0x9FC00, 1), (0x9FC00, 0xA0000, 2), (0x10_0800, 0x10_1800, 1), (0x20_0800, 0x20_0900, 4)]
        good = [(0x1000, 0x9F000, "Usable"), (0x9F000, 0xA0000, "Reserved"), (0x20_0000, 0x20_1000, "AcpiNvs")]
        self.assertEqual(self.defects(good, e820), [])
        self.assertEqual(len(self.defects([(0, 0x9F000, "Usable"), *good[1:]], e820)), 1)


def raw_uefi_log(change: dict | None = None) -> str:
    """The descriptors behind uefi()'s map, 48 bytes each as OVMF makes them."""
    types = {"Usable": 7, "LoaderReclaimable": 4, "FirmwareRuntime": 6, "AcpiReclaimable": 9,
             "AcpiNvs": 10, "Reserved": 0}
    rows = []
    for s, e, kind in uefi()[1]:
        t = (change or {}).get(s, types.get(kind, 2))
        rows.append(b"".join([t.to_bytes(4, "little"), bytes(4), s.to_bytes(8, "little"), bytes(8),
                              ((e - s) // (4 * K)).to_bytes(8, "little"), bytes(16)]).hex())
    return "\r\n".join(["uefi-map: begin", *(f"uefi-map: {r}" for r in rows), f"uefi-map: end {len(rows)}", ""])


class RawUefiMap(unittest.TestCase):
    """The UEFI map against the descriptors the loader was given."""

    def defects(self, map_: list, change: dict | None = None) -> list[str]:
        r = bd.Report()
        bd.check_uefi_map(bd.parse(text((uefi()[0], map_))), bd.parse_uefi_map(raw_uefi_log(change)), r)
        return r.defects

    def test_the_real_map_agrees(self):
        self.assertEqual(self.defects(uefi()[1]), [])

    def test_firmware_memory_given_to_the_kernel(self):
        found = self.defects(replace(uefi()[1], 58 * M, (58 * M, 60 * M, "Usable")))
        self.assertEqual(len(found), 1)
        self.assertIn("as Usable; the firmware's type 6 means FirmwareRuntime", found[0])

    def test_one_page_of_ram_lost(self):
        end = 16 * M
        for kind in ("Reserved", None):
            page = [(end - 4 * K, end, kind)] if kind else []
            with self.subTest(kind):
                self.assertEqual(len(self.defects(
                    replace(uefi()[1], 1 * M, (1 * M, end - 4 * K, "Usable"), *page))), 1)

    def test_memory_the_firmware_did_not_report(self):
        found = self.defects(uefi()[1] + [(0xF000_0000, 0xF000_1000, "Reserved")])
        self.assertEqual(len(found), 1)

    def test_loader_allocation_must_be_loader_data(self):
        self.assertEqual(len(self.defects(uefi()[1], {32 * M: 7})), 1)

    def test_unknown_type_is_reserved(self):
        self.assertEqual(self.defects(uefi()[1], {0xE000_0000: 14}), [])
        self.assertEqual(len(self.defects(uefi()[1], {1 * M: 14})), 1)

    def test_bad_raw_map_is_an_error(self):
        good = raw_uefi_log()
        for log in ("", good + good, good.replace("uefi-map: end", "x"), good.replace("0" * 32, "0", 1)):
            with self.subTest(log[-40:]), self.assertRaises(bd.BadDump):
                bd.parse_uefi_map(log)


if __name__ == "__main__":
    unittest.main()
