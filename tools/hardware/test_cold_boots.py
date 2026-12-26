"""Tests for cold_boots.py. The logs are synthetic and the port is a pty:
this is host evidence, not a physical result.

Run: python3 -I -m unittest discover -s tools/hardware -p 'test_*.py'
"""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import pathlib
import pty
import sys
import tempfile
import threading
import time
import types
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import cold_boots  # noqa: E402

KERNEL = hashlib.sha256(b"kernel").hexdigest()


def boot(n: int = 0, firmware: str = "uefi", kernel: str = KERNEL) -> str:
    loader, source = ("fzkml-boot-uefi", "uefi") if firmware == "uefi" else ("fzkml-boot-bios", "bios")
    return (f"\x1b[2J\x1b[01;01HBdsDxe: starting Boot0001\r\n\r\n{loader} 0.0.0\r\nkernel-sha256 {kernel}\r\n"
            "loader: kernel 0xde18000+0x2f000 entry 0xffffffff80000000, 36 map entries; entering kernel\r\n\r\n"
            f"FZKML kernel 0.0.0 (source 1d3333d6b6fc)\r\nbootinfo: v1 from {source}, 1248 bytes\r\n"
            f"clock: hpet 100000000 Hz, tsc {2107219131 + n} Hz\r\n{cold_boots.END}\r\n")


class Judge(unittest.TestCase):
    def problems(self, text: str, firmware="uefi") -> str:
        return "; ".join(cold_boots.judge(text.encode(), firmware, KERNEL))

    def test_good_boots(self):
        for firmware in cold_boots.PATHS:
            self.assertEqual(self.problems(boot(firmware=firmware), firmware), "")

    def test_the_other_boot_path_does_not_count(self):
        self.assertIn("no loader banner", self.problems(boot(firmware="legacy-bios")))
        self.assertIn("no BootInfo", self.problems(boot(), "legacy-bios"))

    def test_another_kernel(self):
        self.assertIn("kernel digest", self.problems(boot(kernel="0" * 64)))

    def test_each_missing_milestone(self):
        lines = boot().split("\r\n")
        for start, name in (("fzkml-boot", "loader banner"), ("kernel-sha256", "kernel digest"),
                            ("loader: kernel", "jump"), ("FZKML kernel", "kernel banner"),
                            ("bootinfo:", "BootInfo"), ("kernel: nothing", "end of boot")):
            with self.subTest(name):
                self.assertIn(f"no {name}", self.problems("\r\n".join(x for x in lines if not x.startswith(start))))

    def test_reset_loop_order_and_errors(self):
        self.assertIn("printed 2 times", self.problems(boot() + boot(1)))
        first, rest = boot().split("kernel-sha256", 1)
        self.assertIn("out of order", self.problems("kernel-sha256" + rest + first))
        for bad in ("FZKML-KERNEL-ERROR vm: x", "BOOTINFO-REJECT 2 BadMagic", "fzkml-panic: x"):
            self.assertIn("the log reports", self.problems(boot() + bad + "\r\n"))
        self.assertNotEqual(self.problems(""), "")


class Series(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name)
        self.logs = self.dir / "logs"
        self.logs.mkdir()
        names = {"fzkml-kernel": b"kernel", "fzkml-boot-uefi.efi": b"l", "initrd.img": b"i", "disk.img": b"d"}
        for name, data in names.items():
            (self.dir / name).write_bytes(data)
        self.digests = self.dir / "digests.txt"
        self.digests.write_text("".join(f"{hashlib.sha256(d).hexdigest()}  {n}\n" for n, d in names.items()))

    def add(self, n: int, text: str | None = None, **meta):
        data = (boot(n) if text is None else text).encode()
        (self.logs / f"boot-{n:02}.log").write_bytes(data)
        (self.logs / f"boot-{n:02}.json").write_text(json.dumps(
            {"started_utc": "2026-01-01T00:00:00Z", "duration_ms": 1000 + n, "timed_out": False,
             "log_sha256": hashlib.sha256(data).hexdigest(), "host_os": "Linux"} | meta))

    def check(self, *extra: str) -> tuple[int, str]:
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = cold_boots.main(["check", str(self.logs), "--firmware", "uefi",
                                    "--digests", str(self.digests), *extra])
        return code, out.getvalue()

    def test_ten_of_ten(self):
        for n in range(1, 11):
            self.add(n)
        code, out = self.check()
        self.assertEqual(code, 0, out)
        self.assertIn("10 of 10 boots passed", out)

    def test_nine_of_ten_fails_and_counts(self):
        for n in range(1, 11):
            self.add(n, boot(n).split("FZKML kernel")[0] if n == 4 else None, timed_out=n == 4)
        code, out = self.check()
        self.assertEqual(code, 1)
        self.assertIn("9 of 10 boots passed", out)
        self.assertIn("boot-04.log: FAIL", out)

    def test_a_series_cannot_drop_or_add_a_boot(self):
        for n in (*range(1, 4), *range(5, 11)):
            self.add(n)
        self.assertEqual(self.check()[0], 1)
        self.add(4)
        self.assertEqual(self.check()[0], 0)
        self.add(11)
        self.assertEqual(self.check()[0], 1)

    def test_arrival_is_that_of_the_whole_line(self):
        result = {"data": b"one\r\ntwo\r\n", "meta": {"arrivals": [[10, 4], [20, 7], [30, 10]]}}
        self.assertEqual([cold_boots.arrival(result, x) for x in ("one", "two", "on")], [20, 30, None])
        self.assertIsNone(cold_boots.arrival({"data": result["data"], "meta": {}}, "one"))

    def test_no_boots(self):
        self.assertEqual(self.check()[0], 1)

    def test_copied_edited_and_unexplained_logs(self):
        for n in range(1, 11):
            self.add(n)
        self.add(7, boot(6))
        self.assertIn("same bytes as boot-06.log", self.check()[1])
        self.add(7)
        (self.logs / "boot-07.log").write_text(boot(70))
        self.assertIn("changed after it was captured", self.check()[1])
        self.add(7)
        (self.logs / "boot-08.json").unlink()
        code, out = self.check()
        self.assertEqual(code, 1)
        self.assertIn("no usable boot-08.json", out)

    def test_records_name_every_boot_and_keep_failures(self):
        self.add(1)
        self.add(2, "", timed_out=True)
        out = self.dir / "records"
        fields = ["--boots", "2", "--record", str(out), "--machine-id", "ref-x86_64-01", "--vendor", "V",
                  "--model", "M", "--firmware-revision", "1.0", "--operator", "O", "--image", str(self.dir / "disk.img")]
        with self.assertRaises(SystemExit):
            self.check(*fields)
        code, _ = self.check(*fields, "--revision", "a" * 40)
        self.assertEqual(code, 1)
        records = [json.loads((out / f"boot-0{n}/record.json").read_text()) for n in (1, 2)]
        self.assertEqual([r["outcome"] for r in records], ["pass", "timeout"])
        self.assertEqual([r["tests"][0]["outcome"] for r in records], ["pass", "fail"])
        self.assertTrue(all(r["record_kind"] == "physical" and "command" not in r for r in records))
        (self.dir / "disk.img").write_bytes(b"other")
        with self.assertRaises(SystemExit):
            self.check(*fields[:3], str(self.dir / "again"), *fields[4:], "--revision", "a" * 40)


class Capture(unittest.TestCase):
    def test_capture_reads_a_port_and_keeps_what_is_there(self):
        board, port = pty.openpty()
        self.addCleanup(os.close, board)
        self.addCleanup(os.close, port)
        with tempfile.TemporaryDirectory() as tmp:
            out = pathlib.Path(tmp)
            (out / "boot-01.log").write_bytes(b"a failed boot")
            args = types.SimpleNamespace(port=os.ttyname(port), out=tmp, boots=2, seconds=20, off_seconds=0.2)

            asked = []

            def power_on(prompt):
                asked.append((prompt, time.monotonic()))
                if "restore" not in prompt:
                    return
                threading.Timer(0.3, os.write, (board, boot(2).encode())).start()

            real = cold_boots.capture_one
            cold_boots.capture_one = lambda fd, seconds: real(fd, seconds, settle=0.3)
            try:
                with contextlib.redirect_stdout(io.StringIO()):
                    cold_boots.capture(args, ask=power_on)
            finally:
                cold_boots.capture_one = real
            self.assertEqual((out / "boot-01.log").read_bytes(), b"a failed boot")
            data = (out / "boot-02.log").read_bytes()
            self.assertEqual(cold_boots.judge(data, "uefi", KERNEL), [])
            meta = json.loads((out / "boot-02.json").read_text())
            # Power may not return before the off time is over.
            self.assertEqual([("restore" in p) for p, _ in asked], [False, True])
            self.assertGreaterEqual(asked[1][1] - asked[0][1], 0.2)
            self.assertGreaterEqual(meta["off_ms"], 200)
            self.assertEqual(meta["arrivals"][-1][1], len(data))
            result = {"data": data, "meta": meta}
            self.assertGreaterEqual(cold_boots.arrival(result, cold_boots.END), 250)
            self.assertIsNone(cold_boots.arrival(result, "not there"))
            self.assertFalse(meta["timed_out"])
            self.assertEqual(meta["log_sha256"], hashlib.sha256(data).hexdigest())

    def test_a_silent_board_times_out(self):
        board, port = pty.openpty()
        self.addCleanup(os.close, board)
        self.addCleanup(os.close, port)
        fd = cold_boots.open_port(os.ttyname(port))
        self.addCleanup(os.close, fd)
        self.assertEqual(cold_boots.capture_one(fd, 0.3), (b"", True, []))


if __name__ == "__main__":
    unittest.main()
