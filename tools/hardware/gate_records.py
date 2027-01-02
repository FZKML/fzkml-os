"""What the lab's records show for a gate (KOS-113; docs/gates/README.md).

`physical_rows` is for the checklist of tools/governance/gates.py. It looks at
`evidence/lab/<machine>/r<revision>/<series>/session.json` only, and judges each
record again from its files with records.py. That a file is there proves
nothing: an empty record is a row that is not done.

A series is in one of these states:

    missing            there is no record
    refused            the record is not what its files show
    does not qualify   a valid record of a series that failed or is not complete
    qualifies          it meets the acceptance test, as far as files can show it

None of them is a signature. Whether a board was real, and whether the gate
passes, is for the people who sign (ADR 0005).
"""

from __future__ import annotations

import json
import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import records  # noqa: E402

PATHS = ("uefi", "legacy-bios")
# These have to be the same bytes in both series: one image carries both loaders.
SAME = ("disk.img", "fzkml-kernel")


def judged(root: pathlib.Path, path: pathlib.Path) -> dict:
    """One session.json: what it claims to be, and its state."""
    at = path.relative_to(root).as_posix()
    out = {"at": at, "path": path, "state": "refused", "why": "", "session": {}}
    try:
        session = json.loads(path.read_text(encoding="utf-8"))
        if isinstance(session, dict):
            out["session"] = session
        wrong = records.mismatches(session, records.schema_of("session"))
        gaps: list[str] = []
        if not wrong:
            machine = path.parent.parent / "machine/machine.json"
            wrong, gaps = records.session_wrong(session, path.parent, machine)
        if not wrong:
            # <root>/evidence/lab/<machine>/r<revision>/<series>/session.json
            named = session["machine"]
            if path.parts[-4:-2] != (named["machine_id"], f"r{named['revision']}"):
                wrong = [f"it is a record of {named['machine_id']} r{named['revision']}"]
            elif not listed(root, named["machine_id"]):
                wrong = [f"{named['machine_id']} is not a machine of docs/hardware/"]
    except (OSError, ValueError, KeyError, TypeError, AttributeError, SystemExit) as e:
        wrong, gaps = [f"cannot be read ({type(e).__name__})"], []
    if wrong:
        out["why"] = wrong[0]
    elif gaps:
        out["state"] = "does not qualify"
        out["why"] = f"{session['passed']} of {session['planned_boots']} boots passed; {gaps[0]}"
        out["why"] += f", and {len(gaps) - 1} more" if gaps[1:] else ""
    else:
        out["state"] = "qualifies"
    return out


def listed(root: pathlib.Path, machine: str) -> bool:
    name = re.compile(rf"(?<![\w-]){re.escape(machine)}(?![\w-])")
    return any(name.search(p.read_text(encoding="utf-8")) for p in (root / "docs/hardware").glob("reference-*.md"))


def same_image(a: dict, b: dict) -> bool:
    """One commit, one image and one kernel, on one machine at one revision."""
    x, y = a["session"], b["session"]
    return (x["source_revision"] == y["source_revision"] and x["machine"] == y["machine"]
            and all(records.digest_named(x, n) == records.digest_named(y, n) is not None for n in SAME))


def identity(r: dict) -> str:
    s = r["session"]
    return (f"{s['machine']['machine_id']} r{s['machine']['revision']}, source {s['source_revision'][:12]}, "
            + ", ".join(f"{n} {(records.digest_named(s, n) or 'none')[:16]}" for n in SAME))


def emulator(root: pathlib.Path) -> str:
    """The emulator's G1 runs use the test build of the kernel. Its digest
    differs by design: it is shown, and never compared."""
    try:
        text = (root / "evidence/emulator/g1/digests.txt").read_text(encoding="utf-8")
    except (OSError, ValueError):
        return ""
    source = re.search(r"^source ([0-9a-f]{40})$", text, re.M)
    kernel = re.search(r"^([0-9a-f]{64})  fzkml-kernel$", text, re.M)
    if not source or not kernel:
        return ""
    return f" (the emulator runs used the test build: source {source[1][:12]}, fzkml-kernel {kernel[1][:16]})"


def g1(root: pathlib.Path) -> list[tuple[bool, str]]:
    """Ten cold boots on each firmware path, from the same release image."""
    lab = root / "evidence/lab"
    found = [judged(root, p) for p in sorted(lab.glob("*/r*/*/session.json"))]
    # A verifier run (KOS-317) is not a series of cold boots. A record that is
    # refused may not say what it is, so each of those is shown.
    boots = [r for r in found if r["state"] == "refused" or r["session"]["purpose"] == "cold-boots"]
    good: dict[str, list[dict]] = {}
    rows = []
    for firmware in PATHS:
        here = [r for r in boots if r["session"].get("firmware_path") == firmware]
        good[firmware] = [r for r in here if r["state"] == "qualifies"]
        what = f"physical, {firmware}: ten cold boots"
        failed = [f"{r['at']}: {r['why']}" for r in here if r["state"] == "does not qualify"]
        if good[firmware]:
            text = "; ".join(f"{r['at']} sha256 {records.sha256(r['path'])}" for r in good[firmware])
            # Failures stay in the list beside a series that qualifies.
            text += "".join(f". Also kept, does not qualify: {x}" for x in failed)
            rows.append((True, f"{what}: qualifies: {text}"))
        else:
            rows += [(False, f"{what}: does not qualify: {x}") for x in failed]
        rows += [(False, f"{what}: refused: {r['at']}: {r['why']}") for r in here if r["state"] == "refused"]
        if not here:
            rows.append((False, f"{what}: missing: no session in evidence/lab/"))
    rows += [(False, f"physical, unknown firmware path: refused: {r['at']}: {r['why']}")
             for r in boots if r["session"].get("firmware_path") not in PATHS]
    what = "physical, both paths: same machine and revision, same release image and kernel"
    pair = next(((u, b) for u in good["uefi"] for b in good["legacy-bios"] if same_image(u, b)), None)
    if pair:
        rows.append((True, f"{what}: {identity(pair[0])}{emulator(root)}"))
    elif all(good.values()):
        rows.append((False, f"{what}: no two match: " + "; ".join(
            f"{f}: {identity(r)}" for f in PATHS for r in good[f]) + ". A second board needs the maintainer's "
            "decision (docs/hardware/lab-checklist.md, section 9)"))
    else:
        rows.append((False, f"{what}: needs a series that qualifies on each path"))
    return rows


RULES = {"G1": g1}


def physical_rows(root: pathlib.Path, gate: str) -> list[tuple[bool, str]]:
    """Checklist rows (done, text) for the physical part of a gate. A record
    that is bad is a row that is not done; it never raises."""
    if gate not in RULES:
        return [(False, f"physical records: {gate} has no rule in tools/hardware/gate_records.py yet")]
    return RULES[gate](root)
