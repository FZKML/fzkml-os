#!/usr/bin/env python3
"""KOS-014: the KOS ID registry (governance/kos-registry.json) and its checks.

    kos_registry.py check [--registry FILE] [--issues EXPORT] [--upstream EXPORT]
    kos_registry.py write --issues EXPORT [--registry FILE]

`check` without exports checks the registry file alone: ID format,
uniqueness of IDs and issue numbers, retired IDs not reused, ordering, and
no clash with FZKML/fzkml's ID namespaces (its OS-01...OS-36 plan IDs among
them). With `--issues`, an export of this repository's issues
(`gh api 'repos/FZKML/fzkml-os/issues?state=all&per_page=100' --paginate
--slurp`), it also checks the registry against GitHub: every entry names an
issue whose title starts with its ID, and every issue titled with a KOS ID is
registered under that number. With `--upstream`, an export of FZKML/fzkml's
issues (the same REST form, or search results), it checks that no upstream
title uses a KOS ID, and warns about upstream plan IDs missing from the
reserved list.

`write` adds issues titled with an unregistered KOS ID to the registry. It
never renumbers or removes an entry.

Exit codes: 0 ok, 1 violation (invalid registry, or the registry disagrees
with an export), 2 usage or unreadable input (including an export that is
an API error body or empty, which must never count as zero issues).
Standard library only.
"""

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_REGISTRY = ROOT / "governance" / "kos-registry.json"
TITLE_ID = re.compile(r"^(KOS-[0-9]{3})\b")
ANY_KOS = re.compile(r"\bKOS-[0-9]{3}\b")
UPSTREAM_PLAN_ID = re.compile(r"\[(OS-[0-9]{2})\]")
TOP_KEYS = {"schema_version", "repository", "prefix", "id_pattern", "upstream", "retired", "entries"}
UPSTREAM_KEYS = {"repository", "coordination", "reserved_prefixes", "reserved_ids", "snapshot"}


class Usage(Exception):
    pass


def load_json(path):
    try:
        return json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise Usage(f"{path}: {error}") from error


def issues_from(export, what="export"):
    """Flattens a REST export (a list, or a list of pages from --slurp) or a
    search result ({"items": [...]}, or a list of such pages). Pull requests
    are dropped. An API error body ({"message": ...}), an empty export or an
    item that is not an issue is a Usage error, never zero issues: a failed
    download must not read as a clean result."""
    if isinstance(export, dict):
        if "items" not in export:
            message = export.get("message", "no `items` key")
            raise Usage(f"{what} is not an issue export: {message}")
        export = export["items"]
    if not isinstance(export, list):
        raise Usage(f"{what} is not an issue export: {type(export).__name__}")
    flat = []
    for item in export:
        if isinstance(item, list):
            flat.extend(item)
        elif isinstance(item, dict) and "items" in item:
            flat.extend(item["items"])
        elif isinstance(item, dict) and "message" in item and "number" not in item:
            raise Usage(f"{what} contains an API error: {item['message']}")
        else:
            flat.append(item)
    for item in flat:
        if not isinstance(item, dict) or not isinstance(item.get("number"), int) or "title" not in item:
            raise Usage(f"{what} has an item that is not an issue: {str(item)[:80]}")
    if not flat:
        raise Usage(f"{what} is empty; an issue export always has at least one issue")
    return [i for i in flat if "pull_request" not in i]


def check_registry(registry):
    errors = []
    if not isinstance(registry, dict):
        return ["registry is not a JSON object"]
    if set(registry) != TOP_KEYS:
        errors.append(f"top-level keys must be exactly {sorted(TOP_KEYS)}, got {sorted(registry)}")
        return errors
    if registry["schema_version"] != 1:
        errors.append("schema_version must be 1")
    if registry["prefix"] != "KOS" or registry["id_pattern"] != "^KOS-[0-9]{3}$":
        errors.append("prefix must be KOS and id_pattern ^KOS-[0-9]{3}$")
    pattern = re.compile(r"^KOS-[0-9]{3}$")

    upstream = registry["upstream"]
    if not isinstance(upstream, dict) or set(upstream) != UPSTREAM_KEYS:
        errors.append(f"upstream keys must be exactly {sorted(UPSTREAM_KEYS)}")
        upstream = {"reserved_prefixes": [], "reserved_ids": []}
    prefixes = upstream["reserved_prefixes"]
    reserved = upstream["reserved_ids"]
    if registry["prefix"] in prefixes:
        errors.append(f"prefix {registry['prefix']} is one of upstream's prefixes")
    if len(set(reserved)) != len(reserved):
        errors.append("upstream reserved_ids has duplicates")
    upstream_id = re.compile(r"^(" + "|".join(map(re.escape, prefixes)) + r")-[0-9]+$") if prefixes else None

    entries = registry["entries"]
    retired = registry["retired"]
    if not isinstance(entries, list) or not isinstance(retired, list):
        return errors + ["entries and retired must be lists"]
    ids, numbers = {}, {}
    for position, entry in enumerate(entries):
        where = f"entries[{position}]"
        if not isinstance(entry, dict) or set(entry) != {"id", "issue"}:
            errors.append(f"{where}: must have exactly the keys id and issue")
            continue
        kos_id, number = entry["id"], entry["issue"]
        if not isinstance(kos_id, str) or not pattern.match(kos_id):
            errors.append(f"{where}: id {kos_id!r} does not match ^KOS-[0-9]{{3}}$")
            continue
        if not isinstance(number, int) or isinstance(number, bool) or number < 1:
            errors.append(f"{where}: issue {number!r} is not a positive integer")
            continue
        if kos_id in ids:
            errors.append(f"{kos_id} is registered twice (issues #{ids[kos_id]} and #{number})")
        if number in numbers:
            errors.append(f"issue #{number} carries two IDs ({numbers[number]} and {kos_id})")
        ids.setdefault(kos_id, number)
        numbers.setdefault(number, kos_id)
        if kos_id in reserved or (upstream_id and upstream_id.match(kos_id)):
            errors.append(f"{kos_id} collides with an upstream ID")
    order = [e.get("id") for e in entries if isinstance(e, dict)]
    if order != sorted(order):
        errors.append("entries must be sorted by id")

    seen_retired = set()
    for position, entry in enumerate(retired):
        if not isinstance(entry, dict) or set(entry) != {"id", "issue", "reason"}:
            errors.append(f"retired[{position}]: must have exactly the keys id, issue and reason")
            continue
        if entry["id"] in seen_retired:
            errors.append(f"{entry['id']} is retired twice")
        seen_retired.add(entry["id"])
        if entry["id"] in ids:
            errors.append(f"{entry['id']} is retired and must not be reused")
    return errors


def check_issues(registry, issues):
    errors = []
    by_number = {i.get("number"): i for i in issues}
    registered = {e["id"]: e["issue"] for e in registry["entries"]}
    retired = {e["id"] for e in registry["retired"]}
    for kos_id, number in registered.items():
        issue = by_number.get(number)
        if issue is None:
            errors.append(f"{kos_id}: issue #{number} is not in the export (or is a pull request)")
            continue
        match = TITLE_ID.match(issue.get("title", ""))
        if not match or match.group(1) != kos_id:
            errors.append(f"{kos_id}: issue #{number} is titled {issue.get('title')!r}")
    for issue in sorted(issues, key=lambda i: i.get("number", 0)):
        match = TITLE_ID.match(issue.get("title", ""))
        if not match:
            continue
        kos_id, number = match.group(1), issue["number"]
        if kos_id in retired:
            errors.append(f"issue #{number} reuses retired ID {kos_id}")
        elif registered.get(kos_id) != number:
            if kos_id in registered:
                errors.append(f"issue #{number} reuses {kos_id}, registered to #{registered[kos_id]}")
            else:
                errors.append(f"issue #{number} uses {kos_id}, which is not registered (run write)")
    return errors


def check_upstream(registry, issues):
    errors, warnings = [], []
    reserved = set(registry["upstream"]["reserved_ids"])
    for issue in issues:
        title = issue.get("title", "")
        if ANY_KOS.search(title):
            errors.append(f"upstream issue #{issue.get('number')} uses a KOS ID: {title!r}")
        for plan_id in UPSTREAM_PLAN_ID.findall(title):
            if plan_id not in reserved:
                warnings.append(f"upstream plan ID {plan_id} (#{issue.get('number')}) is not in reserved_ids")
    return errors, sorted(set(warnings))


def write(registry_path, issues):
    registry = load_json(registry_path)
    errors = check_registry(registry)
    if errors:
        raise Usage("registry is invalid; fix it before writing:\n  " + "\n  ".join(errors))
    registered = {e["id"] for e in registry["entries"]} | {e["id"] for e in registry["retired"]}
    taken = {e["issue"] for e in registry["entries"]}
    added = []
    for issue in sorted(issues, key=lambda i: i["number"]):
        match = TITLE_ID.match(issue.get("title", ""))
        if match and match.group(1) not in registered and issue["number"] not in taken:
            registry["entries"].append({"id": match.group(1), "issue": issue["number"]})
            registered.add(match.group(1))
            added.append(match.group(1))
    registry["entries"].sort(key=lambda e: e["id"])
    Path(registry_path).write_text(json.dumps(registry, indent=2) + "\n", encoding="utf-8")
    print(f"added {len(added)} entries" + (f": {', '.join(added)}" if added else ""))


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    check = sub.add_parser("check")
    check.add_argument("--registry", default=DEFAULT_REGISTRY)
    check.add_argument("--issues")
    check.add_argument("--upstream")
    writer = sub.add_parser("write")
    writer.add_argument("--registry", default=DEFAULT_REGISTRY)
    writer.add_argument("--issues", required=True)
    try:
        args = parser.parse_args(argv)
    except SystemExit as exit_:
        return 2 if exit_.code else 0
    try:
        if args.command == "write":
            write(args.registry, issues_from(load_json(args.issues), "issue export"))
            return 0
        registry = load_json(args.registry)
        errors = check_registry(registry)
        warnings = []
        if not errors and args.issues:
            errors += check_issues(registry, issues_from(load_json(args.issues), "issue export"))
        if not errors and args.upstream:
            upstream_errors, warnings = check_upstream(registry, issues_from(load_json(args.upstream), "upstream export"))
            errors += upstream_errors
    except Usage as error:
        print(f"usage error: {error}", file=sys.stderr)
        return 2
    for warning in warnings:
        print(f"warning: {warning}")
    for error in errors:
        print(f"error: {error}")
    if errors:
        print(f"KOS registry: {len(errors)} violation(s)")
        return 1
    scope = ["registry"] + (["issues"] if args.issues else []) + (["upstream"] if args.upstream else [])
    print(f"KOS registry: ok ({len(registry['entries'])} IDs; checked {', '.join(scope)})")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
