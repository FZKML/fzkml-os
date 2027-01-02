"""Tests for gate_records.py. The machine, the logs and the images are
invented, and stay in a temporary folder.

Run: python3 -I -m unittest discover -s tools/hardware -p 'test_gate_records.py'
"""

from __future__ import annotations

import json
import pathlib
import shutil
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import gate_records  # noqa: E402
import records  # noqa: E402
import test_records  # noqa: E402
from test_cold_boots import boot  # noqa: E402

FOLDER = {"uefi": "uefi-boots", "legacy-bios": "bios-boots"}


class G1(test_records.Series):
    def setUp(self):
        super().setUp()
        self.root = self.dir / "root"
        self.place = self.root / "evidence/lab/lab-1/r1"
        self.place.mkdir(parents=True)
        self.machine = self.machine.parent.rename(self.place / "machine") / "machine.json"
        (self.root / "docs/hardware").mkdir(parents=True)
        self.reference = self.root / "docs/hardware/reference-x86_64.md"
        self.reference.write_text("| lab-1 | invented |\n")

    def series(self, firmware: str, name: str | None = None, bad: int | None = None, **parts) -> pathlib.Path:
        """Ten boots, each with its own clock, and their session record."""
        folder = self.boots(f"root/evidence/lab/lab-1/r1/{name or FOLDER[firmware]}", 10)
        for n in range(1, 11):
            log = folder / f"boot-{n:02}.log"
            text = boot(n, firmware)
            data = (text if n != bad else text.split("FZKML kernel")[0]).encode()
            log.write_bytes(data)
            self.edit(log.with_suffix(".json"), log_sha256=test_records.hashlib.sha256(data).hexdigest(), timed_out=n == bad)
        return self.session(folder, "--firmware", firmware, **parts)

    def rows(self, done: list[bool], *texts: str) -> list[str]:
        rows = gate_records.physical_rows(self.root, "G1")
        self.assertEqual([d for d, _ in rows], done, rows)
        said = [t for _, t in rows]
        for text in texts:
            self.assertIn(text, "\n".join(said))
        return said

    def test_two_series_from_one_image(self):
        for firmware in gate_records.PATHS:
            self.series(firmware)
        said = self.rows([True] * 3, "uefi: ten cold boots: qualifies: evidence/lab/lab-1/r1/uefi-boots/session.json sha256 ",
                         "legacy-bios: ten cold boots: qualifies: ")
        self.assertIn(f"lab-1 r1, source aaaaaaaaaaaa, disk.img {self.image[:16]}, fzkml-kernel ", said[2])
        self.assertNotIn("emulator", said[2])
        digests = self.root / "evidence/emulator/g1/digests.txt"
        digests.parent.mkdir(parents=True)
        digests.write_text(f"source {'c' * 40}\n{'d' * 64}  fzkml-kernel\n")
        self.rows([True] * 3, "(the emulator runs used the test build: source cccccccccccc, fzkml-kernel dddddddddddddddd)")

    def test_nothing_there(self):
        self.rows([False] * 3, "uefi: ten cold boots: missing", "legacy-bios: ten cold boots: missing", "needs a series that qualifies on each")
        self.assertEqual(gate_records.physical_rows(self.dir / "nowhere", "G1"), gate_records.physical_rows(self.root, "G1"))

    def test_one_path_only(self):
        self.series("uefi")
        self.rows([True, False, False], "legacy-bios: ten cold boots: missing")

    def test_a_file_that_is_there_proves_nothing(self):
        old = self.root / "evidence/physical/g1/one/record.json"  # the reproduction on #30
        old.parent.mkdir(parents=True)
        old.write_text("{}")
        self.rows([False] * 3, "missing")
        for n, text in enumerate(("{}", "[]", "null", "{", '{"firmware_path": "uefi"}', '{"firmware_path": []}', "\xff")):
            with self.subTest(text):
                path = self.place / f"s{n}/session.json"
                path.parent.mkdir()
                path.write_bytes(text.encode("latin-1"))
                said = gate_records.physical_rows(self.root, "G1")
                self.assertFalse(any(done for done, _ in said))
                self.assertIn(f"refused: evidence/lab/lab-1/r1/s{n}/session.json", "\n".join(t for _, t in said))
                shutil.rmtree(path.parent)

    def test_a_failed_series_is_shown_and_kept(self):
        self.series("uefi", "first", bad=4)
        self.series("legacy-bios")
        self.rows([False, True, False], "does not qualify: evidence/lab/lab-1/r1/first/session.json: 9 of 10 boots passed")
        self.series("uefi")
        self.rows([True] * 3, ". Also kept, does not qualify: evidence/lab/lab-1/r1/first/session.json: 9 of 10")

    def test_a_record_that_its_files_do_not_support(self):
        self.series("legacy-bios")
        path = self.series("uefi", bad=4)
        self.edit(path, passed=10)
        self.rows([False, True, False], "uefi: ten cold boots: refused: ", "passed: is not the number of boots")
        shutil.rmtree(path.parent)
        path = self.series("uefi")
        (path.parent / "boot-02.log").write_text("")
        self.rows([False, True, False], "boots: are not what the logs")

    def test_a_refused_record_is_never_hidden_by_a_good_one(self):
        for firmware in gate_records.PATHS:
            self.series(firmware)
        self.edit(self.series("uefi", "second", bad=1), passed=10)
        self.rows([True, False, True, True], "refused: evidence/lab/lab-1/r1/second/session.json")

    def test_the_same_log_twice_is_one_boot(self):
        self.series("legacy-bios")
        folder = self.series("uefi").parent
        for suffix in ("log", "json"):
            shutil.copy(folder / f"boot-01.{suffix}", folder / f"boot-02.{suffix}")
        self.session(folder)
        self.rows([False, True, False], "9 of 10 boots passed; boot-02.log: same bytes as boot-01.log")

    def test_logs_of_the_other_firmware_path(self):
        self.series("uefi")
        folder = self.series("uefi", "bios-boots").parent
        self.session(folder, "--firmware", "legacy-bios")
        self.rows([True, False, False], "legacy-bios: ten cold boots: does not qualify: ", "0 of 10 boots passed")

    def test_two_images_are_not_one(self):
        self.series("uefi")
        self.series("legacy-bios", source_revision="b" * 40)
        self.rows([True, True, False], "no two match", "source aaaaaaaaaaaa", "source bbbbbbbbbbbb")
        other = "1" * 64
        shutil.rmtree(self.place / "bios-boots")
        self.digests.write_text(self.digests.read_text().replace(self.image, other))
        self.series("legacy-bios", medium={"readback_before": other, "readback_after": other})
        self.rows([True, True, False], "no two match", f"disk.img {other[:16]}")

    def test_another_machine_or_revision(self):
        self.series("uefi")
        self.series("legacy-bios")
        (self.place.parent / "r2").mkdir()
        (self.place / "bios-boots").rename(self.place.parent / "r2/bios-boots")
        self.rows([True, False, False], "r2/bios-boots/session.json: cannot be read (FileNotFoundError)")
        shutil.copytree(self.place / "machine", self.place.parent / "r2/machine")
        self.rows([True, False, False], "refused: ", "it is a record of lab-1 r1")
        # A record of revision 2 in its own place is fine, but no pair with r1.
        second = self.place.parent / "r2/machine/machine.json"
        self.edit(second, revision=2)
        self.edit(self.place.parent / "r2/bios-boots/session.json",
                  machine={"revision": 2, "record_sha256": records.sha256(second)})
        self.rows([True, True, False], "no two match", "lab-1 r1", "lab-1 r2", "A second board needs the maintainer's decision")

    def test_a_machine_that_the_lab_does_not_list(self):
        self.series("uefi")
        self.reference.write_text("| lab-10 | another |\n| old-lab-1 | another |\n")
        self.rows([False] * 3, "lab-1 is not a machine of docs/hardware/")

    def test_a_verifier_run_is_not_a_series_of_cold_boots(self):
        path = self.series("uefi")
        good = gate_records.judged(self.root, path)
        self.assertEqual(good["state"], "qualifies")
        session = json.loads(path.read_text())
        self.addCleanup(setattr, gate_records, "judged", gate_records.judged)
        gate_records.judged = lambda *_: good | {"session": session | {"purpose": "verifier"}}
        self.rows([False] * 3, "missing")

    def test_a_gate_without_a_rule(self):
        self.assertEqual(gate_records.physical_rows(self.root, "G9"),
                         [(False, "physical records: G9 has no rule in tools/hardware/gate_records.py yet")])


class Here(unittest.TestCase):
    def test_every_machine_kept_in_this_repository_is_a_lab_machine(self):
        for machine in (records.ROOT / "evidence/lab").glob("*/"):
            self.assertTrue(gate_records.listed(records.ROOT, machine.name), machine)
        self.assertTrue(gate_records.listed(records.ROOT, "ref-x86_64-01"))
        self.assertFalse(gate_records.listed(records.ROOT, "lab-1"))  # the one in these tests


