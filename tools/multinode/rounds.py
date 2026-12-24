#!/usr/bin/env python3
"""Check the record of a multi-node round (KOS-511; docs/multi-node.md).

    rounds.py check RECORD [--qualify]
    rounds.py verify RECEIPT --verifier PROGRAM --out FILE

check refuses a record that does not match schemas/multi-node-round-v1.json or
the files beside it, and says what is missing for the acceptance test: the
outcomes and the rejections of the baseline under every fault scenario, faults
that really happened, and receipts verified on an independent host.

verify runs on that host. It needs the receipt and the hosted verifier only, and
keeps what it printed.

The nodes' logs have to say, one line each (proposed; no node runs a round yet):

    round: node NAME key HEX        the node's public key, at every start
    round: outcome SHA256           the canonical outcome
    round: rejected MUTATION CODE   for each mutation tried
    round: done
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import struct
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "hardware")]
import cluster  # noqa: E402
import records  # noqa: E402

SCHEMA = records.ROOT / "schemas/multi-node-round-v1.json"
# What the timeline must show for a scenario to have happened.
HAPPENED = {"baseline": [], "loss": ["lost"], "duplicates": ["repeated"], "reordering": ["held"],
            "dropped-recipient": ["link down", "link up"], "authority-restart": ["stopped"], "stale-epoch": []}


def frames(path: pathlib.Path) -> int:
    """How many frames a capture holds; -1 if it is not a whole one."""
    data, at, count = path.read_bytes(), 24, 0
    while at < len(data):
        if at + 16 > len(data):
            return -1
        at += 16 + struct.unpack_from("<I", data, at + 8)[0]
        count += 1
    return count if at == len(data) else -1


def scenario_wrong(s: dict, r: dict, folder: pathlib.Path) -> tuple[list[str], list[str]]:
    """What is false for one scenario, and why it does not qualify."""
    name, files = s["scenario"], {pathlib.PurePosixPath(f["path"]).name: folder / f["path"] for f in s["files"]}
    nodes = {n["name"]: n for n in r["nodes"]}
    wanted = {"timeline.jsonl", "sent.pcap", "delivered.pcap", "run.json", *(f"{n}.log" for n in nodes)}
    if missing := wanted - set(files):
        return [f"{name}: no {', '.join(sorted(missing))}"], []
    wrong, gaps = [], []
    if s["receipt"] not in [f["path"] for f in s["files"]]:
        wrong.append(f"{name}: its receipt is not among its files")
    ran = json.loads(files["run.json"].read_text(encoding="utf-8"))
    timeline = [json.loads(x) for x in files["timeline.jsonl"].read_text(encoding="utf-8").splitlines()]
    if ran["scenario"] != name or ran["faults"] != cluster.SCENARIOS.get(name):
        wrong.append(f"{name}: run.json is of another scenario")
    if [x["ms"] for x in timeline] != sorted(x["ms"] for x in timeline):
        wrong.append(f"{name}: the timeline goes backwards")
    for c in ran["config"]["nodes"]:
        n = nodes.get(c["name"])
        if not n or n["roles"] != c["roles"] or n["image_sha256"] != ran["images"][c["name"]]:
            wrong.append(f"{name}: {c['name']} did not run as the record says")
    if len(ran["config"]["nodes"]) != len(nodes):
        wrong.append(f"{name}: another number of nodes ran")
    for capture in ("sent.pcap", "delivered.pcap"):
        if frames(files[capture]) < 1:
            wrong.append(f"{name}: {capture} is empty or cut off")
    outcomes, rejected = set(), set()
    for n in nodes:
        lines = [x["line"] for x in timeline if x.get("node") == n and "line" in x]
        whole = files[f"{n}.log"].read_bytes().rsplit(b"\n", 1)[0].split(b"\n")
        if lines != [x.decode("utf-8", "replace").strip() for x in whole]:
            wrong.append(f"{name}: {n}.log is not what the timeline says")
        text = "\n".join(lines)
        keys = set(re.findall(r"^round: node (\S+) key ([0-9a-f]+)$", text, re.M))
        if keys != {(n, nodes[n]["node_key"])}:
            gaps.append(f"{name}: {n} did not give its recorded node key, and no other")
        outcomes |= set(re.findall(r"^round: outcome (\S+)$", text, re.M))
        rejected |= set(re.findall(r"^round: rejected (\S+) (\S+)$", text, re.M))
        if "round: done" not in lines:
            gaps.append(f"{name}: {n} did not finish")
    if outcomes != {r["baseline"]["outcome"]}:
        gaps.append(f"{name}: outcome {sorted(outcomes)}, not the baseline's")
    if rejected != {(x["mutation"], x["code"]) for x in r["baseline"]["rejections"]}:
        gaps.append(f"{name}: the mutations were not rejected as in the baseline")
    events = [x.get("event") for x in timeline]
    gaps += [f"{name}: nothing was {e}" for e in HAPPENED.get(name, []) if e not in events]
    if name == "authority-restart" and events.count("started") != len(nodes) + 1:
        gaps.append(f"{name}: no node started a second time")
    if "wrong source address" in events:
        gaps.append(f"{name}: a node used another node's address")
    return wrong, gaps


def round_wrong(r: dict, folder: pathlib.Path) -> tuple[list[str], list[str]]:
    wrong, gaps = [], []
    for s in r["scenarios"]:
        wrong += [f"{s['scenario']}: {x}" for x in records.files_wrong(folder, s["files"])]
    check = r["receipt_check"]
    wrong += records.files_wrong(folder, [x["output"] for x in check["results"]])
    if wrong:
        return wrong, gaps
    for what, key in (("name", "name"), ("node key", "node_key")):
        values = [n[key] for n in r["nodes"]]
        if len(set(values)) != len(values):
            gaps.append(f"two nodes have the same {what}")
    for what in ("roles", "private_keys", "inputs"):
        held = [x for n in r["nodes"] for x in n[what]]
        gaps += [f"{what}: {x} is on more than one node" for x in sorted({x for x in held if held.count(x) > 1})]
    held = {x for n in r["nodes"] for x in n["roles"]}
    gaps += [f"role {x} is on no node" for x in r["roles"] if x not in held]
    names = [s["scenario"] for s in r["scenarios"]]
    gaps += [f"scenario {x} is missing" for x in cluster.SCENARIOS if x not in names]
    if len(set(names)) != len(names):
        wrong.append("a scenario is there twice")
    for s in r["scenarios"]:
        w, g = scenario_wrong(s, r, folder)
        wrong, gaps = wrong + w, gaps + g
        receipt = next((f["sha256"] for f in s["files"] if f["path"] == s["receipt"]), None)
        results = [x for x in check["results"] if x["scenario"] == s["scenario"]]
        if [(x["receipt_sha256"], x["exit"]) for x in results] != [(receipt, 0)]:
            gaps.append(f"{s['scenario']}: its receipt was not verified once, with success")
    if check["host"] in [n["host"] for n in r["nodes"]]:
        gaps.append(f"receipt_check: {check['host']} also ran a node, so it is not independent")
    logs = {(s["scenario"], n["name"]): (folder / pathlib.PurePosixPath(f["path"])).read_text(encoding="utf-8", errors="replace")
            for s in r["scenarios"] for n in r["nodes"] for f in s["files"] if pathlib.PurePosixPath(f["path"]).name == f"{n['name']}.log"}
    for m in r["measurements"]:
        said = "\n".join(t for (scenario, _), t in logs.items() if scenario == m["scenario"]).splitlines()
        if m["line"] not in [x.strip() for x in said] or not all(
                re.search(rf"(?<!\d){m[k]}(?!\d)", m["line"]) for k in ("wall_ms", "peak_memory_bytes")):
            wrong.append(f"measurements: {m['role']} in {m['scenario']} is not in a log as given")
    measured = {(m["scenario"], m["role"]) for m in r["measurements"]}
    gaps += [f"measurements: none for {x} in the baseline" for x in r["roles"] if ("baseline", x) not in measured]
    return wrong, gaps


def check(args: argparse.Namespace) -> int:
    path = pathlib.Path(args.record)
    r = json.loads(path.read_text(encoding="utf-8"))
    wrong, gaps = records.mismatches(r, json.loads(SCHEMA.read_text(encoding="utf-8"))), []
    if not wrong:
        wrong, gaps = round_wrong(r, path.parent)
    for x in wrong:
        print(f"refused: {x}")
    if wrong:
        print(f"{path}: REFUSED")
        return 1
    for x in gaps:
        print(f"not yet: {x}")
    kinds = sorted({n["kind"] for n in r["nodes"]})
    print(f"{path}: valid, {len(r['nodes'])} nodes ({', '.join(kinds)}), " + ("qualifies" if not gaps else f"does not qualify ({len(gaps)} reasons)"))
    return 1 if gaps and args.qualify else 0


def verify(args: argparse.Namespace) -> int:
    done = subprocess.run([args.verifier, "receipt", args.receipt], capture_output=True, timeout=3600)
    with open(args.out, "xb") as f:
        f.write(done.stdout + done.stderr)
    print(json.dumps({"receipt_sha256": records.sha256(pathlib.Path(args.receipt)), "exit": done.returncode,
                      "output": {"path": pathlib.Path(args.out).name, "sha256": hashlib.sha256(done.stdout + done.stderr).hexdigest()},
                      "verifier_sha256": records.sha256(pathlib.Path(args.verifier))}, indent=2))
    return done.returncode


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    c = sub.add_parser("check")
    c.add_argument("record")
    c.add_argument("--qualify", action="store_true")
    v = sub.add_parser("verify")
    v.add_argument("receipt")
    v.add_argument("--verifier", required=True)
    v.add_argument("--out", required=True)
    args = parser.parse_args(argv)
    return check(args) if args.command == "check" else verify(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
