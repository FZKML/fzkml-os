#!/usr/bin/env python3
"""Tests for damage_image.py on a small image laid out like mkimage's."""

import hashlib
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import damage_image as di  # noqa: E402

SECTOR = 512
MAP_LBA = 4
FILES = {
    "KERNEL.ELF": (32, b"\x7fELF" + bytes(range(256)) * 20),
    "INITRD.IMG": (48, b"initramfs"),
    "CMDLINE.TXT": (56, b"fzkml.test=banner\n"),
}


def good() -> tuple[bytes, dict]:
    data = bytearray(96 * SECTOR)
    struct.pack_into("<Q", data, 8, MAP_LBA + 1)  # stage 2's LBA, in stage 1
    struct.pack_into("<I", data, MAP_LBA * SECTOR + 12, 2)  # stage 2's sectors
    data[MAP_LBA * SECTOR : MAP_LBA * SECTOR + 8] = b"FZKBMAP1"
    entries = []
    for i, (name, (lba, body)) in enumerate(FILES.items()):
        data[lba * SECTOR : lba * SECTOR + len(body)] = body
        struct.pack_into("<QQ32s", data, MAP_LBA * SECTOR + 16 + 48 * i,
                         lba, len(body), hashlib.sha256(body).digest())
        stem, ext = name.split(".")
        at = 8 * SECTOR + 32 * i  # a FAT32 root directory
        data[at : at + 11] = f"{stem:<8}{ext:<3}".encode()
        struct.pack_into("<I", data, at + 28, len(body))
        entries.append({"path": f"\\FZKML\\{name}", "first_lba": lba})
    return bytes(data), {"boot_map": {"lba": MAP_LBA}, "files": entries}


def damaged(name: str) -> di.Image:
    image = di.Image(*good())
    di.DAMAGE[name](image)
    return image


def digest_holds(image: di.Image, name: str) -> bool:
    return image.record(name)[2] == hashlib.sha256(image.content(name)).digest()


class Damage(unittest.TestCase):
    def test_every_damage_changes_the_image(self):
        for name in di.DAMAGE:
            with self.subTest(name):
                self.assertNotEqual(bytes(damaged(name).data), good()[0])

    def test_stale_files_no_longer_match_the_map(self):
        self.assertFalse(digest_holds(damaged("stale-kernel"), di.KERNEL))
        image = damaged("stale-initrd")
        self.assertFalse(digest_holds(image, di.INITRD))
        self.assertTrue(digest_holds(image, di.KERNEL))

    def test_no_kernel_clears_only_its_record(self):
        image = damaged("no-kernel")
        self.assertEqual(image.record(di.KERNEL), (0, 0, bytes(32)))
        self.assertTrue(digest_holds(image, di.INITRD))

    def test_kernel_past_end_starts_after_the_disk(self):
        image = damaged("kernel-past-end")
        self.assertGreater(image.record(di.KERNEL)[0] * SECTOR, len(image.data))

    def test_kernel_lengths_at_the_edges(self):
        real = len(FILES["KERNEL.ELF"][1])
        self.assertEqual(damaged("kernel-at-limit").record(di.KERNEL)[1], 0x2000_0000)
        self.assertEqual(damaged("kernel-too-large").record(di.KERNEL)[1], 0x2000_0001)
        self.assertEqual(damaged("kernel-over-4gib").record(di.KERNEL)[1], (1 << 32) + real)
        self.assertEqual(damaged("kernel-last-lba").record(di.KERNEL)[0], (1 << 64) - 1)

    def test_stage2_lengths_at_the_edges(self):
        for name, sectors in (("stage2-empty", 0), ("stage2-too-large", 769)):
            with self.subTest(name):
                data = damaged(name).data
                self.assertEqual(struct.unpack_from("<I", data, MAP_LBA * SECTOR + 12)[0], sectors)

    def test_stage2_past_end_starts_after_the_disk(self):
        data = damaged("stage2-past-end").data
        self.assertGreater(struct.unpack_from("<Q", data, 8)[0] * SECTOR, len(data))

    def test_command_lines_pass_the_digest_check(self):
        # Otherwise the BIOS loader would stop at stale-boot-map instead.
        for name in ("cmdline-not-utf8", "cmdline-too-long"):
            with self.subTest(name):
                self.assertTrue(digest_holds(damaged(name), di.CMDLINE))
        with self.assertRaises(UnicodeDecodeError):
            damaged("cmdline-not-utf8").content(di.CMDLINE).decode()

    def test_long_command_line_is_long_on_both_paths(self):
        image = damaged("cmdline-too-long")
        self.assertEqual(image.record(di.CMDLINE)[1], 4097)
        size = struct.unpack_from("<I", image.data, 8 * SECTOR + 64 + 28)[0]
        self.assertEqual(size, 4097)


class Checks(unittest.TestCase):
    def test_a_moved_boot_map_is_an_error(self):
        data, manifest = good()
        manifest["boot_map"]["lba"] += 1
        with self.assertRaisesRegex(ValueError, "no boot map"):
            di.Image(data, manifest)

    def test_a_moved_file_is_an_error(self):
        data, manifest = good()
        manifest["files"][0]["first_lba"] += 1
        with self.assertRaisesRegex(ValueError, "disagree"):
            di.Image(data, manifest)

    def test_a_moved_stage2_lba_is_an_error(self):
        data, manifest = good()
        with self.assertRaisesRegex(ValueError, "stage 2's LBA"):
            di.stage2_past_end(di.Image(data[:8] + bytes(8) + data[16:], manifest))

    def test_a_missing_directory_entry_is_an_error(self):
        data, manifest = good()
        data = data.replace(b"CMDLINE TXT", b"CMDLINE OLD")
        with self.assertRaisesRegex(ValueError, "0 directory entries"):
            di.cmdline_too_long(di.Image(data, manifest))

    def test_sparse_write_keeps_the_bytes(self):
        data = bytes(3 << 20) + b"x" + bytes(1 << 20)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "image"
            di.write_sparse(path, data)
            self.assertEqual(path.read_bytes(), data)


if __name__ == "__main__":
    unittest.main()
