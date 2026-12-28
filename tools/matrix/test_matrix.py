#!/usr/bin/env python3
"""KOS-015: generate the hardware and emulator test matrix from evidence records.

    test_matrix.py write  [--evidence DIR] [--definition FILE] [--out FILE]
    test_matrix.py check  [--evidence DIR] [--definition FILE] [--out FILE]

`write` renders docs/hardware/test-matrix.md from the definition
(docs/hardware/test-matrix.json) and the evidence records under evidence/.
`check` renders it the same way and fails if the committed file differs, so a
cell can only change through a record: editing the Markdown by hand fails CI.

A record fills a cell when all of these hold:
- it lives under evidence/emulator/ or evidence/physical/, matching its
  `record_kind`, and its serial log exists next to it with the size and
  SHA-256 the record names;
- its `payload` is `kernel` (a test stub never fills a cell);
- its `name` is the row ID or starts with the row ID and a hyphen;
- it matches the column: record kind, firmware name, QEMU machine type, or
  physical machine ID (which must have a record under docs/hardware/), and the
  row's CPU constraint for emulator runs.
The newest such record (by created_utc, then path) decides the cell. The cell
reads `pass` only if the record's outcome equals its expected outcome and the
row's expected outcome, every test the row names passed, and a required panic
was detected. Otherwise it reads `fail`. With no record it reads `pending`.

`--result FILE` also writes the outcome as JSON for CI (the lane contract in
tools/ci/LANES.md): `result` is one of
- `ok`: at least one cell is filled by a record, the matrix is current;
- `zero-evidence`: no record fills a cell (no kernel record, only test-stub
  records, or kernel records no row matches), every cell is `pending` or
  `n/a`, and the matrix is current. This is stated, never folded into `ok`;
- `absent-artifact`: a record names a serial log that does not exist (an
  upload or a commit lost the file); nothing else is wrong;
- `invalid`: a record or the definition breaks a rule (including a serial
  log that exists but does not match its record);
- `stale`: the committed matrix differs from what the records generate.
`--min-records N` turns `zero-evidence` (fewer than N kernel records) into a
failure, for the point where the matrix must carry evidence.

Exit codes: 0 ok or zero-evidence, 1 invalid or stale (or fewer records than
--min-records), 2 usage, 3 absent-artifact only. Standard library only.
"""

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFINITION = ROOT / "docs" / "hardware" / "test-matrix.json"
OUT = ROOT / "docs" / "hardware" / "test-matrix.md"
EVIDENCE = ROOT / "evidence"
HARDWARE = ROOT / "docs" / "hardware"
OUTCOMES = {"pass", "fail", "timeout", "error"}
# The versions schemas/evidence-v1.json accepts; the harness writes the last.
SCHEMA_VERSIONS = ("1.0.0", "1.1.0", "1.2.0")


class Violation(Exception):
    pass


class Problem(str):
    """An error line that also says whether a file is missing (`absent`) or a
    rule is broken (`invalid`)."""

    def __new__(cls, text, kind="invalid"):
        problem = super().__new__(cls, text)
        problem.kind = kind
        return problem


def rel(path):
    try:
        return path.resolve().relative_to(ROOT).as_posix()
    except ValueError:
        return path.as_posix()


def check_definition(d):
    errors = []
    columns = {c["id"]: c for c in d.get("columns", [])}
    tiers = {t["id"] for t in d.get("tiers", [])}
    for c in columns.values():
        if c.get("tier") not in tiers:
            errors.append(f"column {c['id']}: unknown tier {c.get('tier')}")
        if c.get("record_kind") not in ("emulator", "physical"):
            errors.append(f"column {c['id']}: record_kind must be emulator or physical")
    seen = set()
    for row in d.get("rows", []):
        if row["id"] in seen:
            errors.append(f"row {row['id']} appears twice")
        seen.add(row["id"])
        for column in row.get("columns", []):
            if column not in columns:
                errors.append(f"row {row['id']}: unknown column {column}")
        if row.get("expected_outcome") not in OUTCOMES:
            errors.append(f"row {row['id']}: expected_outcome must be one of {sorted(OUTCOMES)}")
        if not row.get("tests") and not row.get("require_panic"):
            errors.append(f"row {row['id']}: names no test and requires no panic, so nothing could pass it")
    for m in d.get("measurements", []):
        if m.get("budget") is not None and m.get("baseline") is None:
            errors.append(f"measurement {m['id']}: a budget is set before a baseline exists")
    return errors


def machine_ids(hardware=None):
    """Machine IDs listed in the record table of docs/hardware/README.md:
    rows of the form | [record](file.md) | `machine-id` | status |."""
    readme = (hardware or HARDWARE) / "README.md"
    if not readme.is_file():
        return set()
    row = re.compile(r"^\|\s*\[[^\]]+\]\([^)]+\.md\)\s*\|\s*`([a-z0-9][a-z0-9._-]*)`\s*\|")
    return {m.group(1) for m in map(row.match, readme.read_text(encoding="utf-8").splitlines()) if m}


def load_records(evidence):
    """Every *.json under evidence/{emulator,physical}/, verified against its serial log."""
    records, errors = [], []
    for kind in ("emulator", "physical"):
        for path in sorted((evidence / kind).rglob("*.json")):
            try:
                record = json.loads(path.read_text(encoding="utf-8"))
            except ValueError as error:
                errors.append(Problem(f"{rel(path)}: not JSON ({error})"))
                continue
            problem = verify_record(record, path, kind)
            if problem:
                errors.append(Problem(f"{rel(path)}: {problem}", getattr(problem, "kind", "invalid")))
                continue
            records.append((path, record))
    return records, errors


def verify_record(record, path, kind):
    if record.get("schema_version") not in SCHEMA_VERSIONS:
        return f"schema_version is not one of {', '.join(SCHEMA_VERSIONS)}"
    if record.get("record_kind") != kind:
        return f"record_kind {record.get('record_kind')!r} is stored under evidence/{kind}/"
    for key in ("name", "created_utc", "payload", "outcome", "expected_outcome", "serial", "tests", "panic", "firmware", "machine"):
        if key not in record:
            return f"missing {key}"
    if record["outcome"] not in OUTCOMES or record["expected_outcome"] not in OUTCOMES:
        return "outcome or expected_outcome is not one of pass, fail, timeout, error"
    if record["outcome"] == "pass" and (record["panic"].get("detected") or record.get("exit", {}).get("timed_out")):
        return "outcome pass with a panic or a timeout"
    serial = record["serial"]
    log = path.parent / serial.get("path", "")
    if log.resolve().parent != path.parent.resolve():
        return f"serial log {serial.get('path')!r} is not a file next to the record"
    if not log.is_file():
        return Problem(f"serial log {serial.get('path')!r} is not a file next to the record (absent)", "absent")
    data = log.read_bytes()
    if len(data) != serial.get("bytes") or hashlib.sha256(data).hexdigest() != serial.get("sha256"):
        return f"serial log {serial['path']} does not match the size and SHA-256 in the record"
    return None


def matches(column, row, record, known_machines):
    if record["record_kind"] != column["record_kind"]:
        return False
    if record["firmware"].get("name") not in column["firmware"]:
        return False
    machine = record["machine"]
    if column["record_kind"] == "emulator":
        if machine.get("machine_type") != column.get("machine_type"):
            return False
        cpus = row.get("emulator_cpus")
        if cpus and not (cpus.get("min", 1) <= machine.get("cpus", 0) <= cpus.get("max", 1 << 30)):
            return False
    else:
        machine_id = machine.get("machine_id")
        if machine_id not in known_machines:
            return False
        if "machine_ids" in column and machine_id not in column["machine_ids"]:
            return False
        if machine_id in column.get("machine_ids_except", []):
            return False
    name = record["name"]
    return name == row["id"] or name.startswith(row["id"] + "-")


def verdict(row, record):
    tests = {t["name"]: t["outcome"] for t in record["tests"]}
    ok = (
        record["outcome"] == record["expected_outcome"] == row["expected_outcome"]
        and all(tests.get(name) == "pass" for name in row.get("tests", []))
        and (not row.get("require_panic") or record["panic"].get("detected") is True)
    )
    return "pass" if ok else "fail"


def render(definition, records, evidence, hardware=None):
    known = machine_ids(hardware)
    columns = definition["columns"]
    used = {}
    lines = [
        "# Hardware and emulator test matrix",
        "",
        "<!-- Generated by tools/matrix/test_matrix.py from docs/hardware/test-matrix.json",
        "     and the evidence records under evidence/. Do not edit: CI regenerates this",
        "     file and fails if it differs. -->",
        "",
        "Generated from evidence records (KOS-015). A cell changes only when a record",
        "under `evidence/` changes; it cannot be marked by hand. `pending` means no",
        "kernel record exists for the cell; `n/a` means the row does not apply to the",
        "column. Test-stub records never fill a cell. Rules: `tools/matrix/test_matrix.py`.",
        "",
        "## Tiers",
        "",
        "| Tier | Name | What a pass means |",
        "|---|---|---|",
    ]
    for tier in definition["tiers"]:
        lines.append(f"| {tier['id']} | {tier['name']} | {tier['pass_means']} |")

    def table(rows):
        out = ["| Row | " + " | ".join(c["title"] for c in columns) + " | Issues |",
               "|---|" + "---|" * len(columns) + "---|"]
        for row in rows:
            cells = []
            for column in columns:
                if row.get("columns") and column["id"] not in row["columns"]:
                    cells.append("n/a")
                    continue
                found = [(r["created_utc"], rel(p), p, r) for p, r in records
                         if r["payload"] == "kernel" and matches(column, row, r, known)]
                if not found:
                    cells.append("pending")
                    continue
                created, path_text, path, record = max(found)
                number = used.setdefault(path_text, len(used) + 1)
                link = Path("../..") / path_text
                cells.append(f"**{verdict(row, record)}** [[{number}]]({link.as_posix()})")
            issues = ", ".join(row.get("issues", [])) or "—"
            out.append(f"| {row['title']} (`{row['id']}`) | " + " | ".join(cells) + f" | {issues} |")
        return out

    lines += ["", "## Mandatory boot tests", ""]
    lines += table([r for r in definition["rows"] if not r.get("later")])
    later = [r for r in definition["rows"] if r.get("later")]
    if later:
        lines += ["", "## Later rows", "", "Not required for G1; kept so that their cells exist when the features do.", ""]
        lines += table(later)

    lines += ["", "## Records cited", ""]
    if used:
        lines += ["| # | Record | Created | Source revision | Outcome (expected) |", "|---|---|---|---|---|"]
        by_path = {rel(p): r for p, r in records}
        for path_text, number in sorted(used.items(), key=lambda kv: kv[1]):
            r = by_path[path_text]
            lines.append(f"| {number} | `{path_text}` | {r['created_utc']} | `{r.get('source_revision', 'unknown')[:12]}` | {r['outcome']} ({r['expected_outcome']}) |")
    else:
        lines.append("None yet: no kernel evidence record exists under `evidence/`.")
    stubs = sum(1 for _, r in records if r["payload"] != "kernel")
    lines += ["", f"Records read: {len(records)} ({stubs} test-stub, not counted)."]

    lines += ["", "## Performance measurement plan", "",
              "What is measured for each gate. Budgets are set only after a baseline exists; the",
              "generator rejects a budget without one.", "",
              "| Measurement | Unit | Gates | How | Baseline | Budget |", "|---|---|---|---|---|---|"]
    for m in definition["measurements"]:
        baseline = m["baseline"] if m["baseline"] is not None else "none yet"
        budget = m["budget"] if m["budget"] is not None else "set after the baseline"
        lines.append(f"| {m['metric']} (`{m['id']}`) | {m['unit']} | {', '.join(m['gates'])} | {m['method']} | {baseline} | {budget} |")
    return "\n".join(lines) + "\n"


def cell_counts(text):
    counts = {"pass": 0, "fail": 0, "pending": 0, "n/a": 0}
    for line in text.splitlines():
        if not (line.startswith("| ") and "(`" in line):
            continue
        for cell in line.split(" | ")[1:-1]:
            cell = cell.strip()
            key = "pass" if cell.startswith("**pass**") else "fail" if cell.startswith("**fail**") else cell
            if key in counts:
                counts[key] += 1
    return counts


def write_result(path, result, **fields):
    if path is not None:
        Path(path).write_text(json.dumps({"lane": "test-matrix", "result": result, **fields}, indent=2) + "\n",
                              encoding="utf-8")


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("command", choices=["write", "check"])
    parser.add_argument("--evidence", type=Path, default=EVIDENCE)
    parser.add_argument("--definition", type=Path, default=DEFINITION)
    parser.add_argument("--out", type=Path, default=OUT)
    parser.add_argument("--result", type=Path)
    parser.add_argument("--min-records", type=int, default=0)
    try:
        args = parser.parse_args(argv)
    except SystemExit as exit_:
        return 2 if exit_.code else 0
    try:
        definition = json.loads(args.definition.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        print(f"error: {args.definition}: {error}", file=sys.stderr)
        write_result(args.result, "invalid", errors=[f"{args.definition}: {error}"])
        return 2
    errors = [Problem(e) for e in check_definition(definition)]
    records, record_errors = load_records(args.evidence)
    errors += record_errors
    rows = len(definition.get("rows", []))
    if errors:
        for error in errors:
            print(f"error: {error}")
        absent = [e for e in errors if e.kind == "absent"]
        invalid = [e for e in errors if e.kind != "absent"]
        result = "invalid" if invalid else "absent-artifact"
        write_result(args.result, result, records=len(records), rows=rows,
                     absent=list(absent), invalid=list(invalid))
        print(f"test matrix result: {result} ({len(invalid)} invalid, {len(absent)} absent)")
        return 1 if invalid else 3
    text = render(definition, records, args.evidence)
    counts = cell_counts(text)
    if args.command == "write":
        args.out.write_text(text, encoding="utf-8")
        print(f"wrote {rel(args.out)} from {len(records)} record(s)")
        return 0
    current = args.out.read_text(encoding="utf-8") if args.out.is_file() else ""
    if current != text:
        import difflib
        sys.stdout.writelines(difflib.unified_diff(
            current.splitlines(True), text.splitlines(True), rel(args.out), "generated"))
        print(f"error: {rel(args.out)} differs from what the evidence records generate; "
              "run tools/matrix/test_matrix.py write and commit the result (never edit it by hand)")
        write_result(args.result, "stale", records=len(records), rows=rows, cells=counts)
        print("test matrix result: stale")
        return 1
    kernel = sum(1 for _, r in records if r["payload"] == "kernel")
    filled = counts["pass"] + counts["fail"]
    result = "ok" if filled else "zero-evidence"
    write_result(args.result, result, records=len(records), kernel_records=kernel, filled_cells=filled, rows=rows,
                 cells=counts, min_records=args.min_records)
    print(f"test matrix: ok ({len(records)} record(s), {rows} rows)")
    print(f"test matrix result: {result} ({len(records)} record(s), {kernel} kernel, {rows} rows; "
          f"cells pass {counts['pass']}, fail {counts['fail']}, pending {counts['pending']}, n/a {counts['n/a']})")
    if kernel < args.min_records:
        print(f"error: {kernel} kernel record(s), fewer than --min-records {args.min_records}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
