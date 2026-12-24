#!/usr/bin/env python3
"""Plan, run and judge power cuts during commits on a lab machine
(KOS-411; docs/hardware/power-cut.md).

    power_cuts.py plan --cycles N --seed TEXT [--shortest-ms A] [--longest-ms B] --out FILE
    power_cuts.py run --plan FILE --port DEV --out DIR --off-seconds N
        --on COMMAND --off COMMAND --authorized-by NAME --erases DISK
    power_cuts.py record DIR --machine FILE --digests FILE --purpose control|store
        --firmware uefi|legacy-bios --disk NAME
    power_cuts.py check FILE --machine FILE [--control FILE] [--qualify]

plan fixes the number of cycles and the moment of each cut. Publish its SHA-256
before the first cut; it cannot change afterwards.

run DESTROYS what is on the test disk and switches mains power through the two
commands. It is for the operator at the bench, with the maintainer's
authorization, and never for CI. It stops at the first start that does not
become ready. It repeats nothing.

record and check read only the logs. What they expect on the serial port, one
line each, from the test program (which does not exist yet, KOS-408):

    cut-test: prefix COUNT SHA256   the oldest COUNT transactions, as a digest
                                    of "KEY SHA256\\n" for each
    cut-test: found KEY SHA256      each later one, oldest first
    cut-test: ready                 recovery is over
    cut-test: begin KEY SHA256      sent completely before the first write
    cut-test: point NAME            a fault point, K1 to K6
    cut-test: ack KEY               after the commit returned
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import pathlib
import re
import select
import shlex
import subprocess
import sys
import termios
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import cold_boots  # noqa: E402
import records  # noqa: E402

LEAST_CYCLES = 300  # what qualifies; see docs/hardware/power-cut.md
SCHEMA = records.ROOT / "schemas/lab-power-cut-v1.json"


# --- the plan ----------------------------------------------------------------


def delays(seed: str, cycles: int, shortest: int, longest: int) -> list[int]:
    """The same everywhere: each delay is a hash of the seed and its number."""
    return [shortest + int.from_bytes(hashlib.sha256(f"{seed}:{n}".encode()).digest()[:8], "big") % (longest - shortest + 1)
            for n in range(1, cycles + 1)]


def make_plan(args: argparse.Namespace) -> int:
    if not 1 <= args.cycles <= 9998 or not 0 <= args.shortest_ms < args.longest_ms:
        sys.exit("needs 1 to 9998 cycles, and a shortest delay below the longest")
    plan = {"cycles": args.cycles, "seed": args.seed, "shortest_ms": args.shortest_ms, "longest_ms": args.longest_ms,
            "delays_ms": delays(args.seed, args.cycles, args.shortest_ms, args.longest_ms)}
    path = pathlib.Path(args.out)
    with open(path, "x", encoding="utf-8") as f:
        f.write(json.dumps(plan) + "\n")
    print(f"{records.sha256(path)}  {path.name}\npublish this line before the first cut")
    return 0


def read_plan(path: pathlib.Path) -> dict:
    plan = json.loads(path.read_text(encoding="utf-8"))
    if plan["delays_ms"] != delays(plan["seed"], plan["cycles"], plan["shortest_ms"], plan["longest_ms"]):
        sys.exit(f"{path}: the delays are not those of its seed")
    return plan


# --- the judge ---------------------------------------------------------------


def said(data: bytes) -> list[list[str]]:
    """The test program's complete lines. A cut can end one in the middle."""
    whole = data[: data.rfind(b"\n") + 1]
    return [line.split()[1:] for line in cold_boots.lines_of(whole) if line.startswith("cut-test: ")]


def digest(found: list[tuple[str, str]]) -> str:
    return hashlib.sha256("".join(f"{k} {h}\n" for k, h in found).encode()).hexdigest()


class Judge:
    """Follows a disk through all starts, in order."""

    def __init__(self) -> None:
        self.settled: dict[str, str] = {}  # what the last start found, oldest first
        self.begun: dict[str, str] = {}  # since then
        self.acked: list[str] = []

    def start(self, data: bytes) -> dict:
        lines = said(data)
        ready = next((i for i, x in enumerate(lines) if x == ["ready"]), None)
        wrong = self.recovered(lines[:ready]) if ready is not None else ["did not recover"]
        acknowledged, current, point = 0, None, None
        for x in lines[ready + 1:] if ready is not None else []:
            match x:
                case ["begin", key, h] if current is None and key not in self.settled and key not in self.begun:
                    self.begun[key], current, point = h, key, None
                case ["point", name] if current is not None:
                    point = name
                case ["ack", key] if key == current:
                    self.acked.append(key)
                    acknowledged, current, point = acknowledged + 1, None, None
                case _:
                    wrong.append(f"unexpected line: {' '.join(x)}")
        return {"acknowledged": acknowledged, "in_flight": current is not None, "point": point, "violations": wrong}

    def recovered(self, lines: list[list[str]]) -> list[str]:
        wrong: list[str] = []
        found: list[tuple[str, str]] = []
        for n, x in enumerate(lines):
            match x:
                case ["prefix", count, h] if n == 0 and count.isdigit():
                    found = list(self.settled.items())[: int(count)]
                    if len(found) != int(count) or digest(found) != h:
                        wrong.append(f"the oldest {count} transactions are not what they were")
                case ["found", key, h]:
                    found.append((key, h))
                case _:
                    wrong.append(f"unexpected line: {' '.join(x)}")
        known = self.settled | self.begun
        place = {key: n for n, key in enumerate(known)}
        kept: dict[str, str] = {}
        places = []
        for key, h in found:
            if key in kept:
                wrong.append(f"duplicate {key}")
                continue
            # The next start is judged by this one, so that one fault counts once.
            kept[key] = h
            if key not in known:
                wrong.append(f"invented {key}")
                continue
            places.append(place[key])
            if known[key] != h:
                wrong.append(f"corrupt {key}")
        wrong += [f"lost {k}" for k in [*self.settled, *self.acked] if k not in kept]
        if places != sorted(places):
            wrong.append("not in the order of the commits")
        self.settled, self.begun, self.acked = kept, {}, []
        return wrong


def judged(folder: pathlib.Path) -> list[dict]:
    judge, out = Judge(), []
    for log in sorted(folder.glob("cycle-*.log")):
        data = log.read_bytes()
        meta = json.loads(log.with_suffix(".json").read_text(encoding="utf-8"))
        result = judge.start(data)
        if meta["log_sha256"] != hashlib.sha256(data).hexdigest():
            result["violations"].append("the log changed after it was captured")
        out.append({"log": {"path": log.name, "sha256": hashlib.sha256(data).hexdigest()},
                    **{k: meta[k] for k in ("started_utc", "cut_ms", "silent_ms")}, **result})
    return out


def least_seen(cycles: int, violations: int) -> str:
    if violations:
        return f"{violations} violations in {cycles} cuts"
    # The rate at which `cycles` cuts would all pass with a chance of 5 %.
    return f"no violation in {cycles} cuts: with 95 % confidence, fewer than {100 * (1 - 0.05 ** (1 / cycles)):.2f} % of such cuts cause one"


# --- the campaign ------------------------------------------------------------


def listen(fd: int, seconds: float, until: str | None = None, quiet: float | None = None) -> tuple[bytes, float]:
    """Read for `seconds`, or until a line `until`, or until nothing came for
    `quiet`. Returns the bytes and when the last one came."""
    data, last, deadline = b"", time.monotonic(), time.monotonic() + seconds
    while (left := deadline - time.monotonic()) > 0:
        if select.select([fd], [], [], min(left, 0.02))[0]:
            try:
                data += os.read(fd, 4096)
                last = time.monotonic()
            except BlockingIOError:
                pass
        if until and until in cold_boots.lines_of(data[: data.rfind(b"\n") + 1]):
            break
        if quiet and time.monotonic() - last > quiet:
            break
    return data, last


def run(args: argparse.Namespace, quiet: float = 2) -> int:
    plan, out = read_plan(pathlib.Path(args.plan)), pathlib.Path(args.out)
    out.mkdir(parents=True)  # a campaign starts once
    (out / "plan.json").write_bytes(pathlib.Path(args.plan).read_bytes())

    def switch(command: str) -> None:
        subprocess.run(shlex.split(command), check=True, timeout=30)

    fd = cold_boots.open_port(args.port)
    try:
        for n in range(1, plan["cycles"] + 2):  # the last start is only read
            switch(args.off)
            time.sleep(args.off_seconds)
            termios.tcflush(fd, termios.TCIFLUSH)
            started = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
            switch(args.on)
            data, _ = listen(fd, args.boot_seconds, until="cut-test: ready")
            ready, cut_ms, silent_ms = "cut-test: ready" in cold_boots.lines_of(data), None, None
            if ready and n <= plan["cycles"]:
                t0 = time.monotonic()
                data += listen(fd, plan["delays_ms"][n - 1] / 1000)[0]
                cut = time.monotonic()
                switch(args.off)
                rest, last = listen(fd, 30, quiet=quiet)
                data += rest
                cut_ms, silent_ms = int((cut - t0) * 1000), max(0, int((last - cut) * 1000)) if rest else 0
            log = out / f"cycle-{n:04}.log"
            log.write_bytes(data)
            log.with_suffix(".json").write_text(json.dumps(
                {"started_utc": started, "cut_ms": cut_ms, "silent_ms": silent_ms, "off_seconds": args.off_seconds,
                 "authorized_by": args.authorized_by, "erases": args.erases,
                 "log_sha256": hashlib.sha256(data).hexdigest()}) + "\n", encoding="utf-8")
            print(f"{log.name}: {len(data)} bytes, " + (f"cut after {cut_ms} ms" if cut_ms is not None else "read" if ready else "NOT READY"))
            if not ready:
                print("the machine did not become ready: the campaign ends here and is kept as it is")
                return 1
    finally:
        os.close(fd)
    return 0


# --- the record --------------------------------------------------------------


def blank(args: argparse.Namespace) -> dict:
    folder, machine = pathlib.Path(args.path), json.loads(pathlib.Path(args.machine).read_text(encoding="utf-8"))
    disks = {d["name"]: d for d in machine["disks"]}
    if args.disk not in disks:
        sys.exit(f"the machine record has no disk {args.disk}")
    text = pathlib.Path(args.digests).read_text(encoding="utf-8")
    cycles = judged(folder)
    return {"record": "power-cut", "version": 1, "purpose": args.purpose,
            "machine": {"machine_id": machine["machine_id"], "revision": machine["revision"],
                        "firmware_version": machine["firmware"]["version"], "record_sha256": records.sha256(pathlib.Path(args.machine))},
            "firmware_path": args.firmware, "source_revision": "",
            "digests": [{"path": n, "sha256": h} for h, n in re.findall(r"^([0-9a-f]{64})  (\S+)$", text, re.M)],
            "authorization": {"by": "", "comment": ""},
            "plan": {"path": "plan.json", "sha256": records.sha256(folder / "plan.json")}, "plan_comment": "",
            "disk": {"name": args.disk, "write_cache": disks[args.disk]["write_cache"], "health_before": None, "health_after": None},
            "fixture": machine["bench"]["power_fixture"], "operator": "", "statement": "", "deviations": [], "cycles": cycles,
            "acknowledged": sum(c["acknowledged"] for c in cycles), "violations": sum(len(c["violations"]) for c in cycles)}


def judge_record(path: pathlib.Path, machine: pathlib.Path) -> tuple[dict, list[str], list[str]]:
    """The record, what is false in it, and why it does not qualify by itself."""
    r, folder, gaps = json.loads(path.read_text(encoding="utf-8")), path.parent, []
    wrong = records.mismatches(r, json.loads(SCHEMA.read_text(encoding="utf-8")))
    m = json.loads(machine.read_text(encoding="utf-8"))
    wrong += [f"machine record: {x}" for x in records.mismatches(m, records.schema_of("machine")) or records.machine_wrong(m, machine.parent)]
    if wrong:
        return r, wrong, gaps
    health = [h for h in (r["disk"]["health_before"], r["disk"]["health_after"]) if h]
    if bad := records.files_wrong(folder, [r["plan"], *health]):
        return r, bad, gaps
    for h in health:
        wrong += [f"{h['path']}: holds {x}" for x in records.private((folder / h["path"]).read_text(encoding="utf-8", errors="replace"))]
    if r["machine"] != {"machine_id": m["machine_id"], "revision": m["revision"],
                        "firmware_version": m["firmware"]["version"], "record_sha256": records.sha256(machine)}:
        wrong.append(f"machine: is not {machine}")
    if {"name": r["disk"]["name"], "write_cache": r["disk"]["write_cache"]} not in [
            {"name": d["name"], "write_cache": d["write_cache"]} for d in m["disks"]]:
        wrong.append("disk: is not as in the machine record")
    cycles, plan = judged(folder), read_plan(folder / r["plan"]["path"])
    if cycles != r["cycles"]:
        wrong.append("cycles: are not what the logs beside the record show")
    if r["acknowledged"] != sum(c["acknowledged"] for c in cycles) or r["violations"] != sum(len(c["violations"]) for c in cycles):
        wrong.append("acknowledged, violations: are not the sums over the cycles")

    gaps += [f"machine: {x}" for x in records.machine_gaps(m, r["firmware_path"])]
    if [c["log"]["path"] for c in cycles] != [f"cycle-{n:04}.log" for n in range(1, plan["cycles"] + 2)]:
        gaps.append(f"needs cycle-0001 to cycle-{plan['cycles'] + 1:04}, one for each planned cut and a last start; has {len(cycles)}")
    for c, want in zip(cycles, plan["delays_ms"]):
        if c["cut_ms"] is None or not want <= c["cut_ms"] <= want + 100:
            gaps.append(f"{c['log']['path']}: cut after {c['cut_ms']} ms, planned {want}")
    if not health[1:]:
        gaps.append("disk: its health before and after is needed")
    return r, wrong, gaps


def check(args: argparse.Namespace) -> int:
    path = pathlib.Path(args.path)
    r, wrong, gaps = judge_record(path, pathlib.Path(args.machine))
    if not wrong:
        cuts = [c for c in r["cycles"] if c["cut_ms"] is not None]
        busy = sum(c["in_flight"] for c in cuts)
        points: dict[str, int] = {}
        for c in cuts:
            if c["point"]:
                points[c["point"]] = points.get(c["point"], 0) + 1
        for c in r["cycles"]:
            for v in c["violations"]:
                print(f"violation: {c['log']['path']}: {v}")
        print(f"{len(cuts)} cuts, {busy} during a commit" + "".join(f", {n} after {p}" for p, n in sorted(points.items())))
        print(f"{r['acknowledged']} commits acknowledged; disk cache: {r['disk']['write_cache']}")
        if cuts:
            print(least_seen(len(cuts), r["violations"]))
        if r["purpose"] == "control":
            if not r["violations"]:
                gaps.append("the known bug was not caught")
        else:
            if len(cuts) < LEAST_CYCLES:
                gaps.append(f"at least {LEAST_CYCLES} cuts are needed")
            if 2 * busy < len(cuts):
                gaps.append("fewer than half of the cuts came during a commit")
            if r["violations"]:
                gaps.append(f"{r['violations']} violations")
            if not args.control:
                gaps.append("no control campaign: --control FILE")
            else:
                c, bad, its_gaps = judge_record(pathlib.Path(args.control), pathlib.Path(args.machine))
                wrong += [f"control: {x}" for x in bad]
                gaps += [f"control: {x}" for x in its_gaps]
                if c.get("purpose") != "control" or not c.get("violations"):
                    gaps.append("control: is not a campaign that caught a known bug")
                elif (c["disk"]["name"], c["machine"]) != (r["disk"]["name"], r["machine"]):
                    gaps.append("control: ran on another disk or machine")
    for x in wrong:
        print(f"refused: {x}")
    if wrong:
        print(f"{path}: REFUSED")
        return 1
    for x in gaps:
        print(f"not yet: {x}")
    print(f"{path}: valid, " + ("qualifies" if not gaps else f"does not qualify ({len(gaps)} reasons)"))
    return 1 if gaps and args.qualify else 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("plan")
    p.add_argument("--cycles", type=int, required=True)
    p.add_argument("--seed", required=True)
    p.add_argument("--shortest-ms", type=int, default=0)
    p.add_argument("--longest-ms", type=int, default=3000)
    p.add_argument("--out", required=True)
    r = sub.add_parser("run")
    for name in ("plan", "port", "out", "on", "off", "authorized-by", "erases"):
        r.add_argument(f"--{name}", required=True)
    r.add_argument("--off-seconds", type=float, required=True)
    r.add_argument("--boot-seconds", type=float, default=300)
    k = sub.add_parser("record")
    k.add_argument("path")
    for name in ("machine", "digests", "disk"):
        k.add_argument(f"--{name}", required=True)
    k.add_argument("--purpose", required=True, choices=("control", "store"))
    k.add_argument("--firmware", required=True, choices=sorted(cold_boots.PATHS))
    c = sub.add_parser("check")
    c.add_argument("path")
    c.add_argument("--machine", required=True)
    c.add_argument("--control")
    c.add_argument("--qualify", action="store_true")
    args = parser.parse_args(argv)
    if args.command == "plan":
        return make_plan(args)
    if args.command == "run":
        typed = input(f"This erases {args.erases} and cuts mains power many times. Type the disk's name to go on: ")
        if typed != args.erases:
            sys.exit("not started")
        return run(args)
    if args.command == "record":
        path = pathlib.Path(args.path, "power-cut.json")
        with open(path, "x", encoding="utf-8") as f:
            f.write(json.dumps(blank(args), indent=2) + "\n")
        print(f"wrote {path}; fill in what is empty, then check it")
        return 0
    return check(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
