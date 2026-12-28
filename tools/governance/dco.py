#!/usr/bin/env python3
"""KOS-014: Developer Certificate of Origin sign-off check, as upstream's.

    dco.py BASE HEAD [--enforce]

For every commit in BASE..HEAD, the author and every `Co-authored-by`
identity need a `Signed-off-by` trailer with the same email address (compared
case-insensitively), as FZKML/fzkml's `scripts/check_dco.py` requires. One
exemption, also upstream's (FZKML/fzkml#312): an unsigned two-parent merge
whose tree equals the automatic merge of its parents, which is what GitHub's
"Update branch" produces on a conflict-free branch. A merge with a conflict
resolution is not exempt.

An AI agent cannot certify the DCO (CONTRIBUTING.md): its `Co-authored-by`
line needs no sign-off, and a commit it authored is reported as certified by
the maintainer's merge, not as signed, even with a trailer in its own name.

Without --enforce the result is reported and the exit code is 0: CONTRIBUTING
explains why enforcement waits for a maintainer decision. With --enforce a
missing sign-off exits 1. Exit 2 is a usage or git error.
Standard library only; needs git 2.38 or later (merge-tree --write-tree).
"""

import re
import subprocess
import sys

IDENTITY = re.compile(r"^(?P<name>.*?)\s*<(?P<email>[^<>\s]+)>\s*$")

# The address the project's AI agents commit with.
AGENTS = {"noreply@anthropic.com"}


class GitError(Exception):
    pass


def git(*args, check=True):
    result = subprocess.run(["git", *args], capture_output=True, text=True)
    if check and result.returncode != 0:
        raise GitError(f"git {' '.join(args)}: {result.stderr.strip()}")
    return result


def trailers(commit):
    message = git("show", "-s", "--format=%B", commit).stdout
    parsed = subprocess.run(
        ["git", "interpret-trailers", "--parse"], input=message, capture_output=True, text=True
    ).stdout
    found = []
    for line in parsed.splitlines():
        key, _, value = line.partition(":")
        found.append((key.strip().casefold(), value.strip()))
    return found


def email(identity):
    match = IDENTITY.match(identity)
    return match.group("email").casefold() if match else None


def clean_automatic_merge(commit, parents):
    if len(parents) != 2:
        return False
    merged = git("merge-tree", "--write-tree", parents[0], parents[1], check=False)
    if merged.returncode != 0:
        return False
    tree = git("show", "-s", "--format=%T", commit).stdout.strip()
    return merged.stdout.splitlines()[0].strip() == tree


def check(base, head):
    """Returns a list of (commit, subject, missing identities, note)."""
    rows = []
    commits = git("rev-list", "--reverse", f"{base}..{head}").stdout.split()
    for commit in commits:
        info = git("show", "-s", "--format=%P%n%an <%ae>%n%s", commit).stdout.splitlines()
        parents, author, subject = info[0].split(), info[1], info[2] if len(info) > 2 else ""
        found = trailers(commit)
        signed = {email(v) for k, v in found if k == "signed-off-by"} - {None}
        by_agent = email(author) in AGENTS
        required = [author] + [v for k, v in found if k == "co-authored-by"]
        missing = [identity for identity in required if email(identity) not in signed | AGENTS]
        note = "agent-made: certified by the maintainer's merge" if by_agent else ""
        if missing and not signed and clean_automatic_merge(commit, parents):
            missing, note = [], "clean automatic merge (exempt)"
        rows.append((commit, subject, missing, note))
    return rows


def main(argv):
    enforce = "--enforce" in argv
    args = [a for a in argv if a != "--enforce"]
    if len(args) != 2:
        print(__doc__.split("\n\n")[1], file=sys.stderr)
        return 2
    try:
        rows = check(*args)
    except GitError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    failing = [row for row in rows if row[2]]
    print("| Commit | Subject | Missing sign-off |")
    print("|---|---|---|")
    for commit, subject, missing, note in rows:
        status = ", ".join(f"`{m}`" for m in missing) if missing else (note or "none")
        print(f"| `{commit[:12]}` | {subject.replace('|', '/')} | {status} |")
    agent_made = sum(1 for row in rows if row[3].startswith("agent-made"))
    if agent_made:
        print(f"\n{agent_made} commit(s) made by an AI agent: whoever merges certifies them (CONTRIBUTING.md).")
    mode = "enforced" if enforce else "report only (not enforced)"
    print(f"\nDCO: {len(rows)} commit(s), {len(failing)} missing a sign-off; {mode}.")
    return 1 if enforce and failing else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
