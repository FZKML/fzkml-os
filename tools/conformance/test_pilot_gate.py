#!/usr/bin/env python3
"""Tests of pilot_gate.py (KOS-316). The result lines are made up: no verifier ran."""

import contextlib
import io
import json
import pathlib
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import pilot_gate as g

CODES = g.expected(json.loads(g.MANIFEST.read_text()))
COMMIT = "ab" * 20


def line(name, code, digest=None):
    verdict = "accepted -" if code == "accepted" else f"rejected {code}"
    return f"fzkml-verdict {name} {verdict} {digest or g.sha256(name.encode())}"


LINES = [line(n, c) for n, c in CODES.items()]


def serial(lines, end=g.ENDED):
    """A serial log with other records around the results, as QEMU writes it."""
    said = ["kernel: start", "user: fzkml-usage x heap=1 stack=1 ns=1", *(f"user: {x}" for x in lines), end]
    return "\r\n".join(said) + "\r\n"


def compare(hosted=LINES, ovmf=LINES, seabios=LINES, end=g.ENDED):
    return g.compare(CODES, "\n".join(hosted), {"ovmf": serial(ovmf, end), "seabios": serial(seabios)})


class Manifest(unittest.TestCase):
    def test_the_eight_codes_of_the_issue(self):
        self.assertEqual(
            CODES,
            {
                "oversized": "envelope-oversized",
                "positive-001": "accepted",
                "trailing-bytes-001": "envelope-trailing-bytes",
                "unknown-version-001": "envelope-version",
                "wrong-key-001": "key-epoch-mismatch",
                "wrong-key-002": "unknown-proof-key",
                "wrong-parent-001": "stale-parent",
                "wrong-profile-001": "unsupported-profile",
            },
        )

    def test_a_name_twice_is_an_error(self):
        v = {"name": "a", "expected_code": "accepted"}
        with self.assertRaises(ValueError):
            g.expected({"vectors": [v, v]})


class Compare(unittest.TestCase):
    def failed(self, text, **runs):
        status, report = compare(**runs)
        self.assertEqual(status, "failed", report)
        self.assertIn(text, report)

    def test_equal_lines_pass(self):
        status, report = compare()
        self.assertEqual(status, "passed", report)
        self.assertEqual(report.count("fzkml-verdict"), 3 * 8)

    def test_a_missing_result_is_incomplete_and_named(self):
        for i, name in enumerate(CODES):
            status, report = compare(seabios=LINES[:i] + LINES[i + 1 :])
            self.assertEqual(status, "incomplete")
            self.assertIn(f"ABSENT seabios: {name}: no result", report)

    def test_no_result_at_all_is_incomplete(self):
        self.assertEqual(compare([], [], [])[0], "incomplete")
        self.assertEqual(compare(hosted=[])[0], "incomplete")

    def test_a_repeated_result(self):
        self.failed("ovmf: positive-001: 2 results", ovmf=sorted([*LINES, LINES[1]]))

    def test_a_repeated_result_that_differs_is_not_shown_as_one(self):
        other = line("positive-001", "accepted", "0" * 64)
        self.failed("ovmf     (no single result)", ovmf=[*LINES[:2], other, *LINES[2:]])

    def test_reordered_results(self):
        self.failed("ovmf: the results are not in order", ovmf=[LINES[1], LINES[0], *LINES[2:]])

    def test_an_unexpected_result(self):
        more = [*LINES, line("zz-extra", "accepted")]
        self.failed("hosted: zz-extra: not in the manifest", hosted=more, ovmf=more, seabios=more)

    def test_a_wrong_code_on_every_side(self):
        """The same mistake everywhere: only the manifest shows it."""
        bad = [LINES[0], line("positive-001", "stale-parent"), *LINES[2:]]
        self.failed("positive-001: stale-parent, the manifest expects accepted", hosted=bad, ovmf=bad, seabios=bad)

    def test_the_right_code_with_another_result(self):
        other = [LINES[0], line("positive-001", "accepted", "0" * 64), *LINES[2:]]
        self.failed("seabios: positive-001: not the hosted verifier's line", seabios=other)

    def test_a_damaged_line(self):
        for bad in (LINES[1][:-1], LINES[1] + " ", "x" + LINES[1], LINES[1].replace("accepted -", "accepted x")):
            self.failed("ovmf: damaged line", ovmf=[LINES[0], bad, *LINES[2:]])

    def test_an_interrupted_run_is_incomplete_and_keeps_its_results(self):
        for end in ("", "INIT-EXIT fault", "INIT-EXIT exit 1 0x0", f"{g.ENDED}\r\n{g.ENDED}"):
            status, report = compare(end=end)
            self.assertEqual(status, "incomplete", end)
            self.assertIn("ABSENT ovmf: the run did not come to its end", report)
            self.assertIn(LINES[1], report)

    def test_a_wrong_result_of_an_interrupted_run_still_fails(self):
        status, _ = compare(ovmf=[line("oversized", "accepted")], end="")
        self.assertEqual(status, "failed")


class Builds(unittest.TestCase):
    """Two builds that match a made-up approval."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = pathlib.Path(tmp.name)
        self.want = {**g.approved(), "verifier_commit": COMMIT}
        self.build = {k: v for k, v in self.want.items() if k != "verifier_commit"}
        for side, name in (("hosted", "fzkml-verify"), ("native", g.NATIVE_PROGRAM)):
            self.program(side, name, side.encode())

    def program(self, side, name, data):
        (self.base / name).write_bytes(data)
        self.build[side] = {"commit": COMMIT, "clean": True, "program": name, "sha256": g.sha256(data)}


class Preflight(Builds):
    def refused(self, text):
        why = g.preflight(self.build, self.base, self.want)
        self.assertTrue(any(text in w for w in why), why)

    def test_matching_builds(self):
        self.assertEqual(g.preflight(self.build, self.base, self.want), [])

    def test_nothing_is_approved_today(self):
        """Fails when a commit is approved: then this test and the pin change in one PR."""
        self.assertIsNone(g.approved()["verifier_commit"])
        self.want = g.approved()
        self.refused("no reviewed verifier commit")

    def test_a_commit_that_is_no_full_commit(self):
        for value in (None, "", "main", COMMIT[:12], COMMIT.upper()):
            self.want["verifier_commit"] = value
            self.build["native"]["commit"] = self.build["hosted"]["commit"] = value
            self.refused("no reviewed verifier commit")

    def test_every_pin_missing_or_different(self):
        for key in ("target", "toolchain_file_sha256", "profile_sha256", "vector_manifest_sha256"):
            good = self.build.pop(key)
            self.refused(f"{key} is missing")
            self.build[key] = "other"
            self.refused(f"{key} is other")
            self.build[key] = good

    def test_either_side_missing_dirty_or_from_another_commit(self):
        for side in ("hosted", "native"):
            good = self.build[side]
            self.build[side] = {**good, "commit": "cd" * 20}
            self.refused(f"{side}: built from cdcd")
            for clean in (False, None, "true"):
                self.build[side] = {**good, "clean": clean}
                self.refused(f"{side}: not built from a clean checkout")
            del self.build[side]
            self.refused(f"{side}: the build is missing")
            self.build[side] = good

    def test_an_absent_or_changed_program(self):
        for side in ("hosted", "native"):
            path = self.base / self.build[side]["program"]
            path.write_bytes(b"changed")
            self.refused(f"{side}: the program is not the one recorded")
            path.unlink()
            self.refused(f"{side}: no program")

    def test_a_record_without_a_program(self):
        del self.build["native"]["program"]
        self.refused("native: no program")

    def test_the_stub_and_the_probe(self):
        self.program("native", g.NATIVE_PROGRAM, b"\x7fELF..verify-stub: ..")
        self.refused("this is the stub")
        self.program("native", "fzkml-verifyd-probe", b"probe")
        self.refused("is not the service")


class Command(Builds):
    def setUp(self):
        super().setUp()
        patch = mock.patch.object(g, "approved", lambda: self.want)
        patch.start()
        self.addCleanup(patch.stop)

    def run_it(self, *args):
        self.out = io.StringIO()
        with contextlib.redirect_stdout(self.out), contextlib.redirect_stderr(self.out):
            return g.main([str(a) for a in args])

    def compare(self, ovmf):
        (self.base / "build.json").write_text(json.dumps(self.build))
        files = {"hosted": "\n".join(LINES), "ovmf": ovmf, "seabios": serial(LINES)}
        for name, text in files.items():
            (self.base / name).write_bytes(text.encode())
        args = [a for name in files for a in (f"--{name}", self.base / name)]
        return self.run_it("compare", self.base / "build.json", *args, "--out", self.base / "report")

    def test_exit_codes_and_the_report(self):
        self.assertEqual(self.compare(serial(LINES)), 0)
        report = (self.base / "report").read_text()
        self.assertIn(f"verifier commit {COMMIT}", report)
        for side in ("hosted", "native"):
            self.assertIn(f"{side} program {self.build[side]['sha256']}", report)
        self.assertIn(f"ovmf output {g.sha256(serial(LINES).encode())}", report)
        self.assertEqual(self.compare(serial(LINES[:-1])), 3)
        self.assertIn("incomplete", (self.base / "report").read_text())
        self.assertEqual(self.compare(serial([*LINES, LINES[-1]])), 1)
        self.assertIn("failed", (self.base / "report").read_text())

    def test_equal_lines_of_refused_builds_give_no_report(self):
        self.want = {**self.want, "verifier_commit": None}
        self.assertEqual(self.compare(serial(LINES)), 3)
        self.assertIn("no reviewed verifier commit", self.out.getvalue())
        self.assertFalse((self.base / "report").exists())

    def test_the_stub_passes_neither_as_a_program_nor_in_a_log(self):
        self.assertEqual(self.compare("user: verify-stub: starting\r\n" + serial(LINES)), 3)
        self.assertIn("ovmf: the stub wrote to this log", self.out.getvalue())
        self.program("native", g.NATIVE_PROGRAM, b"..verify-stub: ..")
        self.assertEqual(self.compare(serial(LINES)), 3)
        self.assertIn("this is the stub", self.out.getvalue())
        self.assertFalse((self.base / "report").exists())

    def test_a_file_that_is_not_there(self):
        self.assertEqual(self.compare(serial(LINES)), 0)
        gone = self.base / "gone"
        args = ("--hosted", gone, "--ovmf", gone, "--seabios", gone)
        self.assertEqual(self.run_it("compare", self.base / "build.json", *args), 3)
        self.assertEqual(self.run_it("compare", gone, *args), 3)

    def test_preflight_passes_matching_builds_and_refuses_what_is_no_record(self):
        build = self.base / "build.json"
        for text, code in ((json.dumps(self.build), 0), ("", 3), ("[]", 3), ("{}", 3)):
            build.write_text(text)
            self.assertEqual(self.run_it("preflight", build), code)


if __name__ == "__main__":
    unittest.main()
