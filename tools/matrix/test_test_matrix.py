"""Tests for test_matrix.py: every cell rule, and the ways a cell must not be
forged. Run: python3 -I -m unittest discover -s tools/matrix -p 'test_*.py'"""

import copy
import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import test_matrix as tm  # noqa: E402

DEFINITION = json.loads(tm.DEFINITION.read_text(encoding="utf-8"))


def record(name, **overrides):
    r = {
        "schema_version": "1.0.0", "record_kind": "emulator", "name": name,
        "created_utc": "2027-01-01T00:00:00Z", "source_revision": "0" * 40,
        "payload": "kernel", "outcome": "pass", "expected_outcome": "pass",
        "firmware": {"name": "ovmf"}, "machine": {"machine_type": "q35", "cpus": 1},
        "exit": {"timed_out": False}, "panic": {"detected": False, "message": None},
        "tests": [], "serial": {},
    }
    for key, value in overrides.items():
        r[key] = value
    return r


class Matrix(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.evidence = Path(self.tmp.name) / "evidence"
        self.count = 0

    def tearDown(self):
        self.tmp.cleanup()

    def add(self, r, log=b"fzkml-test: x pass\n", kind=None, tamper=False):
        self.count += 1
        folder = self.evidence / (kind or r["record_kind"]) / f"run{self.count}"
        folder.mkdir(parents=True)
        (folder / "serial.log").write_bytes(log)
        r["serial"] = {"path": "serial.log", "bytes": len(log),
                       "sha256": hashlib.sha256(log + (b"x" if tamper else b"")).hexdigest()}
        (folder / "record.json").write_text(json.dumps(r))
        return folder / "record.json"

    def render(self, definition=DEFINITION):
        errors = tm.check_definition(definition)
        records, record_errors = tm.load_records(self.evidence)
        self.assertEqual(errors + record_errors, [])
        return tm.render(definition, records, self.evidence)

    def cell(self, text, row_id, column_id):
        columns = [c["id"] for c in DEFINITION["columns"]]
        for line in text.splitlines():
            if line.startswith("| ") and f"(`{row_id}`)" in line:
                return line.split(" | ")[1 + columns.index(column_id)].strip()
        raise AssertionError(f"row {row_id} not found")

    # Cells filled by records

    def test_no_records_all_pending(self):
        text = self.render()
        self.assertEqual(self.cell(text, "uefi-boot", "t0-ovmf"), "pending")
        self.assertEqual(self.cell(text, "uefi-boot", "t0-seabios"), "n/a")

    def test_kernel_record_fills_its_cell_only(self):
        self.add(record("uefi-boot", tests=[{"name": "uefi-boot", "outcome": "pass"}]))
        text = self.render()
        self.assertTrue(self.cell(text, "uefi-boot", "t0-ovmf").startswith("**pass**"))
        self.assertEqual(self.cell(text, "uefi-boot", "t1-uefi"), "pending")
        self.assertEqual(self.cell(text, "bios-boot", "t0-seabios"), "pending")

    def test_test_stub_never_fills_a_cell(self):
        self.add(record("uefi-boot", payload="test-stub", tests=[{"name": "uefi-boot", "outcome": "pass"}]))
        self.assertEqual(self.cell(self.render(), "uefi-boot", "t0-ovmf"), "pending")

    def test_missing_named_test_is_fail(self):
        self.add(record("uefi-boot", tests=[]))
        self.assertTrue(self.cell(self.render(), "uefi-boot", "t0-ovmf").startswith("**fail**"))

    def test_failed_named_test_is_fail(self):
        self.add(record("uefi-boot", outcome="fail", tests=[{"name": "uefi-boot", "outcome": "fail"}]))
        self.assertTrue(self.cell(self.render(), "uefi-boot", "t0-ovmf").startswith("**fail**"))

    def test_expected_failure_does_not_count_as_pass(self):
        # A run that failed as its record expected is not a pass of a row that expects pass.
        self.add(record("uefi-boot", outcome="fail", expected_outcome="fail",
                        tests=[{"name": "uefi-boot", "outcome": "pass"}]))
        self.assertTrue(self.cell(self.render(), "uefi-boot", "t0-ovmf").startswith("**fail**"))

    def test_panic_row_needs_detected_panic(self):
        self.add(record("kernel-panic", outcome="fail", expected_outcome="fail",
                        panic={"detected": True, "message": "test"}))
        self.add(record("kernel-panic", outcome="fail", expected_outcome="fail",
                        firmware={"name": "seabios"}))
        text = self.render()
        self.assertTrue(self.cell(text, "kernel-panic", "t0-ovmf").startswith("**pass**"))
        self.assertTrue(self.cell(text, "kernel-panic", "t0-seabios").startswith("**fail**"))

    def test_newest_record_decides(self):
        ok = [{"name": "uefi-boot", "outcome": "pass"}]
        self.add(record("uefi-boot", tests=ok, created_utc="2027-01-01T00:00:00Z"))
        self.add(record("uefi-boot-rerun", outcome="fail", tests=[{"name": "uefi-boot", "outcome": "fail"}],
                        created_utc="2027-01-02T00:00:00Z"))
        self.assertTrue(self.cell(self.render(), "uefi-boot", "t0-ovmf").startswith("**fail**"))

    def test_name_prefix_must_end_at_a_hyphen(self):
        self.add(record("uefi-bootx", tests=[{"name": "uefi-boot", "outcome": "pass"}]))
        self.assertEqual(self.cell(self.render(), "uefi-boot", "t0-ovmf"), "pending")

    def test_cpu_constraint(self):
        self.add(record("one-cpu", machine={"machine_type": "q35", "cpus": 2},
                        tests=[{"name": "one-cpu", "outcome": "pass"}]))
        self.add(record("multiple-cpus", machine={"machine_type": "q35", "cpus": 4},
                        tests=[{"name": "multiple-cpus", "outcome": "pass"}]))
        text = self.render()
        self.assertEqual(self.cell(text, "one-cpu", "t0-ovmf"), "pending")
        self.assertTrue(self.cell(text, "multiple-cpus", "t0-ovmf").startswith("**pass**"))

    def test_physical_records_need_a_known_machine(self):
        physical = dict(record_kind="physical", firmware={"name": "uefi"},
                        tests=[{"name": "uefi-boot", "outcome": "pass"}])
        self.add(record("uefi-boot", machine={"machine_id": "ref-x86_64-01"}, **copy.deepcopy(physical)))
        self.add(record("uefi-boot", machine={"machine_id": "unknown-board-01"}, **copy.deepcopy(physical)))
        text = self.render()
        self.assertTrue(self.cell(text, "uefi-boot", "t1-uefi").startswith("**pass**"))
        self.assertEqual(self.cell(text, "uefi-boot", "t2"), "pending")
        self.assertEqual(self.cell(text, "uefi-boot", "t0-ovmf"), "pending")

    def test_emulator_never_fills_a_physical_column(self):
        self.add(record("uefi-boot", firmware={"name": "uefi"}, tests=[{"name": "uefi-boot", "outcome": "pass"}]))
        self.assertEqual(self.cell(self.render(), "uefi-boot", "t1-uefi"), "pending")

    # Records and definitions that are refused

    def errors(self):
        return tm.load_records(self.evidence)[1]

    def test_every_schema_version_the_schema_accepts_is_read(self):
        schema = json.loads((tm.ROOT / "schemas" / "evidence-v1.json").read_text(encoding="utf-8"))
        accepted = schema["properties"]["schema_version"]["enum"]
        self.assertEqual(list(tm.SCHEMA_VERSIONS), accepted)
        for version in accepted:
            self.add(record("uefi-boot", schema_version=version))
        self.assertEqual(self.errors(), [])

    def test_unknown_schema_version_is_refused(self):
        self.add(record("uefi-boot", schema_version="2.0.0"))
        self.assertIn("schema_version", " ".join(self.errors()))

    def test_tampered_serial_log_is_refused(self):
        self.add(record("uefi-boot"), tamper=True)
        self.assertIn("does not match", " ".join(self.errors()))

    def test_record_in_the_wrong_folder_is_refused(self):
        self.add(record("uefi-boot", record_kind="physical"), kind="emulator")
        self.assertIn("is stored under evidence/emulator/", " ".join(self.errors()))

    def test_pass_with_panic_is_refused(self):
        self.add(record("uefi-boot", panic={"detected": True, "message": "x"}))
        self.assertIn("outcome pass with a panic", " ".join(self.errors()))

    def test_log_outside_the_record_folder_is_refused(self):
        first = self.add(record("uefi-boot"))
        second = self.add(record("uefi-boot-again"))
        r = json.loads(second.read_text())
        r["serial"] = dict(json.loads(first.read_text())["serial"], path="../run1/serial.log")
        second.write_text(json.dumps(r))
        self.assertIn("not a file next to the record", " ".join(self.errors()))

    def test_budget_before_baseline_is_refused(self):
        d = copy.deepcopy(DEFINITION)
        d["measurements"][0]["budget"] = 100
        self.assertIn("budget is set before a baseline", " ".join(tm.check_definition(d)))

    def test_row_that_nothing_can_pass_is_refused(self):
        d = copy.deepcopy(DEFINITION)
        d["rows"][0]["tests"] = []
        self.assertIn("nothing could pass it", " ".join(tm.check_definition(d)))

    # The committed file

    def test_hand_edit_fails_check(self):
        out = Path(self.tmp.name) / "matrix.md"
        out.write_text(self.render())
        script = [sys.executable, "-I", str(HERE / "test_matrix.py")]
        common = ["--evidence", str(self.evidence), "--out", str(out)]
        self.assertEqual(subprocess.run(script + ["check"] + common, capture_output=True).returncode, 0)
        out.write_text(out.read_text().replace("pending", "**pass**", 1))
        result = subprocess.run(script + ["check"] + common, capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("never edit it by hand", result.stdout)


if __name__ == "__main__":
    unittest.main()


class Result(unittest.TestCase):
    """The --result contract: zero evidence is explicit, a missing file is
    told apart from a broken rule, and exit codes follow."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.evidence = self.root / "evidence"
        self.evidence.mkdir()
        self.out = self.root / "matrix.md"
        self.result = self.root / "result.json"
        self.count = 0

    def tearDown(self):
        self.tmp.cleanup()

    def add(self, r, log=b"fzkml-test: x pass\n", tamper=False, drop_log=False):
        self.count += 1
        folder = self.evidence / r["record_kind"] / f"run{self.count}"
        folder.mkdir(parents=True)
        r["serial"] = {"path": "serial.log", "bytes": len(log),
                       "sha256": hashlib.sha256(log + (b"x" if tamper else b"")).hexdigest()}
        if not drop_log:
            (folder / "serial.log").write_bytes(log)
        (folder / "record.json").write_text(json.dumps(r))

    def run_tool(self, command, *extra):
        script = [sys.executable, "-I", str(HERE / "test_matrix.py"), command,
                  "--evidence", str(self.evidence), "--out", str(self.out), "--result", str(self.result), *extra]
        done = subprocess.run(script, capture_output=True, text=True)
        result = json.loads(self.result.read_text()) if self.result.exists() else None
        return done.returncode, result, done.stdout

    def write_then_check(self, *extra):
        code, _, out = self.run_tool("write")
        self.assertEqual(code, 0, out)
        return self.run_tool("check", *extra)

    def test_no_records_is_zero_evidence_not_ok(self):
        code, result, out = self.write_then_check()
        self.assertEqual((code, result["result"]), (0, "zero-evidence"))
        self.assertEqual(result["records"], 0)
        self.assertEqual(result["rows"], len(DEFINITION["rows"]))
        self.assertEqual(result["cells"]["pass"] + result["cells"]["fail"], 0)
        self.assertIn("test matrix result: zero-evidence", out)

    def test_stub_records_alone_are_zero_evidence(self):
        self.add(record("uefi-boot", payload="test-stub"))
        code, result, _ = self.write_then_check()
        self.assertEqual((code, result["result"], result["records"]), (0, "zero-evidence", 1))

    def test_kernel_record_is_ok(self):
        self.add(record("uefi-boot"))
        code, result, _ = self.write_then_check()
        self.assertEqual((code, result["result"]), (0, "ok"))
        self.assertEqual(result["cells"]["pass"] + result["cells"]["fail"], 1)

    def test_kernel_record_matching_no_row_is_zero_evidence(self):
        self.add(record("no-such-row"))
        code, result, _ = self.write_then_check()
        self.assertEqual((code, result["result"], result["kernel_records"], result["filled_cells"]),
                         (0, "zero-evidence", 1, 0))

    def test_min_records_fails_zero_evidence(self):
        code, result, out = self.write_then_check("--min-records", "1")
        self.assertEqual((code, result["result"]), (1, "zero-evidence"))
        self.assertIn("fewer than --min-records", out)

    def test_missing_serial_log_is_absent_artifact(self):
        self.add(record("uefi-boot"), drop_log=True)
        code, result, out = self.run_tool("check")
        self.assertEqual((code, result["result"]), (3, "absent-artifact"))
        self.assertEqual((len(result["absent"]), result["invalid"]), (1, []))

    def test_tampered_serial_log_is_invalid_not_absent(self):
        self.add(record("uefi-boot"), tamper=True)
        code, result, _ = self.run_tool("check")
        self.assertEqual((code, result["result"]), (1, "invalid"))
        self.assertEqual(result["absent"], [])

    def test_absent_and_invalid_together_is_invalid(self):
        self.add(record("uefi-boot"), drop_log=True)
        self.add(record("uefi-boot-2", panic={"detected": True, "message": "x"}))
        code, result, _ = self.run_tool("check")
        self.assertEqual((code, result["result"]), (1, "invalid"))
        self.assertEqual((len(result["absent"]), len(result["invalid"])), (1, 1))

    def test_stale_matrix_is_stale(self):
        self.write_then_check()
        self.add(record("uefi-boot"))
        code, result, _ = self.run_tool("check")
        self.assertEqual((code, result["result"]), (1, "stale"))
