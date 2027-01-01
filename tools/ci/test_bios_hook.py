#!/usr/bin/env python3
"""Tests for bios_hook.py, without an emulator."""

import io
import struct
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bios_hook as bh  # noqa: E402

SECTOR = 512


def image() -> bytes:
    boot = bytearray(b"\xeb\x0eFZKST1" + bytes(range(256)) * 2)[:SECTOR]
    boot[510:] = b"\x55\xaa"
    return bytes(boot) + bytes(100 * SECTOR)


def manifest(kernel: int) -> dict:
    sizes = {"BOOTX64.EFI": 9 << 20, "KERNEL.ELF": kernel, "INITRD.IMG": 21, "CMDLINE.TXT": 27}
    return {"files": [{"path": f"\\FZKML\\{n}", "bytes": b} for n, b in sizes.items()]}


def entries(data: bytes) -> list[tuple[int, int, int, int]]:
    count = struct.unpack_from("<H", data, 3)[0]
    return [bh.ENTRY.unpack_from(data, bh.TABLE_LBA * SECTOR + 24 * i) for i in range(count)]


class Code(unittest.TestCase):
    def test_it_fits_before_the_partition_table(self):
        self.assertLessEqual(len(bh.CODE), bh.BOOT_CODE)

    def test_the_patched_fields_are_empty(self):
        self.assertEqual(bh.CODE[:2], b"\xeb\x1d")
        self.assertEqual(bh.CODE[2:7], bytes(5))

    def test_it_reads_the_sectors_the_tool_writes(self):
        self.assertEqual(struct.unpack_from("<Q", bh.CODE, 0x17)[0], bh.STAGE1_LBA)
        self.assertEqual(bh.CODE[0x4D], bh.TABLE_SECTORS)
        self.assertEqual(bh.TABLE_LBA, bh.STAGE1_LBA + 1)


class Write(unittest.TestCase):
    def test_every_case(self):
        good = image()
        for name, case in bh.cases(manifest(5 << 20)).items():
            with self.subTest(name):
                data = bh.hooked(good, case)
                self.assertEqual(len(data), len(good))
                self.assertEqual(data[440:SECTOR], good[440:SECTOR])
                at = bh.STAGE1_LBA * SECTOR
                self.assertEqual(data[at : at + SECTOR], good[:SECTOR])
                sent = [(b, b + n, t) for b, n, t, a in entries(data) if a & 1]
                self.assertEqual(sent, case.e820)
                flags, _, wrap = struct.unpack_from("<BHH", data, 2)
                self.assertEqual(flags, case.flags)
                self.assertEqual(wrap != 0, case.endless)

    def test_skipped_entries_are_marked(self):
        rows = entries(bh.hooked(image(), bh.CASES["e820-kinds"]))
        self.assertEqual([r[3] for r in rows], [1] * (len(rows) - 1) + [0])
        self.assertEqual({r[3] for r in entries(bh.hooked(image(), bh.CASES["e820-empty"]))}, {0})

    def test_the_limit_cases_are_at_the_limit(self):
        for count in (128, 129):
            rows = bh.CASES[f"e820-ram-is-entry-{count}"].e820
            self.assertEqual(len(rows), count)
            self.assertEqual(rows[-1], (1 << 20, bh.TOP, bh.RAM))
        *kept, last = bh.CASES["e820-reserved-is-entry-129"].e820
        self.assertEqual(kept, bh.CASES["e820-ram-is-entry-128"].e820)
        self.assertEqual(last, (0x1010000, 0x1011000, bh.RESERVED))

    def test_the_hole_after_the_files_follows_their_size(self):
        for kernel in (1, 4096, (6 << 20) - 1, 9 << 20):
            with self.subTest(kernel):
                *_, hole = bh.cases(manifest(kernel))["e820-hole-after-files"].e820[:5]
                files_end = (16 << 20) + -(-kernel // 4096) * 4096 + 2 * 4096
                self.assertEqual(hole, (files_end + 0x10000, files_end + 0x11000, bh.RESERVED))

    def test_bad_input_is_refused(self):
        case, good = bh.CASES["e820-kinds"], image()
        used = bytearray(good)
        used[bh.TABLE_LBA * SECTOR] = 1
        for bad in (bytes(len(good)), bytes(used)):
            with self.subTest(bad[:4]), self.assertRaises(ValueError):
                bh.hooked(bad, case)
        with self.assertRaises(ValueError):
            bh.hooked(good, bh.Case([(0, 1, 1)] * 257))


class Check(unittest.TestCase):
    def run_main(self, *argv: str) -> int:
        with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            return bh.main(list(argv))

    def test_a_log_without_a_dump_is_an_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "serial.log"
            log.write_text("FZKML-LOADER-ERROR\n")
            self.assertEqual(self.run_main("check", "e820-kinds", str(log)), 2)

    def test_usage(self):
        for argv in ([], ["check", "no-such-case", "x"], ["write"]):
            with self.subTest(argv):
                self.assertEqual(self.run_main(*argv), 2)

    def test_the_kinds_case_has_every_type_and_an_overlap(self):
        e820 = bh.CASES["e820-kinds"].e820
        self.assertEqual({t for *_, t in e820}, {1, 2, 3, 4, 5, 12})
        want = bh.bd.translate_e820(e820)
        self.assertEqual({k for *_, k in want}, {"Usable", "Reserved", "AcpiReclaimable", "AcpiNvs", "BadMemory"})
        self.assertIn((100 << 20, (101 << 20) + 4096, "AcpiReclaimable"), want)


if __name__ == "__main__":
    unittest.main()
