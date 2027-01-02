"""Tests for power_cuts.py. The board, its disk and the outlet are invented:
nothing here is a physical result, and nothing here switches power.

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
import shlex
import sys
import tempfile
import threading
import time
import types
import unittest
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import power_cuts  # noqa: E402
import records  # noqa: E402
from test_records import Lab  # noqa: E402

COMMENT = "https://github.com/FZKML/fzkml-os/issues/73#issuecomment-1"


def sha(key: object) -> str:
    return hashlib.sha256(str(key).encode()).hexdigest()


def line(*parts: object) -> str:
    return " ".join(["cut-test:", *map(str, parts)]) + "\r\n"


def start(found, commits=(), flying=None, point=None, prefix=0) -> bytes:
    """One start: what it found, what it committed, and what was in flight."""
    pairs = [(str(k), sha(k)) for k in found]
    text = "firmware noise\r\n" + (line("prefix", prefix, power_cuts.digest(pairs[:prefix])) if prefix else "")
    text += "".join(line("found", k, h) for k, h in pairs[prefix:]) + line("ready")
    for k in commits:
        text += line("begin", k, sha(k)) + line("point", "K1") + line("ack", k)
    if flying is not None:
        text += line("begin", flying, sha(flying)) + (line("point", point) if point else "") + "cut-test: ac"
    return text.encode()


class Judge(unittest.TestCase):
    def follow(self, *starts: bytes) -> list[list[str]]:
        judge = power_cuts.Judge()
        return [judge.start(s)["violations"] for s in starts]

    def test_right_ones(self):
        # 3 was in flight: there or not, both are right.
        self.assertEqual(self.follow(start([], [1, 2], 3, "K2"), start([1, 2, 3], [4]), start([1, 2, 3, 4])), [[], [], []])
        self.assertEqual(self.follow(start([], [1, 2], 3), start([1, 2], [3]), start([1, 2, 3], prefix=2)), [[], [], []])

    def test_what_a_start_did(self):
        judge = power_cuts.Judge()
        r = judge.start(start([], [1, 2], 3, "K2"))
        self.assertEqual(r, {"acknowledged": 2, "in_flight": True, "point": "K2", "violations": []})
        r = judge.start(start([1, 2], [3]))
        self.assertEqual(r, {"acknowledged": 1, "in_flight": False, "point": None, "violations": []})

    def test_each_violation(self):
        first = start([], [1, 2], 3)
        for second, wrong in (
            (start([1]), ["lost 2"]),
            (start([1, 2, 2]), ["duplicate 2"]),
            (start([1, 2, 9]), ["invented 9"]),
            (start([2, 1]), ["not in the order of the commits"]),
            (start([1, 2]).replace(sha(2).encode(), sha(8).encode()), ["corrupt 2"]),
            (start([1, 2]).split(b"cut-test: ready")[0], ["did not recover"]),
            (start([1, 2]) + line("ack", 2).encode(), ["unexpected line: ack 2"]),
            (start([1, 2], [2]), ["unexpected line: begin 2 " + sha(2), "unexpected line: point K1", "unexpected line: ack 2"]),
        ):
            with self.subTest(wrong):
                self.assertEqual(self.follow(first, second), [[], wrong])

    def test_a_loss_counts_once_and_a_late_one_is_seen(self):
        self.assertEqual(self.follow(start([], [1, 2]), start([1]), start([1])), [[], ["lost 2"], []])
        self.assertEqual(self.follow(start([], [1, 2]), start([1, 2]), start([2])), [[], [], ["lost 1"]])

    def test_the_prefix(self):
        first, second = start([], [1, 2, 3]), start([1, 2, 3])
        self.assertEqual(self.follow(first, second, start([1, 2, 3], prefix=2)), [[], [], []])
        # The digest is of other transactions, or of more than there were.
        self.assertIn("the oldest 2", self.follow(first, second, start([1, 9, 3], prefix=2))[2][0])
        self.assertIn("the oldest 4", self.follow(first, second, start([1, 2, 3, 4], prefix=4))[2][0])

        # Of the right ones, but fewer than it says.
        more = start([1, 2, 3], prefix=3).replace(b"prefix 3", b"prefix 4")
        self.assertIn("the oldest 4", self.follow(first, second, more)[2][0])

    def test_half_lines_are_not_heard(self):
        cut = start([], [1])[:-1]
        self.assertEqual(power_cuts.Judge().start(cut)["acknowledged"], 0)


class Plan(unittest.TestCase):
    def test_the_same_seed_gives_the_same_delays(self):
        d = power_cuts.delays("a", 500, 100, 200)
        self.assertEqual(d, power_cuts.delays("a", 500, 100, 200))
        self.assertNotEqual(d, power_cuts.delays("b", 500, 100, 200))
        self.assertEqual((min(d), max(d)), (100, 200))
        self.assertGreater(len(set(d)), 90)

    def test_confidence(self):
        self.assertIn("fewer than 1.00 %", power_cuts.least_seen(299, 0))
        self.assertIn("2 violations in 300 cuts", power_cuts.least_seen(300, 2))


class Campaign(Lab):
    def setUp(self):
        super().setUp()
        self.digests = self.dir / "digests.txt"
        self.digests.write_text(f"{sha('k')}  fzkml-kernel\n")

    def call(self, *args: object) -> tuple[int, str]:
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = power_cuts.main([str(a) for a in args])
        return code, out.getvalue()

    def campaign(self, name: str, purpose: str, cycles: int = 300, loses: int | None = None, idle: int = 0, late: int = 0) -> pathlib.Path:
        """`cycles` cuts, one new commit before each, and one in flight."""
        folder = self.dir / name
        folder.mkdir()
        self.call("plan", "--cycles", cycles, "--seed", name, "--out", folder / "plan.json")
        delays = json.loads((folder / "plan.json").read_text())["delays_ms"]
        for n in range(1, cycles + 2):
            found = [k for k in range(1, n) if k != loses]
            last = n == cycles + 1
            data = start(found, [] if last else [n], None if last or n <= idle else f"x{n}", "K3", prefix=max(0, len(found) - 2) if loses is None else 0)
            log = folder / f"cycle-{n:04}.log"
            log.write_bytes(data)
            log.with_suffix(".json").write_text(json.dumps(
                {"started_utc": "2026-01-01T00:00:00Z", "cut_ms": None if last else delays[n - 1] + late, "silent_ms": None if last else 30,
                 "log_sha256": hashlib.sha256(data).hexdigest()}))
        for health in ("before.txt", "after.txt"):
            (folder / health).write_text("healthy\n")
        self.call("record", folder, "--machine", self.machine, "--digests", self.digests, "--purpose", purpose,
                  "--firmware", "uefi", "--disk", "sda")
        path = folder / "power-cut.json"
        self.edit(path, source_revision="a" * 40, authorization={"by": "someone", "comment": COMMENT}, plan_comment=COMMENT,
                  operator="someone", statement="As planned.",
                  disk={f"health_{x}": {"path": f"{x}.txt", "sha256": hashlib.sha256(b"healthy\n").hexdigest()} for x in ("before", "after")})
        return path

    def judge(self, path: pathlib.Path, text: str, *extra: object, code: int = 1) -> None:
        got, out = self.call("check", path, "--machine", self.machine, "--qualify", *extra)
        self.assertIn(text, out)
        self.assertEqual(got, code, out)

    def test_a_campaign_with_its_control_qualifies(self):
        control = self.campaign("control", "control", 20, loses=5)
        self.judge(control, "violation: cycle-0006.log: lost 5", code=0)
        self.judge(control, "1 violations in 20 cuts", code=0)
        store = self.campaign("store", "store")
        self.judge(store, "valid, qualifies", "--control", control, code=0)
        self.judge(store, "300 cuts, 300 during a commit, 300 after K3", "--control", control, code=0)
        self.judge(store, "no control campaign")
        self.judge(store, "is not a campaign that caught a known bug", "--control", store)
        self.judge(store, "is not a campaign that caught a known bug", "--control", self.campaign("other", "store", 20, loses=5))
        self.judge(self.campaign("nothing", "control", 20), "the known bug was not caught")

    def test_a_control_on_another_disk_does_not_count(self):
        disk = {"tran": "sata", "model": "QEMU HARDDISK", "rev": "2.5+", "type": "disk"}
        self.machine = self.collect("two", lsblk_json=json.dumps({"blockdevices": [disk | {"name": n} for n in ("sda", "sdb")]}),
                                    write__cache_txt="sda: write back\nsdb: write back\n")
        control = self.campaign("control", "control", 20, loses=5)
        self.edit(control, disk={"name": "sdb"})
        self.judge(self.campaign("store", "store"), "control: ran on another disk or machine", "--control", control)

    def test_a_kept_campaign_is_judged_again(self):
        store = self.campaign("store", "store", 20)
        place = self.dir / "lab/lab-1/r1"
        place.mkdir(parents=True)
        self.machine.parent.rename(place / "machine")
        store.parent.rename(place / "store")
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(records.main(["check-all", str(self.dir / "lab")]), 0, out.getvalue())
        self.assertIn("2 lab records, 0 problems", out.getvalue())
        self.edit(place / "store/power-cut.json", acknowledged=0)
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(records.main(["check-all", str(self.dir / "lab")]), 1)

    def test_a_changed_log_is_a_violation(self):
        store = self.campaign("store", "store", 20)
        (store.parent / "cycle-0003.log").write_bytes(start([1, 2], [3], "x3", "K4"))
        self.assertEqual(power_cuts.judged(store.parent)[2]["violations"], ["the log changed after it was captured"])

    def test_reasons_not_to_qualify(self):
        control = self.campaign("control", "control", 20, loses=5)
        for name, options, text in (("few", {"cycles": 299}, "at least 300 cuts"), ("idle", {"idle": 151}, "fewer than half"),
                                    ("bad", {"loses": 7}, "1 violations"), ("late", {"late": 101}, "cycle-0001.log: cut after")):
            with self.subTest(name):
                self.judge(self.campaign(name, "store", **options), text, "--control", control)
        store = self.campaign("store", "store")
        self.edit(store, disk={"health_after": None})
        self.judge(store, "its health before and after", "--control", control)

    def test_a_record_cannot_claim_more_than_its_logs(self):
        store = self.campaign("bad", "store", 20, loses=5)
        good = store.read_text()
        cycles = json.loads(good)["cycles"]
        cycles[5]["violations"] = []
        self.edit(store, cycles=cycles, violations=0)
        self.judge(store, "refused: cycles: are not what the logs")
        store.write_text(good)
        self.edit(store, violations=0)
        self.judge(store, "refused: acknowledged, violations")
        store.write_text(good)
        self.edit(store, disk={"write_cache": "write through"})
        self.judge(store, "refused: disk: is not as in the machine record")
        store.write_text(good)
        (store.parent / "cycle-0021.log").unlink()
        (store.parent / "cycle-0021.json").unlink()
        self.judge(store, "refused: cycles")
        store.write_text(good)
        plan = store.parent / "plan.json"
        plan.write_text(plan.read_text().replace('"seed": "bad"', '"seed": "other"'))
        self.judge(store, "plan.json: does not have the recorded SHA-256")
        self.edit(store, plan={"sha256": hashlib.sha256(plan.read_bytes()).hexdigest()})
        with self.assertRaisesRegex(SystemExit, "not those of its seed"):
            self.call("check", store, "--machine", self.machine)

    def test_dropping_the_last_cycles_is_seen(self):
        store = self.campaign("short", "store", 20)
        for n in (20, 21):
            for kind in ("log", "json"):
                (store.parent / f"cycle-{n:04}.{kind}").unlink()
        cycles = json.loads(store.read_text())["cycles"][:19]
        self.edit(store, cycles=cycles, acknowledged=19)
        self.judge(store, "needs cycle-0001 to cycle-0021")


class Bench(unittest.TestCase):
    """`run` with a board that is a thread and an outlet that is a file."""

    def bench(self, tmp: pathlib.Path, dead_from: int | None = None) -> tuple[int, pathlib.Path]:
        board, port = pty.openpty()
        self.addCleanup(os.close, board)
        self.addCleanup(os.close, port)
        outlet, done, disk = tmp / "power", threading.Event(), []

        def live() -> None:
            starts = 0
            while not done.is_set():
                if not outlet.exists():
                    time.sleep(0.005)
                    continue
                starts += 1
                os.write(board, start(disk) if starts != dead_from else b"nothing\r\n")
                while outlet.exists() and not done.is_set():
                    if starts != dead_from:
                        key = len(disk) + 1
                        disk.append(key)
                        os.write(board, (line("begin", key, sha(key)) + line("ack", key)).encode())
                    time.sleep(0.01)

        thread = threading.Thread(target=live)
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(done.set)
        with contextlib.redirect_stdout(io.StringIO()):
            power_cuts.main(["plan", "--cycles", "3", "--seed", "x", "--longest-ms", "80", "--out", str(tmp / "plan.json")])
            code = power_cuts.run(types.SimpleNamespace(
                plan=tmp / "plan.json", out=tmp / "out", port=os.ttyname(port), off_seconds=0.05, boot_seconds=1,
                on=f"touch {shlex.quote(str(outlet))}", off=f"rm -f {shlex.quote(str(outlet))}", authorized_by="x", erases="sda"), quiet=0.2)
        return code, tmp / "out"

    def temporary(self) -> pathlib.Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return pathlib.Path(tmp.name)

    def test_a_campaign_from_start_to_end(self):
        code, out = self.bench(self.temporary())
        self.assertEqual(code, 0)
        cycles = power_cuts.judged(out)
        self.assertEqual([c["violations"] for c in cycles], [[]] * 4)
        self.assertEqual([c["cut_ms"] is None for c in cycles], [False] * 3 + [True])
        for c, want in zip(cycles, power_cuts.delays("x", 3, 0, 80)):
            self.assertTrue(want <= c["cut_ms"] <= want + 100, (want, c["cut_ms"]))

    def test_it_stops_when_the_board_does_not_start(self):
        code, out = self.bench(self.temporary(), dead_from=2)
        self.assertEqual(code, 1)
        self.assertEqual([c["violations"] for c in power_cuts.judged(out)], [[], ["did not recover"]])

    def test_it_does_not_start_unless_the_disk_is_named(self):
        args = ["run", *(x for n in ("plan", "port", "out", "on", "off", "authorized-by") for x in (f"--{n}", "x")),
                "--off-seconds", "1", "--erases", "sda"]
        with mock.patch("builtins.input", return_value="yes"), mock.patch.object(power_cuts, "run") as run:
            with self.assertRaisesRegex(SystemExit, "not started"):
                power_cuts.main(args)
            run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
