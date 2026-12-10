#!/usr/bin/env python3
"""KOS-012: compare a fresh hosted baseline with the stored one by meaning.

    compare_baseline.py STORED FRESH [--json FILE]

Both files are what tools/fixtures/hosted-baseline.sh writes. Timing and
host details are normalized away; everything that says what was run and
what it found must be equal:

- header: repository, commit, tree clean, command, exit code, rustc, cargo
  (FZKML/fzkml pins its toolchain, so a different compiler is a change);
- the `test result:` summary: result word and the passed, failed, ignored,
  measured and filtered-out counts;
- the `running N tests` count and every `test NAME ... OUTCOME` line, as a
  set of (name, outcome) pairs (libtest runs tests in parallel, so their
  order is not stable).

Ignored: started, finished, host, os, cpu, every `finished in`/`in 1m 37s`
duration, and the hash in `deps/verify_cli-<hash>`.

The byte comparison of the imported fixtures is a separate check
(`pilot_a1.py compare-upstream`); this one never replaces it.

Exit codes: 0 same meaning, 1 changed, 2 unreadable or unparsable input.
Standard library only.
"""

import json
import re
import sys
from pathlib import Path

HEADER_KEYS = ("repository", "commit", "tree clean", "command", "exit code", "rustc", "cargo")
IGNORED_KEYS = ("started", "finished", "host", "os", "cpu")
SUMMARY = re.compile(
    r"^test result: (?P<result>\w+)\. (?P<passed>\d+) passed; (?P<failed>\d+) failed; "
    r"(?P<ignored>\d+) ignored; (?P<measured>\d+) measured; (?P<filtered>\d+) filtered out"
)
TEST = re.compile(r"^test (?P<name>\S+) \.\.\. (?P<outcome>ok|FAILED|ignored(?:, .*)?)$")
RUNNING = re.compile(r"^running (\d+) tests?$")


class Unparsable(Exception):
    pass


def parse(path):
    try:
        lines = Path(path).read_text(encoding="utf-8").splitlines()
    except (OSError, UnicodeDecodeError) as error:
        raise Unparsable(f"{path}: {error}") from error
    header, tests, running, summaries = {}, set(), [], []
    in_header = True
    for line in lines:
        if in_header:
            if line.startswith("# Test output"):
                in_header = False
                continue
            key, sep, value = line.partition(": ")
            if sep and not line.startswith("#"):
                header[key] = value.strip()
            continue
        if m := TEST.match(line):
            tests.add((m["name"], m["outcome"].split(",")[0]))
        elif m := RUNNING.match(line):
            running.append(int(m[1]))
        elif m := SUMMARY.match(line):
            summaries.append({k: (v if k == "result" else int(v)) for k, v in m.groupdict().items()})
    missing = [k for k in HEADER_KEYS if k not in header]
    if missing:
        raise Unparsable(f"{path}: header lacks {', '.join(missing)}")
    match = SUMMARY.match(header.get("summary", ""))
    if not match:
        raise Unparsable(f"{path}: no parsable `summary: test result: ...` line")
    summary = {k: (v if k == "result" else int(v)) for k, v in match.groupdict().items()}
    if not summaries or not running:
        raise Unparsable(f"{path}: test output has no `running N tests` or `test result:` line")
    return {
        "header": {k: header[k] for k in HEADER_KEYS},
        "summary": summary,
        "running": running,
        "output_summaries": summaries,
        "tests": sorted(tests),
    }


def compare(stored, fresh):
    changes = []
    for key in HEADER_KEYS:
        if stored["header"][key] != fresh["header"][key]:
            changes.append(f"{key}: {stored['header'][key]!r} -> {fresh['header'][key]!r}")
    for key in ("result", "passed", "failed", "ignored", "measured", "filtered"):
        if stored["summary"][key] != fresh["summary"][key]:
            changes.append(f"summary {key}: {stored['summary'][key]} -> {fresh['summary'][key]}")
    if stored["running"] != fresh["running"]:
        changes.append(f"running test count: {stored['running']} -> {fresh['running']}")
    if stored["output_summaries"] != fresh["output_summaries"]:
        changes.append("test result line(s) in the output differ")
    before, after = dict(stored["tests"]), dict(fresh["tests"])
    for name in sorted(set(before) | set(after)):
        if before.get(name) != after.get(name):
            changes.append(f"test {name}: {before.get(name, 'absent')} -> {after.get(name, 'absent')}")
    if fresh["summary"]["result"] != "ok" or fresh["header"]["exit code"] != "0":
        changes.append(f"fresh run is not a pass (result {fresh['summary']['result']}, exit code {fresh['header']['exit code']})")
    return changes


def main(argv):
    args = list(argv)
    out = None
    if "--json" in args:
        i = args.index("--json")
        if i + 1 >= len(args):
            print(__doc__.split("\n\n")[1], file=sys.stderr)
            return 2
        out = args[i + 1]
        del args[i:i + 2]
    if len(args) != 2:
        print(__doc__.split("\n\n")[1], file=sys.stderr)
        return 2
    try:
        stored, fresh = parse(args[0]), parse(args[1])
    except Unparsable as error:
        print(f"error: {error}")
        if out:
            Path(out).write_text(json.dumps({"result": "unparsable", "error": str(error)}) + "\n")
        return 2
    changes = compare(stored, fresh)
    s = fresh["summary"]
    counts = f"{s['passed']} passed, {s['failed']} failed, {s['ignored']} ignored"
    if out:
        Path(out).write_text(json.dumps({"result": "changed" if changes else "same",
                                         "changes": changes, "fresh_summary": s}, indent=2) + "\n")
    if changes:
        for change in changes:
            print(f"changed: {change}")
        print(f"hosted baseline: CHANGED ({len(changes)} difference(s); fresh: {counts})")
        return 1
    print(f"hosted baseline: same meaning as the stored baseline ({counts}; timing ignored)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
