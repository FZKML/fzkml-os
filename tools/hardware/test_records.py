"""Tests for records.py. The machine and the logs are invented, with the PCI
IDs of QEMU's devices: nothing here was read from a lab machine.

Run: python3 -I -m unittest discover -s tools/hardware -p 'test_*.py'
"""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import records  # noqa: E402
from test_cold_boots import KERNEL, boot  # noqa: E402

RAW = {
    "dmidecode.txt": """# dmidecode 3.5
Handle 0x0000, DMI type 0, 24 bytes
BIOS Information
\tVendor: Example Firmware
\tVersion: 1.2
\tRelease Date: 01/02/2026

Handle 0x0002, DMI type 2, 15 bytes
Base Board Information
\tManufacturer: Example
\tProduct Name: Board
\tVersion: 1.01
\tSerial Number: [redacted]
""",
    "lspci-nnvv.txt": """00:00.0 Host bridge [0600]: Intel Corporation 82G33/G31/P35/P31 Express DRAM Controller [8086:29c0]
\tControl: I/O+ Mem+ BusMaster- SpecCycle-

00:1f.2 SATA controller [0106]: Intel Corporation 82801IR/IO/IH (ICH9R/DO/DH) 6 port SATA Controller [AHCI mode] [8086:2922] (rev 02) (prog-if 01 [AHCI 1.0])
\tSubsystem: Red Hat, Inc. QEMU Virtual Machine [1af4:1100]
\tControl: I/O+ Mem+ BusMaster+ SpecCycle-
\tKernel driver in use: ahci

01:00.0 Ethernet controller [0200]: Intel Corporation 82574L Gigabit Network Connection [8086:10d3]
\tControl: I/O+ Mem+ BusMaster+ SpecCycle-
\tKernel driver in use: e1000e
""",
    "iommu-groups.txt": "group 3: 0000:00:1f.2 [8086:2922]\ngroup 11: 0000:01:00.0 [8086:10d3]\n",
    "serial.txt": "serinfo:1.0 driver revision:\n0: uart:16550A port:000003F8 irq:4 tx:0 rx:0\n1: uart:unknown port:000002F8 irq:3\n",
    "lsblk.json": json.dumps({"blockdevices": [
        {"name": "sda", "tran": "sata", "model": "QEMU HARDDISK   ", "rev": "2.5+", "type": "disk"},
        {"name": "sr0", "tran": "sata", "model": "QEMU DVD-ROM", "rev": "2.5+", "type": "rom"}]}),
    "write-cache.txt": "sda: write back\n",
    "acpi-tables.txt": "APIC\nDMAR\nSSDT1\ndata\n",
    "cpuinfo-cpu0.txt": "processor\t: 0\ncpu family\t: 6\nmodel\t\t: 158\nmodel name\t: Example CPU\nstepping\t: 10\nmicrocode\t: 0xf4\n",
    "meminfo.txt": "MemTotal:       16000000 kB\n",
}
SUMMARY = ("Collected by `tools/hardware/collect-machine-record.sh` on 2026-01-01T00:00:00Z\n"
           "from a live system booted in **UEFI** mode (Ubuntu, kernel Linux).\n\n| Logical CPUs present | 4 |\n")
SETUP = {"uefi_boot": True, "legacy_boot": True, "secure_boot": False, "console_redirection": False, "sata_mode": "AHCI",
         "vtd": True, "power_on_after_ac_loss": True, "changed": [{"setting": "VT-d", "found": "off", "set": "on"}]}
BENCH = {"owner": "someone", "serial_path": "COM header", "capture_host": "Linux", "power_fixture": "a PDU",
         "shortest_off_seconds": 5, "off_seconds": 10, "boot_medium": "USB stick", "recovery": "USB stick"}
RESULTS = [f"vector {name} {code}" for name, code in records.expected_results()]
RUN = "https://github.com/FZKML/fzkml-os/actions/runs/1"


def run(*args: object) -> tuple[int, str]:
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        code = records.main([str(a) for a in args])
    return code, out.getvalue()


class Lab(unittest.TestCase):
    """A machine record that is complete, in a folder of its own."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name)
        self.machine = self.collect("machine")

    def collect(self, name: str, **raw: str | None) -> pathlib.Path:
        folder = self.dir / name
        (folder / "raw").mkdir(parents=True)
        for file, text in (RAW | {k.replace("__", "-").replace("_", "."): v for k, v in raw.items()}).items():
            if text is not None:
                (folder / "raw" / file).write_text(text)
        (folder / "summary.md").write_text(SUMMARY)
        self.assertEqual(run("machine", folder, "--machine-id", "lab-1", "--revision", 1)[0], 0)
        self.edit(folder / "machine.json", setup=SETUP, bench=BENCH)
        return folder / "machine.json"

    @staticmethod
    def edit(path: pathlib.Path, **parts) -> None:
        record = json.loads(path.read_text())
        for key, value in parts.items():
            record[key] = record[key] | value if isinstance(record[key], dict) and isinstance(value, dict) else value
        path.write_text(json.dumps(record))

    def expect(self, path: pathlib.Path, text: str, *args: object, code: int = 1) -> None:
        got, out = run("check", path, "--qualify", *args)
        self.assertIn(text, out)
        self.assertEqual(got, code, out)


class Schemas(unittest.TestCase):
    def test_they_use_only_what_the_checker_knows(self):
        def walk(schema: dict) -> None:
            records.mismatches(None, schema)
            for part in (*schema.get("properties", {}).values(), *([schema["items"]] if "items" in schema else ())):
                walk(part)

        for kind in ("machine", "session"):
            walk(records.schema_of(kind))
        for bad in ({"maxLength": 3}, {"type": "object", "additionalProperties": True}):
            with self.assertRaises(ValueError):
                records.mismatches("", bad)

    def test_each_keyword(self):
        for schema, good, bad in (
            ({"type": "integer"}, [0, -1], [True, 1.0, "1", None]),
            ({"type": ["boolean", "null"]}, [True, None], [0, "true"]),
            ({"const": 1}, [1], [True, 2]),
            ({"enum": ["a", None]}, ["a", None], ["b", False]),
            ({"minimum": 1}, [1, 5], [0]),
            ({"pattern": "^[a-z]+$"}, ["ab"], ["ab\n", "a1", ""]),
            ({"minLength": 1}, ["a"], ["", "  "]),
            ({"type": "array", "minItems": 1, "items": {"type": "string"}}, [["a"]], [[], [1]]),
            ({"type": "object", "required": ["a"], "properties": {"a": {"const": 1}, "b": {}}},
             [{"a": 1}, {"a": 1, "b": 2}], [{}, {"a": 2}, {"a": 1, "c": 1}]),
        ):
            for value in good:
                self.assertEqual(records.mismatches(value, schema), [], (value, schema))
            for value in bad:
                self.assertNotEqual(records.mismatches(value, schema), [], (value, schema))


class Machine(Lab):
    def test_what_the_raw_files_say(self):
        m = json.loads(self.machine.read_text())
        self.assertEqual(m["firmware"], {"vendor": "Example Firmware", "version": "1.2", "date": "01/02/2026"})
        self.assertEqual(m["board"], {"vendor": "Example", "model": "Board", "revision": "1.01"})
        self.assertEqual(m["cpu"], {"model": "Example CPU", "family": 6, "model_number": 158, "stepping": 10,
                                    "microcode": "0xf4", "logical": 4})
        self.assertEqual([(d["address"], d["class"], d["interface"], d["vendor"], d["device"], d["revision"],
                           d["bus_master"], d["driver"], d["iommu_group"]) for d in m["pci"]],
                         [("00:00.0", "0600", "00", "8086", "29c0", "00", False, None, None),
                          ("00:1f.2", "0106", "01", "8086", "2922", "02", True, "ahci", 3),
                          ("01:00.0", "0200", "00", "8086", "10d3", "00", True, "e1000e", 11)])
        self.assertEqual(m["serial_ports"], [{"name": "ttyS0", "uart": "16550A", "port": "0x3f8", "irq": 4}])
        self.assertEqual(m["disks"], [{"name": "sda", "transport": "sata", "model": "QEMU HARDDISK",
                                       "revision": "2.5+", "write_cache": "write back"}])
        self.assertEqual(m["acpi_tables"], ["APIC", "DMAR", "SSDT1"])
        for firmware in ("uefi", "legacy-bios"):
            self.expect(self.machine, "qualifies", "--firmware", firmware, code=0)

    def test_a_disk_list_that_was_not_collected_is_not_an_empty_one(self):
        # The first version of the collector did not write lsblk.json.
        path = self.collect("old", lsblk_json=None)
        self.assertIsNone(json.loads(path.read_text())["disks"])
        self.expect(path, "not yet: disks is not measured")
        # No disk at all is a measurement.
        path = self.collect("none", lsblk_json='{"blockdevices": []}')
        self.assertEqual(json.loads(path.read_text())["disks"], [])
        self.expect(path, "valid, qualifies", code=0)

    def test_what_was_not_measured_is_null_and_does_not_qualify(self):
        path = self.collect("bare", dmidecode_txt="pending: dmidecode is not installed\n", lspci__nnvv_txt=None,
                            serial_txt="pending: unreadable\n")
        m = json.loads(path.read_text())
        self.assertEqual((m["firmware"]["version"], m["pci"], m["serial_ports"]), (None, [], []))
        for text in ("firmware.version is not measured", "(M3)", "(M4)", "(M5)"):
            self.expect(path, text)
        self.assertEqual(run("check", path)[0], 0)  # valid, and incomplete

    def test_each_reason_not_to_start(self):
        for part, change, text in (
            ("setup", {"secure_boot": True}, "secure_boot must be off"),
            ("setup", {"console_redirection": True}, "console_redirection must be off"),
            ("setup", {"power_on_after_ac_loss": False}, "power_on_after_ac_loss must be on"),
            ("setup", {"vtd": None}, "setup.vtd is not measured"),
            ("setup", {"legacy_boot": False}, "legacy boot is not offered"),
            ("setup", {"legacy_boot": None}, "legacy boot is not offered, or not checked"),
            ("bench", {"off_seconds": 9}, "less than twice the measured 5"),
            ("bench", {"power_fixture": None}, "bench.power_fixture is not measured"),
        ):
            with self.subTest(text):
                self.edit(self.machine, **{part: change})
                self.expect(self.machine, text, "--firmware", "legacy-bios")
                self.edit(self.machine, setup=SETUP, bench=BENCH)
        self.edit(self.machine, setup={"uefi_boot": False})
        self.expect(self.machine, "UEFI boot is not offered", "--firmware", "uefi")

    def test_other_ports_and_controllers_do_not_count(self):
        for text, raw in (
            ("(M3)", {"serial_txt": RAW["serial.txt"].replace("3F8 irq:4", "3E8 irq:4")}),
            ("(M3)", {"serial_txt": RAW["serial.txt"].replace("irq:4", "irq:5")}),
            ("(M4)", {"lspci__nnvv_txt": RAW["lspci-nnvv.txt"].replace("[0106]", "[0104]")}),  # RAID mode
            ("(M4)", {"lspci__nnvv_txt": RAW["lspci-nnvv.txt"].replace("(prog-if 01", "(prog-if 00")}),
        ):
            with self.subTest(raw=list(raw)):
                self.expect(self.collect(f"m{hashlib.sha256(str(raw).encode()).hexdigest()}", **raw), text)

    def test_a_record_that_is_not_its_raw_files(self):
        good = self.machine.read_text()
        pci = json.loads(good)["pci"]
        for change, text in (({"firmware": {"version": "1.3"}}, "firmware: is not what the raw files say"),
                             ({"pci": pci[:2]}, "pci: is not what the raw files say"),
                             ({"cpu": {"family": "6"}}, "$.cpu.family: must be integer or null"),
                             ({"machine_id": "Lab 1"}, "does not match")):
            with self.subTest(text):
                self.edit(self.machine, **change)
                self.expect(self.machine, text)
                self.machine.write_text(good)
        (self.machine.parent / "raw/meminfo.txt").write_text("MemTotal: 1 kB\n")
        self.expect(self.machine, "raw/meminfo.txt: does not have the recorded SHA-256")
        (self.machine.parent / "raw/meminfo.txt").unlink()
        (self.dir / "elsewhere").write_text(RAW["meminfo.txt"])
        (self.machine.parent / "raw/meminfo.txt").symlink_to(self.dir / "elsewhere")
        self.expect(self.machine, "raw/meminfo.txt: is missing")
        self.edit(self.machine, raw=[{"path": "../machine/summary.md", "sha256": "0" * 64}])
        self.expect(self.machine, "outside the record's folder")

    def test_private_identifiers_are_refused(self):
        for text, what in (("\tSerial Number: ABC123\n", "a serial number"), ("Asset Tag: 7\n", "asset tag"),
                           ("address: 02:00:00:00:00:01\n", "a MAC address"),
                           ("id 01234567-89ab-cdef-0123-456789abcdef\n", "a UUID"),
                           ("Device Serial Number 00-11-22-ff-fe-33-44-55\n", "a device serial number")):
            with self.subTest(what):
                self.expect(self.collect(hashlib.sha256(text.encode()).hexdigest(), uname_txt=text), what)
        self.edit(self.machine, bench={"serial_path": "adapter 02:00:00:00:00:01"})
        self.expect(self.machine, "the record holds a MAC address")


class Series(Lab):
    def setUp(self):
        super().setUp()
        self.image = hashlib.sha256(b"image").hexdigest()
        self.digests = self.dir / "digests.txt"
        self.digests.write_text(f"{KERNEL}  fzkml-kernel\n{self.image}  disk.img\n")

    def boots(self, name: str, count: int, bad: int | None = None, end: str = "", **meta) -> pathlib.Path:
        folder = self.dir / name
        folder.mkdir()
        for n in range(1, count + 1):
            text = boot(n) + end if n != bad else boot(n).split("FZKML kernel")[0]
            data = text.encode()
            (folder / f"boot-{n:02}.log").write_bytes(data)
            (folder / f"boot-{n:02}.json").write_text(json.dumps(
                {"started_utc": "2026-01-01T00:00:00Z", "duration_ms": 1000, "off_ms": 10000, "timed_out": n == bad,
                 "arrivals": [[900, len(data)]], "log_sha256": hashlib.sha256(data).hexdigest(), "host_os": "Linux"} | meta))
        return folder

    def session(self, folder: pathlib.Path, *extra: object, **parts) -> pathlib.Path:
        path = folder / "session.json"
        path.unlink(missing_ok=True)
        run("session", folder, "--machine", self.machine, "--firmware", "uefi", "--digests", self.digests, *extra)
        filled = {"source_revision": "a" * 40, "ci_run": RUN, "operator": "someone", "statement": "Ten boots.",
                  "medium": {"device": "USB stick", "readback_before": self.image, "readback_after": self.image},
                  "connections": {"board_receives_serial": False, "ethernet": False, "bmc_network": False, "build_host": False}}
        self.edit(path, **filled)
        self.edit(path, **parts)
        return path

    def judge(self, path: pathlib.Path, text: str, code: int = 1) -> None:
        self.expect(path, text, "--machine", self.machine, code=code)


class Session(Series):
    def test_ten_good_boots_qualify_and_a_blank_record_is_refused(self):
        folder = self.boots("ten", 10)
        self.judge(self.session(folder), "valid, qualifies", 0)
        (folder / "session.json").unlink()
        run("session", folder, "--machine", self.machine, "--firmware", "uefi", "--digests", self.digests)
        for text in ("$.operator: is empty", "$.connections.ethernet: must be boolean", "$.source_revision: is empty"):
            self.judge(folder / "session.json", text)

    def test_a_failed_series_is_valid_and_does_not_qualify(self):
        path = self.session(self.boots("nine", 10, bad=4))
        self.judge(path, "9 of 10 boots passed")
        self.judge(path, "not yet: boot-04.log: the capture timed out")
        self.assertEqual(run("check", path, "--machine", self.machine)[0], 0)

    def test_a_record_cannot_claim_more_than_its_logs(self):
        path = self.session(self.boots("nine", 10, bad=4))
        record = json.loads(path.read_text())
        record["boots"][3]["problems"] = []
        path.write_text(json.dumps(record))
        self.judge(path, "refused: boots: are not what the logs")
        path = self.session(path.parent, passed=10)
        self.judge(path, "refused: passed")
        (path.parent / "boot-02.log").write_text(boot(99))
        self.judge(path, "refused: boots: are not what the logs")

    def test_each_reason_not_to_qualify(self):
        folder = self.boots("ten", 10)
        for parts, text in (
            ({"medium": {"readback_after": None}}, "medium.readback_after"),
            ({"medium": {"readback_before": "0" * 64}}, "medium.readback_before"),
            ({"connections": {"build_host": True}}, "connections.build_host"),
            ({"connections": {"other": ["a keyboard"]}}, "connections.other: a keyboard"),
            ({"off_seconds": 8}, "off_seconds: is not the machine record's"),
        ):
            with self.subTest(text):
                self.judge(self.session(folder, **parts), f"not yet: {text}")
        self.judge(self.session(folder, digests=[{"path": "fzkml-kernel", "sha256": KERNEL}]), "is not the digest of disk.img")
        self.judge(self.session(self.boots("three", 3), "--boots", 3), "at least 10 are needed")
        self.judge(self.session(self.boots("warm", 10, off_ms=9999)), "boot-01.log: the power was off for less than 10 s")
        self.judge(self.session(self.boots("unknown", 10, off_ms=None)), "the power was off for less than 10 s")
        self.edit(self.machine, setup={"console_redirection": True})
        self.judge(self.session(folder), "machine: setup.console_redirection must be off")

    def test_the_machine_record_must_be_the_one_named(self):
        path = self.session(self.boots("ten", 10))
        self.edit(self.machine, bench={"recovery": "another"})
        self.judge(path, "refused: machine: is not")
        (self.machine.parent / "raw/meminfo.txt").write_text("")
        self.judge(path, "refused: machine record: raw/meminfo.txt")

    def test_a_photo_must_be_there(self):
        folder = self.boots("ten", 10)
        self.judge(self.session(folder, setup_photo={"path": "bench.jpg", "sha256": "0" * 64}), "refused: bench.jpg: is missing")


class Kept(Series):
    """check-all, which CI runs on evidence/lab."""

    def setUp(self):
        super().setUp()
        self.lab = self.dir / "lab"
        folder = self.lab / "lab-1/r1"
        folder.mkdir(parents=True)
        self.machine = (self.machine.parent.rename(folder / "machine")) / "machine.json"
        path = self.session(self.boots("lab/lab-1/r1/uefi-boots", 10, bad=4))
        self.folder = path.parent

    def all(self, text: str, code: int) -> None:
        got, out = run("check-all", self.lab)
        self.assertIn(text, out)
        self.assertEqual(got, code, out)

    def test_valid_records_pass_whether_or_not_they_qualify(self):
        self.all("2 lab records, 0 problems", 0)
        self.assertEqual(run("check-all", self.dir / "nothing"), (0, "0 lab records, 0 problems\n"))

    def test_each_problem(self):
        (self.lab / "stray.log").write_text("")
        self.all("stray.log: REFUSED: no record beside it", 1)
        (self.lab / "stray.log").unlink()
        self.edit(self.folder / "session.json", passed=10)
        self.all("refused: passed", 1)
        (self.folder / "session.json").write_text("{")
        self.all("session.json: REFUSED: JSONDecodeError", 1)
        (self.lab / "lab-1/r1").rename(self.lab / "lab-1/r2")
        self.all("its machine record is not in lab-1/r1/machine", 1)
        (self.lab / "lab-1/r2/machine/machine.json").unlink()
        self.all("session.json: REFUSED", 1)


class Verifier(Series):
    MEASURED = "ram 1048576 stack 8192"
    ELAPSED = "elapsed 1500 ms"

    def run_of(self, name: str, lines: list[str] = RESULTS, reference: list[str] = RESULTS, boots: int = 3) -> pathlib.Path:
        end = "\r\n".join([*lines, self.MEASURED, self.ELAPSED]) + "\r\n"
        folder = self.boots(name, boots, end=end)
        (folder / "reference.txt").write_text("".join(x + "\n" for x in reference))
        path = self.session(folder, "--boots", boots, "--reference", folder / "reference.txt")
        record = json.loads(path.read_text())
        record["verifier"]["reference_run"] = RUN
        for b in record["verifier"]["boots"]:
            b["measurements"] = [{"name": "peak_ram_bytes", "value": 1048576, "line": self.MEASURED},
                                 {"name": "peak_stack_bytes", "value": 8192, "line": self.MEASURED},
                                 *({"name": "elapsed_ms", "value": 1500, "line": self.ELAPSED} for _ in range(8))]
        path.write_text(json.dumps(record))
        return path

    def test_eight_of_eight_over_three_boots(self):
        path = self.run_of("good")
        self.assertEqual([b["matching_lines"] for b in json.loads(path.read_text())["verifier"]["boots"]], [8] * 3)
        self.judge(path, "valid, qualifies", 0)
        self.judge(self.run_of("two", boots=2), "at least 3 are needed")

    def test_the_time_to_the_first_verdict_is_needed(self):
        path = self.run_of("times")
        self.assertEqual(json.loads(path.read_text())["verifier"]["boots"][0]["first_verdict_ms"], 900)
        folder = self.boots("no-times", 3, end="\r\n".join(RESULTS) + "\r\n", arrivals=[])
        (folder / "reference.txt").write_text("".join(x + "\n" for x in RESULTS))
        path = self.session(folder, "--reference", folder / "reference.txt")
        self.edit(path, verifier={"reference_run": RUN})
        self.judge(path, "boot-01.log: no time to the first verdict")

    def test_wrong_results(self):
        swapped = [RESULTS[1], RESULTS[0], *RESULTS[2:]]
        for name, lines in (("seven", RESULTS[:7]), ("twice", [*RESULTS, RESULTS[7]]), ("swapped", swapped),
                            ("other", [*RESULTS[:7], RESULTS[7].replace("oversized", "accepted")])):
            with self.subTest(name):
                self.judge(self.run_of(name, lines), "not yet: boot-01.log: 7 of 8 result lines match")

    def test_the_reference_must_be_what_the_manifest_expects(self):
        self.judge(self.run_of("short", reference=RESULTS[:7]), "7 lines, not 8")
        code = [RESULTS[0].replace("accepted", "not-accepted"), *RESULTS[1:]]
        self.judge(self.run_of("code", reference=code), "line 1 does not give positive-001 as accepted")

    def test_measurements_come_from_the_log(self):
        path = self.run_of("good")
        good = path.read_text()
        for key, value in (("value", 104857), ("line", "ram 1048576")):
            record = json.loads(good)
            record["verifier"]["boots"][1]["measurements"][0][key] = value
            path.write_text(json.dumps(record))
            self.judge(path, "is not in the log as given")
        record = json.loads(good)
        record["verifier"]["boots"][1]["measurements"].pop()
        path.write_text(json.dumps(record))
        self.judge(path, "boot-02.log: elapsed_ms is needed 8 time(s)")
        record = json.loads(good)
        record["verifier"]["boots"][0]["matching_lines"] = 7
        path.write_text(json.dumps(record))
        self.judge(path, "refused: boot-01.log: verifier results are not what the log shows")
        record["verifier"] = None
        path.write_text(json.dumps(record))
        self.judge(path, "refused: verifier: is given for a verifier run")


if __name__ == "__main__":
    unittest.main()
