#!/usr/bin/env python3
"""KOS-000: what each gate still lacks (governance/gates.toml).

    gates.py check  [--issues EXPORT] [--root DIR]
    gates.py status [GATE] --issues EXPORT [--root DIR]
    gates.py roots  --issues EXPORT [--root DIR]

`check` validates the file: its shape, and that each gate's KOS ID and issue
agree with the registry. With an export of this repository's issues (see
governance/README.md) it also fails when a gate's prerequisites differ from
those its issue lists.

`status` prints one checklist per gate: open prerequisites, missing tools and
evidence, SHA-256 of the evidence there is, and the sign-off table's empty
rows. It is a list of what is missing. It never says that a gate passed: a
filled table still needs a person to check it.

`roots` prints, for every open issue, the unresolved issues at the root of
what blocks it, from the "Prerequisites" section of each issue. A prerequisite
closed as not planned is unresolved until the issue that needs it stops listing
it. One that gates.toml marks `evidence_only` does not count once its evidence
file exists.

An export is checked first: every registered issue once, under its own ID, in a
known state, and every prerequisite present. An incomplete one is refused,
because an issue that is not there reads as one that blocks nothing.

Exit codes: 0 ok (`status`: nothing missing), 1 violation (`status`: something
is missing), 2 usage, or an export that is unreadable or incomplete. Standard
library only.
"""

import argparse
import hashlib
import json
import re
import sys
import tomllib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # -I leaves it out
import kos_registry  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
KINDS = {"host", "emulator", "physical"}
GATE_KEYS = {"id", "kos", "issue", "title", "needs", "evidence", "environment", "negative",
             "artifacts", "limits", "command"}
OPTIONAL = {"evidence_only", "independent_reviewer"}
COMMAND_KEYS = {"kind", "path", "run", "expect"}
STATES = {"open", "closed"}
# docs/gates/README.md: the sign-off rows of every gate. The independent
# reviewer's row is checked with the gate's `independent_reviewer`.
ROLES = ("Second person, reproduction", "Maintainer, gate signature")
NO_REVIEWER = {"G1"}  # ADR 0001, U1: needed at the latest at G2


class Usage(Exception):
    pass


def load_gates(root):
    path = root / "governance" / "gates.toml"
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise Usage(f"{path}: {error}") from error
    if data.get("schema_version") != 1:
        raise Usage(f"{path}: schema_version is not 1")
    return data.get("gate", [])


def load_issues(root, path):
    """Issues by number, from an export that is complete. One that is not is
    an error: a failed or cut-off download must not read as "nothing is open"."""
    try:
        listed = kos_registry.issues_from(kos_registry.load_json(path), str(path))
        registry = kos_registry.load_json(root / "governance" / "kos-registry.json")
    except kos_registry.Usage as error:
        raise Usage(error) from error
    errors = [f"registry: {e}" for e in kos_registry.check_registry(registry)]
    issues = {}
    for item in listed:
        number = item["number"]
        # The same issue twice is a page boundary that moved; two versions of
        # it leave open which one is true.
        if issues.setdefault(number, item) != item:
            errors.append(f"issue #{number} is listed twice, with different content")
        if item.get("state") not in STATES:
            errors.append(f"issue #{number} has the state {item.get('state')!r}")
    if not errors:
        errors = kos_registry.check_issues(registry, list(issues.values()))
        errors += [f"issue #{n} needs #{p}, which is not in the export"
                   for n in sorted(issues) for p in prerequisites(issues[n]) if p not in issues]
    if errors:
        raise Usage(f"{path} cannot be used:\n  " + "\n  ".join(errors))
    return issues


def resolved(issue):
    return issue["state"] == "closed" and issue.get("state_reason") != "not_planned"


def prerequisites(issue):
    """The issue numbers in the "Prerequisites" section, or, for an epic, the
    children in its "Issues" section."""
    body = (issue.get("body") or "").replace("\r\n", "\n")
    epic = any(label.get("name") == "epic" for label in issue.get("labels", []))
    section = re.search(rf"^## {'Issues' if epic else 'Prerequisites'}\n(.*?)(?=^## |\Z)", body, re.M | re.S)
    if not section:
        return []
    pattern = r"^- \[[ x]\] KOS-\d{3} \(#(\d+)\)" if epic else r"KOS-\d{3} \(#(\d+)\)"
    return [int(n) for n in dict.fromkeys(re.findall(pattern, section[1], re.M))]


def check(root, gates, issues=None):
    errors = []
    registry = json.loads((root / "governance" / "kos-registry.json").read_text(encoding="utf-8"))
    by_id = {e["id"]: e["issue"] for e in registry["entries"]}
    seen = set()
    for g in gates:
        name = g.get("id", "?")
        missing, extra = GATE_KEYS - set(g), set(g) - GATE_KEYS - OPTIONAL
        if missing or extra:
            errors.append(f"{name}: missing keys {sorted(missing)}, unknown keys {sorted(extra)}")
            continue
        if name in seen:
            errors.append(f"{name}: listed twice")
        seen.add(name)
        if by_id.get(g["kos"]) != g["issue"]:
            errors.append(f"{name}: {g['kos']} is not issue #{g['issue']} in the registry")
        if not g["negative"] or not g["artifacts"] or not g["environment"]:
            errors.append(f"{name}: a gate needs negative tests, artifacts and an environment")
        if name not in NO_REVIEWER and not g.get("independent_reviewer"):
            errors.append(f"{name}: docs/gates/README.md asks for an independent reviewer from G2 on, "
                          "and the gate declares none")
        for c in g["command"]:
            if set(c) != COMMAND_KEYS or c["kind"] not in KINDS:
                errors.append(f"{name}: a command needs {sorted(COMMAND_KEYS)}, with a kind of {sorted(KINDS)}")
        if not set(g.get("evidence_only", {})) <= {str(n) for n in g["needs"]}:
            errors.append(f"{name}: evidence_only names an issue that is not in needs")
        if issues is not None:
            issue = issues.get(g["issue"])
            if issue is None:
                errors.append(f"{name}: issue #{g['issue']} is not in the export")
            elif set(prerequisites(issue)) != set(g["needs"]):
                errors.append(f"{name}: needs {sorted(g['needs'])}, but #{g['issue']} lists "
                              f"{sorted(prerequisites(issue))}")
    return errors


def empty_signoffs(readme):
    """Rows of the README's "Sign-off" table with an empty cell, and the roles
    it has no row for; None without such a table."""
    if not readme.is_file():
        return None
    section = re.search(r"^## Sign-off\n(.*?)(?=^## |\Z)", readme.read_text(encoding="utf-8"), re.M | re.S)
    if not section:
        return None
    rows = [[c.strip() for c in line.strip().strip("|").split("|")]
            for line in section[1].splitlines() if line.lstrip().startswith("|")]
    if len(rows) < 3:
        return None
    present = {r[0] for r in rows[2:]}
    return [r[0] for r in rows[2:] if not all(r)] + [f"{role} (no such row)" for role in ROLES if role not in present]


def status(root, gate, issues):
    """The checklist as (done, text) pairs."""
    items = []
    for n in gate["needs"]:
        issue = issues.get(n)
        title = issue["title"] if issue else "not in the export"
        done = bool(issue) and resolved(issue)
        only = gate.get("evidence_only", {}).get(str(n))
        if only and not done:
            found = (root / only).is_file()
            items.append((found, f"prerequisite #{n}, unresolved, by its emulator evidence only "
                                 f"({only}{'' if found else ', which is missing'}): {title}"))
        else:
            items.append((done, f"prerequisite #{n}: {title}"))
    for c in gate["command"]:
        items.append(((root / c["path"]).is_file(), f"{c['kind']} tool {c['path']}"))
    folder = root / gate["evidence"]
    for a in gate["artifacts"]:
        path = folder / a
        if path.is_file():
            items.append((True, f"{gate['evidence']}/{a}  sha256 {hashlib.sha256(path.read_bytes()).hexdigest()}"))
        else:
            items.append((False, f"{gate['evidence']}/{a}"))
    if any(c["kind"] == "physical" for c in gate["command"]) or any(
            e.startswith("physical") for e in gate["environment"]):
        physical = root / "evidence" / "physical" / gate["id"].lower()
        items.append((any(physical.glob("*/record.json")), f"physical records in {physical.relative_to(root)}/"))
    unsigned = empty_signoffs(folder / "README.md")
    if unsigned is None:
        items.append((False, "a \"Sign-off\" table in the evidence README"))
    else:
        items += [(False, f"sign-off by a person: {row}") for row in unsigned]
        if not unsigned:
            items.append((True, "sign-off table filled; a person still has to check it"))
    if "independent_reviewer" in gate:
        named = unsigned is not None and re.search(
            r"^\| *Independent reviewer *\|(?: *[^| ][^|]*\|)+ *$",
            (folder / "README.md").read_text(encoding="utf-8"), re.M)
        items.append((bool(named), f"independent reviewer ({gate['independent_reviewer']})"))
    return items


def roots(issues, evidence_only=()):
    """For each open issue, the unresolved issues that block it and that
    nothing unresolved blocks; an issue nothing blocks is its own root. An
    issue closed as not planned is a root: nobody is working towards it.
    `evidence_only` holds (issue, prerequisite) pairs that need the
    prerequisite's evidence, which is there, but not its closing."""
    is_open = {n for n, i in issues.items() if i["state"] == "open"}
    memo = {}

    def walk(n, path):
        if n in path:
            raise Usage(f"the prerequisites form a cycle: {' -> '.join(f'#{p}' for p in (*path, n))}")
        if n not in memo:
            blockers = [p for p in prerequisites(issues[n])
                        if not resolved(issues[p]) and (n, p) not in evidence_only] if n in is_open else []
            memo[n] = frozenset().union(*(walk(p, (*path, n)) for p in blockers)) if blockers else frozenset({n})
        return memo[n]

    return {n: sorted(walk(n, ())) for n in sorted(is_open)}


def main(argv):
    parser = argparse.ArgumentParser(description="Gate checklists (governance/gates.toml)")
    parser.add_argument("command", choices=("check", "status", "roots"))
    parser.add_argument("gate", nargs="?")
    parser.add_argument("--issues")
    parser.add_argument("--root", type=Path, default=ROOT)
    args = parser.parse_args(argv)
    try:
        issues = load_issues(args.root, args.issues) if args.issues else None
        if args.command != "check" and issues is None:
            raise Usage(f"{args.command} needs --issues")
        gates = load_gates(args.root)
        if args.command == "roots":
            only = {(g["issue"], int(n)) for g in gates for n, path in g.get("evidence_only", {}).items()
                    if (args.root / path).is_file()}
            for n, blocked_by in roots(issues, only).items():
                print(f"#{n}: " + ("nothing open blocks it" if blocked_by == [n]
                                   else " ".join(f"#{b}" for b in blocked_by)))
            return 0
        if args.command == "check":
            errors = check(args.root, gates, issues)
            print("\n".join(errors) or f"gates: ok ({len(gates)} gates)")
            return 1 if errors else 0
        chosen = [g for g in gates if args.gate in (None, g["id"])]
        if not chosen:
            raise Usage(f"no gate {args.gate}")
        missing = 0
        for g in chosen:
            items = status(args.root, g, issues)
            missing += sum(not done for done, _ in items)
            print(f"## {g['id']} ({g['kos']}, #{g['issue']}): {g['title']}\n")
            print("\n".join(f"- [{'x' if done else ' '}] {text}" for done, text in items) + "\n")
        print(f"{missing} item(s) missing. This list shows what is missing; it does not show that a gate passed.")
        return 1 if missing else 0
    except Usage as error:
        print(f"gates.py: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
