#!/usr/bin/env python3
"""Tests for the machine-level acceptance checks: freestanding.py and milestones.py.

    python3 -I tools/ci/test_acceptance.py

Positive and negative cases built in memory: a host executable must fail the
freestanding check, and logs that stop early, run out of order, loop through
a reset, report an exception or carry the wrong kernel must fail the
milestone check. Standard library only; needs no build.
"""

from __future__ import annotations

import os
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import freestanding  # noqa: E402
import milestones  # noqa: E402

SHA = "8a9845387820034b6f69cd1690c1d335652b1dd3a0548950a2c38d7e9dbbda64"
OTHER = "0" * 64

KERNEL = f"""\
kernel-sha256 {SHA}
loader: kernel 0x12d6000+0x6f000 entry 0xffffffff80000000, 21 map entries; entering kernel

FZKML kernel 0.0.0 (source b4a980060ab8)
cpu: nx on wp on smep off smap off umip off
frames: span 0x0-0x10000000, bitmap 28 KiB at 0xffd8000, 2 regions
vm: kernel tables at 0xffd7000: 140 table pages
vm: running on guarded stack 0xffffe40000070000-0xffffe40000080000; ist stacks guarded
apic: xapic id 0 version 0x14; 1 io-apic(s), 24 pins masked; 8259s masked
ktest: run vm.wx-walk
fzkml-test: ktest.vm.wx-walk pass
ktest: 16 passed, 0 failed
"""

OVMF = (
    "\x1b[2J\x1b[01;01H\x1b[=3hBdsDxe: loading Boot0001 \"UEFI QEMU HARDDISK\"\n"
    "BdsDxe: starting Boot0001 \"UEFI QEMU HARDDISK\" from PciRoot(0x0)\n\n"
    "fzkml-boot-uefi 0.0.0\n" + KERNEL
)
SEABIOS = ("\r\nfzkml-boot-bios stage 2\r\nstage 2: entering long mode\r\n"
           "fzkml-boot-bios 0.0.0\r\n" + KERNEL.replace("\n", "\r\n"))


def problems(log: str, fw: str = "ovmf", sha: str = SHA, min_tests: int = 1) -> list[str]:
    return milestones.check(log, fw, sha, min_tests)


class Milestones(unittest.TestCase):
    def test_good_boots_pass(self):
        self.assertEqual(problems(OVMF, "ovmf"), [])
        self.assertEqual(problems(SEABIOS, "seabios", min_tests=16), [])

    def test_wrong_firmware_path_fails(self):
        self.assertIn("milestone missing: firmware handoff", problems(OVMF, "seabios"))

    def test_each_missing_milestone_fails(self):
        for label, pattern in milestones.AFTER_DIGEST:
            log = "\n".join(l for l in OVMF.split("\n") if not pattern.search(l))
            with self.subTest(label=label):
                self.assertIn(f"milestone missing: {label}", problems(log))

    def test_timeout_part_way_fails(self):
        # A boot cut off after the page tables: the harness timed out or the
        # guest hung. The checker names where it stopped.
        cut = OVMF.split("vm: running on guarded stack")[0]
        self.assertEqual(problems(cut), ["milestone missing: guarded stack"])

    def test_out_of_order_fails(self):
        lines = OVMF.split("\n")
        i = next(n for n, l in enumerate(lines) if l.startswith("apic: "))
        j = next(n for n, l in enumerate(lines) if l.startswith("frames: span"))
        lines.insert(j, lines.pop(i))
        self.assertIn("milestone out of order: interrupt controller", problems("\n".join(lines)))

    def test_reset_loop_fails(self):
        # The firmware hands over, the loader prints its banner, the machine
        # resets and does it again: each banner twice.
        head = OVMF.split("kernel-sha256")[0]
        found = problems(head + OVMF)
        self.assertTrue(any("firmware handoff printed 2 times" in p for p in found), found)
        self.assertTrue(any("loader banner printed 2 times" in p for p in found), found)

    def test_kernel_reentry_fails(self):
        again = OVMF + "\nFZKML kernel 0.0.0 (source b4a980060ab8)\n"
        self.assertTrue(any("kernel banner printed 2 times" in p for p in problems(again)))

    def test_exception_panic_and_kernel_error_fail(self):
        for line, label in (
            ("fzkml-exception: vector 14 (page fault) error 0x2", "exception report"),
            ("fzkml-panic: oops at kernel/src/main.rs:1:1", "panic"),
            ("FZKML-KERNEL-ERROR frames: overlap", "kernel error"),
        ):
            log = OVMF.replace("ktest: 16 passed", line + "\nktest: 16 passed")
            with self.subTest(label=label):
                self.assertTrue(any(f": {label}: " in p for p in problems(log)))

    def test_triple_fault_fails(self):
        # Under -no-reboot QEMU exits on a triple fault: the log simply ends.
        log = OVMF.split("apic: ")[0]
        self.assertEqual(problems(log), ["milestone missing: interrupt controller"])

    def test_wrong_kernel_digest_fails(self):
        found = problems(OVMF, sha=OTHER)
        self.assertTrue(any("is not the built kernel" in p for p in found), found)

    def test_failed_or_too_few_tests_fail(self):
        self.assertTrue(any("1 test(s) failed" in p
                            for p in problems(OVMF.replace("0 failed", "1 failed"))))
        self.assertTrue(any("expected at least 17" in p for p in problems(OVMF, min_tests=17)))

    def test_cli(self):
        with tempfile.NamedTemporaryFile("w", suffix=".log", delete=False) as f:
            f.write(OVMF)
        try:
            self.assertEqual(milestones.main(["m", "--firmware", "ovmf", "--kernel-sha256", SHA, f.name]), 0)
            self.assertEqual(milestones.main(["m", "--firmware", "ovmf", "--kernel-sha256", OTHER, f.name]), 1)
            self.assertEqual(milestones.main(["m", "--firmware", "ovmf", "--kernel-sha256", "xyz", f.name]), 2)
        finally:
            os.unlink(f.name)


def elf(*, osabi=0, e_type=2, machine=62, phdrs=(), sections=(), undefined=()) -> bytes:
    """Build a minimal ELF64 file with the given program headers and sections."""
    names = b"\0.shstrtab\0.symtab\0.strtab\0" + b"".join(s.encode() + b"\0" for s in sections)
    strtab = b"\0" + b"".join(s.encode() + b"\0" for s in undefined)
    syms = b"\0" * 24
    off = 1
    for s in undefined:
        syms += struct.pack("<IBBHQQ", off, 0x10, 0, 0, 0, 0)
        off += len(s) + 1
    ph_off = 64
    body = ph_off + 56 * len(phdrs)
    blobs = [names, syms, strtab]
    offsets = []
    for b in blobs:
        offsets.append(body)
        body += len(b)
    sh_off = body
    shdrs = [b"\0" * 64]
    shdrs.append(struct.pack("<IIQQQQIIQQ", 1, 3, 0, 0, offsets[0], len(names), 0, 0, 1, 0))
    shdrs.append(struct.pack("<IIQQQQIIQQ", 11, 2, 0, 0, offsets[1], len(syms), 3, 1, 8, 24))
    shdrs.append(struct.pack("<IIQQQQIIQQ", 19, 3, 0, 0, offsets[2], len(strtab), 0, 0, 1, 0))
    pos = 27
    for s in sections:
        shdrs.append(struct.pack("<IIQQQQIIQQ", pos, 1, 0, 0, 0, 0, 0, 0, 1, 0))
        pos += len(s) + 1
    ident = b"\x7fELF" + bytes([2, 1, 1, osabi]) + b"\0" * 8
    hdr = ident + struct.pack("<HHIQQQIHHHHHH", e_type, machine, 1, 0, ph_off, sh_off,
                              0, 64, 56, len(phdrs), 64, len(shdrs), 1)
    ph = b"".join(struct.pack("<IIQQQQQQ", t, 0, 0, 0, 0, 0, 0, 0) for t in phdrs)
    return hdr + ph + b"".join(blobs) + b"".join(shdrs)


def pe(*, imports=False, subsystem=10, machine=0x8664) -> bytes:
    pe_off = 0x40
    data = bytearray(0x200)
    data[0:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, pe_off)
    data[pe_off:pe_off + 4] = b"PE\0\0"
    struct.pack_into("<H", data, pe_off + 4, machine)
    opt = pe_off + 24
    struct.pack_into("<H", data, opt, 0x20B)
    struct.pack_into("<H", data, opt + 68, subsystem)
    struct.pack_into("<I", data, opt + 108, 16)
    if imports:
        struct.pack_into("<II", data, opt + 112 + 8, 0x1000, 40)
    return bytes(data)


class Freestanding(unittest.TestCase):
    def test_freestanding_elf_passes(self):
        self.assertEqual(freestanding.check_elf(elf(phdrs=(1,))), [])

    def test_host_elf_fails_on_every_count(self):
        host = elf(osabi=3, e_type=3, phdrs=(3, 2, 1),
                   sections=(".interp", ".dynamic", ".dynsym", ".gnu.hash", ".note.ABI-tag"),
                   undefined=("__libc_start_main", "puts"))
        found = freestanding.check_elf(host)
        for want in ("OS ABI is 3", "ET_DYN", "PT_INTERP", "PT_DYNAMIC",
                     "section .interp", "section .dynamic", "section .note.ABI-tag",
                     "undefined symbol __libc_start_main", "undefined symbol puts"):
            with self.subTest(want=want):
                self.assertTrue(any(want in p for p in found), found)

    def test_wrong_machine_fails(self):
        self.assertTrue(any("not x86-64" in p for p in freestanding.check_elf(elf(machine=183))))

    def test_efi_application_passes(self):
        self.assertEqual(freestanding.check_pe(pe()), [])

    def test_pe_with_imports_fails(self):
        self.assertIn("has a non-empty import table", freestanding.check_pe(pe(imports=True)))

    def test_pe_not_efi_fails(self):
        self.assertTrue(any("not an EFI application" in p for p in freestanding.check_pe(pe(subsystem=3))))

    def test_flat_or_garbage_fails(self):
        with tempfile.NamedTemporaryFile(delete=False) as f:
            f.write(b"\xeb\x3c\x90" + b"\0" * 509)
        try:
            self.assertEqual(freestanding.check(f.name), ["neither ELF nor PE"])
            self.assertEqual(freestanding.main(["f", f.name]), 1)
        finally:
            os.unlink(f.name)

    def test_this_python_is_not_freestanding(self):
        # A real host binary, where the platform has one in ELF form.
        exe = os.path.realpath(sys.executable)
        with open(exe, "rb") as f:
            if f.read(4) != b"\x7fELF":
                self.skipTest("host executable is not ELF")
        self.assertNotEqual(freestanding.check(exe), [])


if __name__ == "__main__":
    unittest.main(verbosity=1)
