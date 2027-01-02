"""Tests for cluster.py and rounds.py. The nodes here are small programs that
send frames, not machines: this says nothing about FZKML OS.

Run: python3 -I -m unittest discover -s tools/multinode -p 'test_*.py'
"""

from __future__ import annotations

import collections
import contextlib
import hashlib
import io
import json
import pathlib
import socket
import struct
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import cluster  # noqa: E402
import rounds  # noqa: E402

CONFIG = json.loads((pathlib.Path(__file__).resolve().parent / "nodes.example.json").read_text())
NODES = CONFIG["nodes"]
OUTCOME, IMAGE = "0" * 63 + "1", hashlib.sha256(b"image").hexdigest()
KEYS = {n["name"]: hashlib.sha256(n["name"].encode()).hexdigest() for n in NODES}
ROLES = [r for n in NODES for r in n["roles"]]
MEASURED = "round: measured {} wall 1500 memory 4096"

# A node in 25 lines: it says who it is, sends frames, and counts what it gets.
NODE = r"""
import socket, sys, time
path, name, mac, key, roles, count = sys.argv[1:]
say = lambda *a: print(*a, end="\r\n", flush=True)
say("round: node", name, "key", key)
s = socket.socket(socket.AF_UNIX); s.connect(path); s.settimeout(0.01)
mac, got = bytes.fromhex(mac.replace(":", "")), b""
def read():
    global got
    try: got += s.recv(65536)
    except TimeoutError: pass
def send(n):
    f = b"\xff" * 6 + mac + b"\x88\xb5" + n.to_bytes(4, "big") + bytes(42)
    s.sendall(len(f).to_bytes(4, "big") + f)
for n in range(int(count)):
    send(n)
    if n == 3: say("round: proofs accepted")
    read()
end = time.monotonic() + 0.5
while time.monotonic() < end:
    read()
    if n < 1000 and time.monotonic() > end - 0.05: n = 1000; send(n)
say("round: outcome", "0" * 63 + "1")
say("round: rejected replay stale-parent")
for r in roles.split(","): say("round: measured", r, "wall 1500 memory 4096")
say("round: done")
time.sleep(30)
"""


def argv_of(node: dict, _memory: int, folder: pathlib.Path) -> list[str]:
    return [sys.executable, "-I", "-c", NODE, str(folder / node["name"]), node["name"], node["mac"], KEYS[node["name"]],
            ",".join(node["roles"]), "60"]


def frames(path: pathlib.Path) -> list[bytes]:
    data, at, out = path.read_bytes(), 24, []
    while at < len(data):
        size = struct.unpack_from("<I", data, at + 8)[0]
        out.append(data[at + 16:at + 16 + size])
        at += 16 + size
    return out


class Config(unittest.TestCase):
    def test_the_example_is_right_and_each_mistake_is_named(self):
        self.assertEqual(cluster.check_config(CONFIG), [])
        a, b, c = NODES
        for nodes, text in (([a, b], "at least three"), ([a, b, c | {"mac": a["mac"]}], "a mac of its own"),
                            ([a, b, c | {"uuid": a["uuid"]}], "a uuid of its own"), ([a, b, c | {"name": "node-a"}], "a name of its own"),
                            ([a, b, c | {"roles": ["authority"]}], "role authority is on more"), ([a, b, c | {"firmware": "x"}], "firmware"),
                            ([a, b, c | {"mac": "00:1b:21:00:00:01"}], "not a locally administered"), ([a, b, c | {"name": "../x"}], "not a name")):
            with self.subTest(text):
                self.assertIn(text, "\n".join(cluster.check_config({"nodes": nodes})))

    def test_each_machine_has_its_own_identity_and_no_way_out(self):
        for n in NODES:
            argv = cluster.command(n, 512, pathlib.Path("/x"))
            text = " ".join(argv)
            for own in (n["uuid"], n["mac"], f"path=/x/{n['name']}"):
                self.assertIn(own, text)
            self.assertIn("-nodefaults", argv)
            self.assertEqual(argv.count("-netdev"), 1)
            self.assertIn("snapshot=on", text)


class Faults(unittest.TestCase):
    """The switch alone, without processes or time."""

    def switch(self, faults: dict, seed: str = "s") -> tuple[cluster.Switch, list, list]:
        notes, out = [], []
        nowhere = type("Nowhere", (), {"add": lambda *_: None})()
        s = cluster.Switch(NODES, faults, seed, lambda at, **what: notes.append(what), nowhere, nowhere)
        for port in s.ports.values():
            port.link = type("Link", (), {"send": lambda _, data, to=port.name: out.append((to, data[4:])) or len(data)})()
        return s, notes, out

    def frame(self, source: int, number: int, to: str = "ff:ff:ff:ff:ff:ff") -> bytes:
        mac = lambda x: bytes.fromhex(x.replace(":", ""))  # noqa: E731
        return mac(to) + mac(NODES[source]["mac"]) + b"\x88\xb5" + number.to_bytes(4, "big")

    def send(self, s: cluster.Switch, frame: bytes, node: str = "node-a", now: float = 0) -> None:
        s.received(s.ports[node], len(frame).to_bytes(4, "big") + frame, now)

    def test_who_gets_a_frame(self):
        s, _, out = self.switch({})
        self.send(s, self.frame(0, 1))
        self.send(s, self.frame(0, 2, NODES[2]["mac"]))
        self.send(s, self.frame(0, 3, "52:54:00:00:86:99"))
        self.assertEqual([to for to, _ in out], ["node-b", "node-c", "node-c"])

    def test_frames_in_pieces(self):
        s, _, out = self.switch({})
        f = self.frame(0, 1)
        for byte in len(f).to_bytes(4, "big") + f:
            s.received(s.ports["node-a"], bytes([byte]), 0)
        self.assertEqual(out, [("node-b", f), ("node-c", f)])

    def test_another_nodes_address_is_refused(self):
        s, notes, out = self.switch({})
        self.send(s, self.frame(1, 1))
        self.send(s, b"short")
        self.send(s, self.frame(0, 1)[:13])
        self.assertEqual((out, [n["event"] for n in notes]), ([], ["wrong source address"] * 3))

    def test_the_seed_decides(self):
        def lost(seed: str) -> list[int]:
            s, notes, out = self.switch({"lost": 10}, seed)
            for n in range(1000):
                self.send(s, self.frame(0, n))
            self.assertEqual(len(out), 2 * (1000 - len(notes)))
            return [x["frame"] for x in notes]
        self.assertEqual(lost("a"), lost("a"))
        self.assertNotEqual(lost("a"), lost("b"))
        self.assertTrue(60 < len(lost("a")) < 140)
        self.assertNotEqual(cluster.chance("a", "lost", "node-a", 1), cluster.chance("a", "lost", "node-b", 1))
        self.assertNotEqual(cluster.chance("a", "lost", "node-a", 1), cluster.chance("a", "held", "node-a", 1))

    def test_repeated_and_held(self):
        s, notes, out = self.switch({"repeated": 100})
        self.send(s, self.frame(0, 1))
        self.assertEqual([to for to, _ in out], ["node-b", "node-c"] * 2)
        s, notes, out = self.switch({"held": 100})
        self.send(s, self.frame(0, 1))
        s.faults = {}
        self.send(s, self.frame(0, 2))
        s.tick(cluster.HOLD_MS / 1000 - 0.001)
        self.assertEqual([f[-1] for _, f in out], [2, 2])
        s.tick(cluster.HOLD_MS / 1000)
        self.assertEqual([f[-1] for _, f in out], [2, 2, 1, 1])
        self.assertEqual([n["event"] for n in notes], ["held"])

    def test_a_cut_node_neither_sends_nor_receives(self):
        s, _, out = self.switch({})
        s.ports["node-c"].up = False
        self.send(s, self.frame(0, 1))
        self.send(s, self.frame(2, 1), "node-c")
        self.assertEqual([to for to, _ in out], ["node-b"])


    def test_a_node_that_does_not_read_gets_whole_frames_and_holds_up_nobody(self):
        s, notes, _ = self.switch({})
        ours, theirs = socket.socketpair()
        self.addCleanup(ours.close)
        self.addCleanup(theirs.close)
        s.connect(s.ports["node-c"], ours)
        began = time.monotonic()
        sent = 0
        while not notes:  # until nothing more fits
            self.send(s, self.frame(0, sent) + bytes(60000))
            sent += 1
        self.assertLess(time.monotonic() - began, 1)
        self.assertEqual((notes[0]["node"], notes[0]["event"]), ("node-c", "not delivered: does not receive"))
        theirs.setblocking(False)
        got, again = b"", 0
        while again < 3:
            try:
                got += theirs.recv(65536)
            except BlockingIOError:
                self.send(s, self.frame(0, sent + again) + bytes(60000))
                again += 1
        with contextlib.suppress(BlockingIOError):
            while True:
                got += theirs.recv(65536)
        numbers = []
        while got:
            size, got = int.from_bytes(got[:4], "big"), got[4:]
            self.assertEqual(size, 60018)
            self.assertGreaterEqual(len(got), size, "a frame was cut off")
            numbers.append(int.from_bytes(got[14:18], "big"))
            got = got[size:]
        # The one that did not fit is gone; those before and after it are whole.
        self.assertEqual(numbers, [*range(sent - 1), sent, sent + 1, sent + 2])


class Round(unittest.TestCase):
    """A whole record, with every scenario run once for all tests."""

    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.tmp.cleanup)
        cls.dir = pathlib.Path(cls.tmp.name)
        (cls.dir / "disk.img").write_bytes(b"image")
        config = CONFIG | {"fault_seconds": 0.2, "nodes": [n | {"disk": str(cls.dir / "disk.img")} for n in NODES]}
        cls.counts, scenarios, results = {}, [], []
        for name in cluster.SCENARIOS:
            cls.counts[name] = cluster.run(config, name, "seed", cls.dir / name, 20, argv_of)
            (cls.dir / name / "receipt.json").write_text(name)
            output = cls.dir / f"{name}.verified"
            output.write_text("verified\n")
            files = sorted((cls.dir / name).iterdir())
            scenarios.append({"scenario": name, "receipt": f"{name}/receipt.json",
                              "files": [{"path": f"{name}/{f.name}", "sha256": cluster.digest(str(f))} for f in files]})
            results.append({"scenario": name, "receipt_sha256": hashlib.sha256(name.encode()).hexdigest(), "exit": 0,
                            "output": {"path": output.name, "sha256": cluster.digest(str(output))}})
        cls.record = {
            "record": "multi-node-round", "version": 1, "source_revision": "a" * 40, "operator": "someone", "statement": "A test.",
            "deviations": [], "roles": ROLES,
            "nodes": [{"name": n["name"], "kind": "qemu", "host": "lab-host", "node_key": KEYS[n["name"]], "image_sha256": IMAGE,
                       "roles": n["roles"], "private_keys": [f"{r} signing key" for r in n["roles"]],
                       "inputs": [f"{r} input" for r in n["roles"]]} for n in NODES],
            "baseline": {"run": "https://github.com/FZKML/fzkml-os/actions/runs/1", "outcome": OUTCOME,
                         "rejections": [{"mutation": "replay", "code": "stale-parent"}]},
            "scenarios": scenarios,
            "receipt_check": {"host": "another-host", "verifier_revision": "b" * 40, "verifier_sha256": "c" * 64, "results": results},
            "measurements": [{"scenario": "baseline", "role": r, "wall_ms": 1500, "peak_memory_bytes": 4096, "line": MEASURED.format(r)}
                             for r in ROLES]}

    def restore(self) -> None:
        """Set by `rewritten`."""

    def judge(self, text: str, code: int = 1, change=lambda r: None) -> None:
        record = json.loads(json.dumps(self.record))
        change(record)
        path = self.dir / "round.json"
        path.write_text(json.dumps(record))
        with contextlib.redirect_stdout(io.StringIO()) as out:
            got = rounds.main(["check", str(path), "--qualify"])
        self.restore()
        self.assertIn(text, out.getvalue())
        self.assertEqual(got, code, out.getvalue())

    def test_all_scenarios_qualify(self):
        self.judge("3 nodes (qemu), qualifies", 0)

    def test_the_faults_happened_and_the_captures_agree(self):
        for name, counts in self.counts.items():
            sent, got = frames(self.dir / name / "sent.pcap"), frames(self.dir / name / "delivered.pcap")
            starts = 4 if name == "authority-restart" else 3
            self.assertEqual(counts["started"], starts, name)
            if name != "authority-restart":  # that one sends again
                self.assertEqual(len(sent), 183, name)
                kept = 183 - counts.get("cut off", 0) - counts.get("lost", 0) + counts.get("repeated", 0)
                self.assertEqual(len(got) + sum(n for e, n in counts.items() if e.startswith("not delivered")), 2 * kept, name)
        self.assertGreater(self.counts["dropped-recipient"]["cut off"], 0)
        timeline = [json.loads(x) for x in (self.dir / "dropped-recipient/timeline.jsonl").read_text().splitlines()]
        down = next(n for n, x in enumerate(timeline) if x.get("event") == "link down")
        self.assertIn(("node-c", "round: proofs accepted"), [(x["node"], x.get("line")) for x in timeline[:down]])
        late = [f for f in frames(self.dir / "dropped-recipient/delivered.pcap") if f[14:18] == (1000).to_bytes(4, "big")]
        self.assertEqual(len(late), 6)  # the last frame of each comes after the link is up again
        order = [f for f in frames(self.dir / "reordering/delivered.pcap") if f[6:12].hex(":") == NODES[0]["mac"]]
        numbers = list(collections.OrderedDict.fromkeys(int.from_bytes(f[14:18], "big") for f in order))
        self.assertNotEqual(numbers, sorted(numbers))

    def test_reasons_not_to_qualify(self):
        def node(n, **k):
            return lambda r: r["nodes"][n].update(k)
        for text, change in (
            ("private_keys: x is on more than one node", lambda r: [n.update(private_keys=["x"]) for n in r["nodes"]]),
            ("inputs: x is on more than one node", lambda r: [n.update(inputs=["x"]) for n in r["nodes"]]),
            ("two nodes have the same node key", node(1, node_key=KEYS["node-a"])),
            ("node-b did not give its recorded node key", node(1, node_key="0" * 64)),
            ("role auditor is on no node", lambda r: r["roles"].append("auditor")),
            ("scenario loss is missing", lambda r: r.update(scenarios=[s for s in r["scenarios"] if s["scenario"] != "loss"])),
            ("not the baseline's", lambda r: r["baseline"].update(outcome="0" * 64)),
            ("not rejected as in the baseline", lambda r: r["baseline"]["rejections"].append({"mutation": "a", "code": "b"})),
            ("another-host also ran a node", node(2, host="another-host")),
            ("loss: its receipt was not verified once", lambda r: r["receipt_check"]["results"][1].update(exit=3)),
            ("baseline: its receipt was not verified once", lambda r: r["receipt_check"]["results"].pop(0)),
            ("none for authority in the baseline", lambda r: r["measurements"].pop(0)),
        ):
            with self.subTest(text):
                self.judge("not yet: ", 1, change)
                self.judge(text, 1, change)

    def test_what_is_refused(self):
        for text, change in (
            ("needs at least 3 items", lambda r: r["nodes"].pop()),
            ("a scenario is there twice", lambda r: r["scenarios"].append(r["scenarios"][0])),
            ("node-a did not run as the record says", lambda r: r["nodes"][0].update(image_sha256="0" * 64)),
            ("node-a did not run as the record says", lambda r: r["nodes"][0].update(roles=[])),
            ("run.json is of another scenario", lambda r: r["scenarios"][1].update(scenario="duplicates")),
            ("its receipt is not among its files", lambda r: r["scenarios"][0].update(receipt="x")),
            ("no node-a.log", lambda r: r["scenarios"][0].update(files=[f for f in r["scenarios"][0]["files"] if "node-a" not in f["path"]])),
            ("is not in a log as given", lambda r: r["measurements"][0].update(wall_ms=150)),
            ("is not in a log as given", lambda r: r["measurements"][0].update(line="wall 1500 memory 4096")),
            ("run.json is of another scenario", lambda r: (r["scenarios"].pop(), r["scenarios"][0].update(scenario="stale-epoch"))),
            ("does not have the recorded SHA-256", lambda r: r["receipt_check"]["results"][0]["output"].update(sha256="0" * 64)),
        ):
            with self.subTest(text):
                self.judge(text, 1, change)
                self.judge("REFUSED", 1, change)

    def rewritten(self, file: str, text: bytes):
        """Change a file and its digest, as a forger would."""
        path = self.dir / file
        old = path.read_bytes()
        path.write_bytes(text)
        self.restore = lambda: path.write_bytes(old)

        def change(r):
            for s in r["scenarios"]:
                for f in s["files"]:
                    if f["path"] == file:
                        f["sha256"] = hashlib.sha256(text).hexdigest()
        return change

    def test_files_that_do_not_agree(self):
        log = (self.dir / "loss/node-b.log").read_bytes()
        self.judge("loss: node-b.log is not what the timeline says", change=self.rewritten("loss/node-b.log", log + b"round: extra\n"))
        capture = (self.dir / "loss/sent.pcap").read_bytes()
        self.judge("loss: sent.pcap is empty or cut off", change=self.rewritten("loss/sent.pcap", capture[:-1]))
        timeline = (self.dir / "loss/timeline.jsonl").read_bytes().splitlines(keepends=True)
        quiet = [x for x in timeline if b'"lost"' not in x]
        self.judge("loss: nothing was lost", change=self.rewritten("loss/timeline.jsonl", b"".join(quiet)))
        self.judge("loss: the timeline goes backwards", change=self.rewritten("loss/timeline.jsonl", b"".join([*timeline[1:], timeline[0]])))
        event = b'{"ms": 99999999, "node": "node-a", "event": "wrong source address", "frame": 1}\n'
        self.judge("loss: a node used another node's address", change=self.rewritten("loss/timeline.jsonl", b"".join([*timeline, event])))
        ran = json.loads((self.dir / "loss/run.json").read_text())
        ran["config"]["nodes"].pop()
        self.judge("loss: another number of nodes ran", change=self.rewritten("loss/run.json", json.dumps(ran).encode()))
        path = self.dir / "loss/node-b.log"
        kept, short = path.read_bytes(), log.replace(b"round: done\r\n", b"")
        path.write_bytes(short)
        timed = self.rewritten("loss/timeline.jsonl", b"".join(x for x in timeline if not (b"node-b" in x and b"round: done" in x)))

        def both(r):
            timed(r)
            next(f for f in r["scenarios"][1]["files"] if f["path"] == "loss/node-b.log")["sha256"] = hashlib.sha256(short).hexdigest()
        self.judge("loss: node-b did not finish", change=both)
        path.write_bytes(kept)
        restart = (self.dir / "authority-restart/timeline.jsonl").read_bytes().splitlines(keepends=True)
        once = [x for n, x in enumerate(restart) if b'"started"' not in x or n < 3]
        self.judge("no node started a second time", change=self.rewritten("authority-restart/timeline.jsonl", b"".join(once)))

    def test_verify_keeps_what_the_verifier_said(self):
        program = self.dir / "verifier"
        program.write_text('#!/bin/sh\necho "$1 $2"; exit 3\n')
        program.chmod(0o755)
        with contextlib.redirect_stdout(io.StringIO()) as out:
            code = rounds.main(["verify", str(self.dir / "loss/receipt.json"), "--verifier", str(program), "--out", str(self.dir / "said")])
        said = json.loads(out.getvalue())
        self.assertEqual((code, said["exit"]), (3, 3))
        self.assertEqual(said["receipt_sha256"], hashlib.sha256(b"loss").hexdigest())
        self.assertIn("receipt ", (self.dir / "said").read_text())


if __name__ == "__main__":
    unittest.main()
