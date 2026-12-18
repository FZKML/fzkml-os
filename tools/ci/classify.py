#!/usr/bin/env python3
"""Choose the CI lanes a pull request needs from the files merging it changes.

Run by .github/workflows/ci.yml; tested by tools/ci/test_classify.py.

    python3 -I tools/ci/classify.py BASE HEAD [--github-output FILE]
    python3 -I tools/ci/classify.py --all REASON [--github-output FILE]

What merging changes is the base tip against `git merge-tree` of base and
head: right with several merge bases, renames counted as delete plus add,
deletions included. Each changed path selects lanes by the rules below; a
PR touching several areas gets the union. Coverage falls back to every lane
when the answer could be wrong: a path no rule knows, a change to the CI
definition or this classifier, a merge conflict, or any git error.

Prints a JSON object and, with --github-output, writes `lanes=<json>` and
one `<lane>=true|false` line per lane for the workflow.
"""

from __future__ import annotations

import fnmatch
import json
import subprocess
import sys

# Every lane, in display order. The workflow runs those it has; a lane the
# base branch has no workflow for yet is reported as selected but absent.
LANES = (
    "build",        # os-build: fmt, Clippy, host tests, guest builds
    "qemu",         # os-qemu: boots under QEMU on both firmware paths
    "test-matrix",  # test-matrix: evidence records and docs/hardware matrix
    "fixtures",     # os-fixtures: pilot-a1 fixtures and the native verifier
    "deps",         # os-deps: dependency ledger and cargo-deny (KOS-009)
    "unsafe",       # os-unsafe: unsafe policy, inventory, gate tests (KOS-008)
    "fuzz",         # os-fuzz: short parser fuzzing (KOS-102)
    "image",        # os-image: the disk image both loaders boot (KOS-105)
    "kernel",       # os-kernel: in-kernel tests on both boot paths (KOS-202)
)

FULL = "*"

# (pattern, lanes). fnmatch patterns on repository paths; `*` also matches
# `/`. Every matching rule adds its lanes. FULL selects every lane.
RULES: tuple[tuple[str, tuple[str, ...]], ...] = (
    # The CI definition itself, this classifier included.
    (".github/workflows/*", (FULL,)),
    (".github/actions/*", (FULL,)),
    ("tools/ci/classify.py", (FULL,)),
    ("tools/ci/test_classify.py", (FULL,)),
    # Toolchain, workspace manifests and lockfile reach every build.
    ("Cargo.toml", (FULL,)),
    ("Cargo.lock", (FULL,)),
    ("rust-toolchain.toml", (FULL,)),
    (".cargo/*", (FULL,)),
    # What a checkout writes: every file of every build.
    (".gitattributes", (FULL,)),
    ("*/.gitattributes", (FULL,)),
    ("rustfmt.toml", ("build",)),
    ("deny.toml", ("deps",)),
    # Lane scripts select their own lane.
    ("tools/ci/os-build.sh", ("build",)),
    # Machine-level acceptance checkers: run by os-build (freestanding check,
    # checker tests) and os-kernel (boot milestones).
    ("tools/ci/freestanding.py", ("build",)),
    ("tools/ci/test_acceptance.py", ("build",)),
    ("tools/ci/milestones.py", ("build", "kernel")),
    ("tools/ci/os-qemu.sh", ("qemu",)),
    ("tools/ci/screenshot.py", ("qemu",)),
    ("tools/ci/test-matrix.sh", ("test-matrix",)),
    ("tools/ci/os-fixtures.sh", ("fixtures",)),
    ("tools/ci/fixtures-negative.sh", ("fixtures",)),
    ("tools/ci/governance.sh", ()),
    ("tools/ci/governance-negative.sh", ()),
    ("tools/ci/os-deps.sh", ("deps",)),
    ("tools/ci/deps-negative.sh", ("deps",)),
    ("tools/ci/deps-tool-negative.sh", ("deps",)),
    ("tools/ci/unsafe-*", ("unsafe",)),
    ("tools/ci/os-fuzz.sh", ("fuzz",)),
    ("tools/ci/os-image.sh", ("image",)),
    ("tools/ci/os-kernel.sh", ("kernel",)),
    # Code that runs on the machine: kernel, loaders, drivers, services.
    ("kernel/*", ("build", "qemu", "image", "kernel", "unsafe")),
    ("boot/*", ("build", "qemu", "image", "kernel", "unsafe")),
    ("drivers/*", ("build", "qemu", "image", "kernel", "unsafe")),
    ("services/*", ("build", "qemu", "image", "kernel", "unsafe")),
    ("userland/*", ("build", "qemu", "image", "kernel", "unsafe")),
    # Shared crates: built for host and guest, linked by the kernel.
    ("crates/*", ("build", "qemu", "image", "kernel", "unsafe")),
    ("crates/*/Cargo.toml", ("deps",)),
    # Parsers of untrusted input get their corpora and a short fuzz run.
    ("crates/fzkml-boot-info/*", ("fuzz",)),
    ("crates/fzkml-elf/*", ("fuzz",)),
    ("crates/fzkml-acpi/*", ("fuzz",)),
    ("crates/*/fuzz/*", ("fuzz",)),
    # Host tools.
    ("tools/qemu/*", ("build", "qemu", "image", "kernel")),
    ("tools/mkimage/*", ("build", "qemu", "image", "kernel")),
    ("tools/symbolize/*", ("build", "kernel")),
    ("tools/unsafe-audit/*", ("build", "unsafe")),
    ("tools/deps-ledger/*", ("build", "deps")),
    ("tools/matrix/*", ("test-matrix",)),
    ("tools/governance/*", ()),
    ("tools/fixtures/*", ("fixtures",)),
    ("tools/porting/*", ("fixtures",)),
    ("tools/hardware/*", ("test-matrix",)),
    ("tools/README.md", ()),
    # Tests and their stubs boot under QEMU.
    ("tests/*", ("build", "qemu", "kernel")),
    ("tests/stubs/*", ("unsafe",)),
    # Data checked by lanes.
    ("fixtures/*", ("fixtures",)),
    ("evidence/*", ("test-matrix",)),
    ("schemas/*", ("qemu", "kernel", "test-matrix", "fixtures")),
    ("docs/hardware/*", ("test-matrix",)),
    ("docs/porting/*", ("fixtures",)),
    ("unsafe-inventory.txt", ("unsafe",)),
    ("governance/unsafe-allowlist.toml", ("unsafe",)),
    ("governance/allowed_signers", ("unsafe",)),
    ("compliance/*", ("deps",)),
    # Documentation and project governance: the always-running governance
    # workflow checks these; no lane needed.
    ("docs/*", ()),
    ("governance/*", ()),
    (".github/ISSUE_TEMPLATE/*", ()),
    (".github/pull_request_template.md", ()),
    ("*.md", ()),
    ("DCO", ()),
    ("LICENSE", ()),
    (".gitignore", ()),
)


def lanes_for(path: str) -> tuple[set[str], bool]:
    """The lanes one path selects, and whether any rule knew it."""
    lanes: set[str] = set()
    known = False
    for pattern, selected in RULES:
        if fnmatch.fnmatchcase(path, pattern):
            known = True
            lanes.update(selected)
    return lanes, known


def classify(paths: list[str]) -> dict:
    """Lanes for a list of changed paths, with the reason for each."""
    reasons: dict[str, list[str]] = {lane: [] for lane in LANES}
    full_reasons: list[str] = []
    for path in paths:
        lanes, known = lanes_for(path)
        if not known:
            full_reasons.append(f"no rule for {path}")
        elif FULL in lanes:
            full_reasons.append(f"{path} changes CI or the whole build")
        for lane in lanes - {FULL}:
            reasons[lane].append(path)
    return result(full_reasons, reasons, paths)


def result(full_reasons: list[str], reasons: dict[str, list[str]], paths: list[str]) -> dict:
    full = bool(full_reasons)
    return {
        "full": full,
        "full_reasons": full_reasons,
        "changed": len(paths),
        "lanes": {lane: full or bool(reasons[lane]) for lane in LANES},
        "why": {
            lane: (["full coverage"] if full else reasons[lane][:5]) for lane in LANES
        },
    }


def everything(reason: str) -> dict:
    return result([reason], {lane: [] for lane in LANES}, [])


def git(*args: str) -> str:
    return subprocess.run(
        ["git", *args], check=True, capture_output=True, text=True
    ).stdout


def changed_paths(base: str, head: str) -> list[str] | str:
    """Paths merging `head` into `base` changes, or a reason it is unknown."""
    try:
        out = subprocess.run(
            ["git", "merge-tree", "--write-tree", "--no-messages", base, head],
            capture_output=True,
            text=True,
        )
        if out.returncode != 0:
            return f"merging {head[:7]} into {base[:7]} conflicts"
        merged = out.stdout.split("\n", 1)[0].strip()
        diff = git("diff", "--name-only", "--no-renames", "-z", base, merged)
    except (OSError, subprocess.CalledProcessError) as e:
        return f"git failed: {e}"
    return [p for p in diff.split("\0") if p]


def main(argv: list[str]) -> int:
    args = argv[1:]
    output = None
    if "--github-output" in args:
        i = args.index("--github-output")
        output = args[i + 1]
        del args[i : i + 2]
    if len(args) == 2 and args[0] == "--all":
        verdict = everything(args[1])
    elif len(args) == 2:
        paths = changed_paths(args[0], args[1])
        verdict = everything(paths) if isinstance(paths, str) else classify(paths)
    else:
        print(__doc__, file=sys.stderr)
        return 2
    print(json.dumps(verdict, indent=2))
    if output:
        with open(output, "a", encoding="utf-8") as f:
            f.write(f"lanes={json.dumps(verdict)}\n")
            for lane, on in verdict["lanes"].items():
                f.write(f"{lane}={'true' if on else 'false'}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
