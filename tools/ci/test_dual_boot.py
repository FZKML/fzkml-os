#!/usr/bin/env python3
"""Tests for dual_boot.py, the one-image, one-kernel check on both firmware paths.

    python3 -I tools/ci/test_dual_boot.py

Synthetic records and serial logs only: a matching OVMF and SeaBIOS pair must
pass, and each controlled defect (a missing or mismatched kernel-sha256
marker, a second disk image, another kernel, a timeout, a wrong debug exit,
no tests, a failed test, a panic, another source revision, a missing
firmware path, a missing file) must fail. Standard library only.
"""

from __future__ import annotations

import copy
import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import dual_boot  # noqa: E402

KERNEL = "2ff6115368fcd6d42f3bf8936604570e65bc12638f0e6f744e16ee41dd4620ad"
OTHER = "0" * 64
IMAGE = "4324c30965abc15f785045117ae1414e12becf42019729edf0eac1b3e4a6bd70"
REV = "6fba6c987277e349da552faadf7cbcae4bdbe47c"


def record(fw: str) -> dict:
    return {
        "name": f"{fw}-ktest-suite",
        "outcome": "pass",
        "source_revision": REV,
        "firmware": {"name": fw},
        "artifacts": [
            {"role": "disk-image", "sha256": IMAGE},
            {"role": "kernel", "sha256": KERNEL},
            {"role": "loader", "sha256": ("1" if fw == "ovmf" else "2") * 64},
        ],
        "exit": {"debug_exit_value": 0x10, "process_exit_code": 33, "timed_out": False},
        "panic": {"detected": False, "message": None},
        "tests": [{"name": f"ktest.t{i}", "outcome": "pass"} for i in range(3)],
    }


def serial(sha: str = KERNEL) -> str:
    return f"kernel-sha256 {sha}\nFZKML kernel 0.0.0\nktest: 3 passed, 0 failed\n"


def pair() -> list[tuple[dict, str]]:
    return [(record("ovmf"), serial()), (record("seabios"), serial())]


def run(runs, **kw) -> dual_boot.Checker:
    args = dict(debug_exit=0x10, min_tests=1, firmware=["ovmf", "seabios"])
    args.update(kw)
    with redirect_stdout(io.StringIO()):
        return dual_boot.check_runs(runs, KERNEL, **args)


def failed(c: dual_boot.Checker) -> list[str]:
    return [line for line in c.lines if line.startswith("FAILED")]


class DualBoot(unittest.TestCase):
    def test_matching_pair_passes(self):
        c = run(pair())
        self.assertTrue(c.ok, c.lines)
        self.assertEqual(failed(c), [])

    def test_os_qemu_form_passes_without_new_options(self):
        c = run(pair(), debug_exit=None, min_tests=None, firmware=None)
        self.assertTrue(c.ok, c.lines)

    def assertRejected(self, runs, needle: str, **kw):
        c = run(runs, **kw)
        self.assertFalse(c.ok, c.lines)
        self.assertTrue(any(needle in line for line in failed(c)), failed(c))

    def test_missing_marker(self):
        runs = pair()
        runs[1] = (runs[1][0], "FZKML kernel 0.0.0\n")
        self.assertRejected(runs, "loader printed kernel-sha256")

    def test_mismatched_marker(self):
        runs = pair()
        runs[0] = (runs[0][0], serial(OTHER))
        self.assertRejected(runs, "loader printed kernel-sha256")

    def test_truncated_marker(self):
        runs = pair()
        runs[0] = (runs[0][0], serial(KERNEL[:-1]))
        self.assertRejected(runs, "loader printed kernel-sha256")

    def test_record_names_another_kernel(self):
        runs = pair()
        runs[1][0]["artifacts"][1]["sha256"] = OTHER
        self.assertRejected(runs, "record names the kernel ELF")

    def test_two_disk_images(self):
        runs = pair()
        runs[1][0]["artifacts"][0]["sha256"] = OTHER
        self.assertRejected(runs, "one disk image")

    def test_no_disk_image(self):
        runs = pair()
        for r, _ in runs:
            r["artifacts"] = [a for a in r["artifacts"] if a["role"] != "disk-image"]
        self.assertRejected(runs, "one disk image")

    def test_timeout(self):
        runs = pair()
        runs[0][0]["exit"] = {"debug_exit_value": None, "process_exit_code": None, "timed_out": True}
        runs[0][0]["outcome"] = "timeout"
        self.assertRejected(runs, "did not time out")

    def test_wrong_debug_exit(self):
        runs = pair()
        runs[1][0]["exit"]["debug_exit_value"] = 0x11
        self.assertRejected(runs, "debug exit 0x10")

    def test_no_debug_exit(self):
        runs = pair()
        runs[1][0]["exit"]["debug_exit_value"] = None
        self.assertRejected(runs, "debug exit 0x10 (got none)")

    def test_zero_tests(self):
        runs = pair()
        runs[0][0]["tests"] = []
        self.assertRejected(runs, "0 tests executed")

    def test_failed_test(self):
        runs = pair()
        runs[1][0]["tests"][2]["outcome"] = "fail"
        self.assertRejected(runs, "no failed test (ktest.t2)")

    def test_panic(self):
        runs = pair()
        runs[0] = (runs[0][0], serial() + "fzkml-panic: boom\n")
        self.assertRejected(runs, "no panic marker")

    def test_other_source_revision(self):
        runs = pair()
        runs[1][0]["source_revision"] = "f" * 40
        self.assertRejected(runs, "one source revision")

    def test_one_firmware_twice(self):
        runs = [(record("ovmf"), serial()), (copy.deepcopy(record("ovmf")), serial())]
        self.assertRejected(runs, "firmware ovmf, ovmf is ovmf, seabios")

    def test_outcome_fail(self):
        runs = pair()
        runs[0][0]["outcome"] = "fail"
        self.assertRejected(runs, "outcome pass")


class CommandLine(unittest.TestCase):
    def write(self, root: Path, runs) -> list[str]:
        dirs = []
        for r, s in runs:
            d = root / r["name"]
            d.mkdir()
            (d / "record.json").write_text(json.dumps(r))
            (d / "serial.log").write_text(s)
            dirs.append(str(d))
        return dirs

    def call(self, argv) -> int:
        with redirect_stdout(io.StringIO()):
            return dual_boot.main(argv)

    def test_exit_codes(self):
        with tempfile.TemporaryDirectory() as t:
            dirs = self.write(Path(t), pair())
            base = ["--kernel-sha256", KERNEL, "--debug-exit", "0x10", "--min-tests", "1",
                    "--firmware", "ovmf,seabios"]
            self.assertEqual(self.call(base + dirs), 0)
            self.assertEqual(self.call(["--kernel-sha256", OTHER] + dirs), 1)
            self.assertEqual(self.call(base + dirs[:1]), 2)
            os.remove(Path(dirs[1]) / "serial.log")
            self.assertEqual(self.call(base + dirs), 2)


if __name__ == "__main__":
    unittest.main(verbosity=2)
