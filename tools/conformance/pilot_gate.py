#!/usr/bin/env python3
"""KOS-316: what gate G3 accepts as a comparison of the native and hosted verifiers.

    python3 -I tools/conformance/pilot_gate.py preflight BUILD.json
    python3 -I tools/conformance/pilot_gate.py compare BUILD.json --hosted FILE \\
        --ovmf SERIAL.log --seabios SERIAL.log [--out conformance.txt]

It builds and boots nothing, and holds no verifier. `preflight` says whether two
builds may be compared for the gate. `compare` asks the same first, and writes no
report if they may not. Then it reads the result lines they wrote:

    fzkml-verdict NAME accepted - SHA256
    fzkml-verdict NAME rejected CODE SHA256

There must be one line for each vector of the pilot-a1 manifest, in order of name,
and no other: further cases belong in a run of their own. The expected codes come
from upstream's manifest in fixtures/, never from this repository's code. Equal
lines show that the port changes no verdict. Both verifiers are one source built
twice, so this is no independent verification.

The report names the commit, both programs and the files read, by digest. It does not
show that the image which wrote a serial log held that native program: the script that
boots the image has to.

BUILD.json, paths relative to its directory:

    {"target": "...", "toolchain_file_sha256": "...", "profile_sha256": "...",
     "vector_manifest_sha256": "...",
     "hosted": {"commit": "...", "clean": true, "program": "...", "sha256": "..."},
     "native": {"commit": "...", "clean": true, "program": "...", "sha256": "..."}}

Exit: 0 passed, 1 a result is wrong, 2 usage, 3 refused or incomplete, which is no
result at all.
"""

import argparse
import hashlib
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
PINS = ROOT / "tools/conformance/g3-pins.json"
FIXTURES = ROOT / "fixtures/pilot-a1"
MANIFEST = FIXTURES / "upstream/specs/vectors/pilot-a1/manifest.json"
LINE = re.compile(r"fzkml-verdict (\S+) (?:(accepted) -|rejected ([a-z0-9-]+)) ([0-9a-f]{64})")
COMMIT = re.compile(r"[0-9a-f]{40}")
NATIVE_PROGRAM = "fzkml-verifyd"
# The test stub logs its own name, so its program holds it. It verifies nothing.
STUB = b"verify-stub"
ENDED = "INIT-EXIT exit 0 0x0"


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def approved(root=ROOT):
    """The values a build must have. Those that other files hold are read there."""
    pins = json.loads((root / PINS.relative_to(ROOT)).read_text())
    fixture = dict(
        line.split("=", 1)
        for line in (root / FIXTURES.relative_to(ROOT) / "PIN").read_text().splitlines()
        if "=" in line and not line.startswith("#")
    )
    return {
        "verifier_commit": pins["verifier_commit"],
        "target": pins["target"],
        "toolchain_file_sha256": sha256((root / "rust-toolchain.toml").read_bytes()),
        "profile_sha256": fixture["profile_sha256"],
        "vector_manifest_sha256": sha256((root / MANIFEST.relative_to(ROOT)).read_bytes()),
    }


def preflight(build, base, want):
    """Why these builds may not be compared for the gate. Empty if they may."""
    why = []
    commit = want["verifier_commit"]
    if not (isinstance(commit, str) and COMMIT.fullmatch(commit)):
        why.append("no reviewed verifier commit is approved in g3-pins.json")
    for key in ("target", "toolchain_file_sha256", "profile_sha256", "vector_manifest_sha256"):
        if key not in build:
            why.append(f"{key} is missing")
        elif build[key] != want[key]:
            why.append(f"{key} is {build[key]}, approved is {want[key]}")
    for side in ("hosted", "native"):
        one = build.get(side)
        if not isinstance(one, dict):
            why.append(f"{side}: the build is missing")
            continue
        if one.get("commit") != commit or commit is None:
            why.append(f"{side}: built from {one.get('commit')}, approved is {commit}")
        if one.get("clean") is not True:
            why.append(f"{side}: not built from a clean checkout")
        path = base / str(one.get("program", ""))
        if not path.is_file():
            why.append(f"{side}: no program at {path}")
            continue
        data = path.read_bytes()
        if sha256(data) != one.get("sha256"):
            why.append(f"{side}: the program is not the one recorded")
        if side == "native" and STUB in data:
            why.append("native: this is the stub, which verifies nothing")
        if side == "native" and path.name != NATIVE_PROGRAM:
            why.append(f"native: {path.name} is not the service {NATIVE_PROGRAM}")
    return why


def expected(manifest):
    """The code upstream expects for each vector, in order of name."""
    codes = {}
    for v in manifest["vectors"]:
        # "oversized (synthesized by the test)": the first word is the name.
        name = v["name"].split(" ")[0]
        if name in codes:
            raise ValueError(f"the manifest has {name} twice")
        codes[name] = v["expected_code"]
    return dict(sorted(codes.items()))


def verdicts(text):
    """(name, code, line) for each result line, and the lines that are damaged."""
    good, bad = [], []
    for line in text.splitlines():
        if "fzkml-verdict" not in line:
            continue
        m = LINE.fullmatch(line)
        if m:
            good.append((m[1], m[2] or m[3], line))
        else:
            bad.append(line)
    return good, bad


def native(serial):
    """What the services logged, and whether the run came to its end."""
    lines = serial.replace("\r", "").splitlines()
    ends = [x for x in lines if x.startswith("INIT-EXIT ")]
    said = "\n".join(x.removeprefix("user: ") for x in lines if x.startswith("user: "))
    return said, ends == [ENDED]


def check(codes, text, ended=True):
    """({name: line}, what is wrong, what is not there) of one verifier's lines."""
    good, bad = verdicts(text)
    names = [name for name, _, _ in good]
    wrong = [f"damaged line: {line!r}" for line in bad]
    wrong += [f"{n}: not in the manifest" for n in dict.fromkeys(names) if n not in codes]
    wrong += [f"{n}: {names.count(n)} results" for n in codes if names.count(n) > 1]
    for name, code, _ in good:
        if name in codes and code != codes[name]:
            wrong.append(f"{name}: {code}, the manifest expects {codes[name]}")
    once = [n for n in dict.fromkeys(names) if n in codes]
    if once != sorted(once):
        wrong.append("the results are not in order of name")
    absent = [f"{n}: no result" for n in codes if n not in names]
    if not ended:
        absent.append("the run did not come to its end")
    # A repeated name has no single result to show or to compare.
    lines = {n: line for n, _, line in good if n in codes and names.count(n) == 1}
    return lines, wrong, absent


def compare(codes, hosted, serials):
    """("passed" | "failed" | "incomplete", the report) for a hosted and the native runs."""
    runs = {"hosted": check(codes, hosted)}
    for name, serial in serials.items():
        runs[name] = check(codes, *native(serial))
    wrong = [f"{run}: {w}" for run, (_, ws, _) in runs.items() for w in ws]
    absent = [f"{run}: {a}" for run, (_, _, gone) in runs.items() for a in gone]
    want = runs["hosted"][0]
    for run in serials:
        lines = runs[run][0]
        wrong += [
            f"{run}: {n}: not the hosted verifier's line" for n in codes if n in want and n in lines and lines[n] != want[n]
        ]
    status = "failed" if wrong else "incomplete" if absent else "passed"
    report = [f"pilot-a1 conformance: {status}", ""]
    for name, code in codes.items():
        report.append(f"{name}: the manifest expects {code}")
        report += [f"  {run:8} {lines.get(name, '(no single result)')}" for run, (lines, _, _) in runs.items()]
    report += ["", *(f"WRONG {w}" for w in wrong), *(f"ABSENT {a}" for a in absent)]
    return status, "\n".join(report).rstrip() + "\n"


def inputs(build, files):
    """What a report is about. `build` has passed the preflight."""
    lines = [f"verifier commit {build['native']['commit']}"]
    lines += [f"{side} program {build[side]['sha256']}" for side in ("hosted", "native")]
    return "\n".join(lines + [f"{name} output {sha256(data)}" for name, data in files.items()]) + "\n"


def main(argv=None):
    p = argparse.ArgumentParser(description="Check a comparison for gate G3.")
    sub = p.add_subparsers(dest="command", required=True)
    one = sub.add_parser("preflight", help="may these two builds be compared?")
    one.add_argument("build", type=pathlib.Path)
    two = sub.add_parser("compare", help="compare the result lines")
    two.add_argument("build", type=pathlib.Path)
    for name in ("hosted", "ovmf", "seabios"):
        two.add_argument(f"--{name}", type=pathlib.Path, required=True)
    two.add_argument("--out", type=pathlib.Path)
    o = p.parse_args(argv)
    try:
        build = json.loads(o.build.read_text())
        if not isinstance(build, dict):
            raise ValueError("the build record is not an object")
        why = preflight(build, o.build.resolve().parent, approved())
        if o.command == "preflight" or why:
            print("\n".join(f"REFUSED {w}" for w in why) or "preflight: ok")
            return 3 if why else 0
        files = {name: getattr(o, name).read_bytes() for name in ("hosted", "ovmf", "seabios")}
        for name, data in files.items():
            if STUB in data:
                raise ValueError(f"{name}: the stub wrote to this log")
        text = {name: data.decode(errors="replace") for name, data in files.items()}
        codes = expected(json.loads(MANIFEST.read_text()))
        status, report = compare(codes, text.pop("hosted"), text)
        report = f"{report}\n{inputs(build, files)}"
    except (OSError, ValueError) as e:
        print(f"REFUSED {e}", file=sys.stderr)
        return 3
    if o.out:
        o.out.write_text(report)
    print(report, end="")
    return {"passed": 0, "failed": 1, "incomplete": 3}[status]


if __name__ == "__main__":
    sys.exit(main())
