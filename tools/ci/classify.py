#!/usr/bin/env python3
"""Choose the CI lanes a pull request needs, and judge whether they ran.

Run by .github/workflows/ci.yml; tested by tools/ci/test_classify.py and
tools/ci/test_ci_contract.py.

    python3 -I tools/ci/classify.py BASE HEAD [--github-output FILE]
    python3 -I tools/ci/classify.py --all REASON [--github-output FILE]
    python3 -I tools/ci/classify.py --check-contract [ROOT]
    python3 -I tools/ci/classify.py --summary

What merging changes is the base tip against `git merge-tree` of base and
head: right with several merge bases, renames counted as delete plus add,
deletions included. Each changed path selects lanes by the rules below; a
PR touching several areas gets the union, and every change takes the ALWAYS
lanes. Coverage falls back to every lane
when the answer could be wrong: a path no rule knows, a change to the CI
definition or this classifier, a merge conflict, or any git error.

Classifying prints a JSON verdict and, with --github-output, writes
`lanes=<json>` and one `<lane>=true|false` line per lane for the workflow.

The lane contract (CONTRACT below) says, for this branch, how each lane is
carried out:

- `called`: a job of ci.yml calls the lane's reusable workflow. When the
  lane is selected its result must be `success`; a missing, failed,
  cancelled or skipped result fails `ci-summary`. When it is not selected
  it must be `skipped`.
- `planned`: the branch has no workflow for the lane yet. A selected
  planned lane is reported as a coverage gap, by name, in every summary.
- `separate`: the lane's workflow runs on its own trigger. `ci-summary`
  names its check but cannot see its result, so the lane gates a merge only
  if the repository also requires that check. No lane is separate today.

`--check-contract` refuses a contract that disagrees with the workflow
files: a called lane without its job, output or `needs` entry, a planned
lane whose workflow exists, a workflow file no entry accounts for, or a job
of a called workflow that could be skipped or fail without failing its lane.
`--summary` is the `ci-summary` job: it reads `needs` (NEEDS) and the
event (EVENT, BASE_SHA, HEAD_SHA), and refuses a malformed, missing,
unexpected or unknown lane state.
"""

from __future__ import annotations

import fnmatch
import json
import os
import pathlib
import subprocess
import sys

# Every lane, in display order. CONTRACT says how this branch runs each.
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
    "repro",        # os-repro: two independent builds, same bytes (KOS-704)
)

# Lanes every change takes, whatever its paths. The dependency ledger and the
# unsafe audit read the whole tree (any manifest, any Rust file, a `.cargo`
# link anywhere), so no path rule can say a change does not concern them.
ALWAYS = ("deps", "unsafe")

FULL = "*"

# How this branch carries out each lane (see the module docstring). Every
# lane has exactly one entry. `workflow` names the file in
# .github/workflows; `check` (separate only) is the job, and so the check
# name, to require; `tracking` (planned only) says where the workflow is
# coming from. A branch that adds a lane's workflow changes its entry here
# in the same commit, or --check-contract fails.
CONTRACT: dict[str, dict[str, str]] = {
    "build": {"state": "called", "workflow": "os-build.yml"},
    "qemu": {"state": "called", "workflow": "os-qemu.yml"},
    "test-matrix": {"state": "called", "workflow": "test-matrix.yml"},
    "fixtures": {"state": "called", "workflow": "os-fixtures.yml"},
    "deps": {"state": "called", "workflow": "os-deps.yml"},
    "unsafe": {"state": "called", "workflow": "os-unsafe.yml"},
    "fuzz": {"state": "called", "workflow": "os-fuzz.yml"},
    "image": {"state": "called", "workflow": "os-image.yml"},
    "kernel": {"state": "called", "workflow": "os-kernel.yml"},
    "repro": {"state": "called", "workflow": "os-repro.yml"},
}

STATES = ("called", "planned", "separate")

# Jobs of a called workflow that may be skipped while the lane still counts
# as passed: (workflow, job) -> why. GitHub reports a called workflow as a
# success when some of its jobs were skipped, so ci-summary cannot see one;
# --check-contract refuses any conditional job not named here.
MAY_SKIP: dict[tuple[str, str], str] = {
    ("os-fixtures.yml", "hosted-baseline"): "weekly and manual runs only; not a pull-request check",
}

# Workflows that are not lanes: checks every pull request gets whatever it
# changes, reported on their own. workflow file -> its job (check) names.
SEPARATE_CHECKS: dict[str, tuple[str, ...]] = {
    # KOS-710: on pull requests, only the seeded parser bugs.
    "os-security.yml": ("seeded-bugs",),
    "governance.yml": ("registry", "dco"),
    # KOS-008: the human unsafe-review decision, kept apart from the
    # os-unsafe inventory check (docs/UNSAFE-POLICY.md). The advisory check
    # reports at once on reviews; it is not one to require.
    "unsafe-review.yml": ("unsafe-review",),
    "unsafe-review-advisory.yml": ("unsafe-review (advisory)",),
}

# Separate checks GitHub must run as the base branch has them, so a pull
# request cannot edit the check that judges it: `pull_request_target` only.
TRUSTED_CHECKS = frozenset({"unsafe-review.yml"})

# The dispatcher itself.
DISPATCHER = "ci.yml"

# Job results GitHub reports in `needs`. Anything else is refused.
RESULTS = ("success", "failure", "cancelled", "skipped")

VERDICT_VERSION = 2

# (pattern, lanes). fnmatch patterns on repository paths; `*` also matches
# `/`. Every matching rule adds its lanes. FULL selects every lane.
RULES: tuple[tuple[str, tuple[str, ...]], ...] = (
    # The CI definition itself, this classifier included.
    (".github/workflows/*", (FULL,)),
    (".github/actions/*", (FULL,)),
    ("tools/ci/classify.py", (FULL,)),
    ("tools/ci/test_classify.py", (FULL,)),
    ("tools/ci/test_ci_contract.py", (FULL,)),
    # Toolchain, workspace manifests and lockfile reach every build.
    ("Cargo.toml", (FULL,)),
    ("Cargo.lock", (FULL,)),
    ("rust-toolchain.toml", (FULL,)),
    (".cargo/*", (FULL,)),
    # What a checkout writes: every file of every build.
    (".gitattributes", (FULL,)),
    ("*/.gitattributes", (FULL,)),
    # Host models of proposed formats (KOS-702, KOS-705), used by no build:
    # only their tests, in os-build, concern them.
    ("tools/ci/*boot_manifest.py", ("build",)),
    ("tools/ci/*tpm_eventlog.py", ("build",)),
    ("tools/ci/testdata/tpm/*", ("build",)),
    ("rustfmt.toml", ("build",)),
    ("deny.toml", ("deps",)),
    # Lane scripts select their own lane.
    ("tools/ci/os-build.sh", ("build",)),
    # Machine-level acceptance checkers: run by os-build (freestanding check,
    # checker tests) and os-kernel (boot milestones).
    ("tools/ci/freestanding.py", ("build",)),
    ("tools/ci/test_acceptance.py", ("build",)),
    ("tools/ci/milestones.py", ("build", "kernel")),
    # One image, one kernel on both firmware paths: run by os-qemu (loader
    # banners) and os-kernel (suite boots); its tests run in os-build.
    ("tools/ci/dual_boot.py", ("build", "qemu", "kernel")),
    ("tools/ci/test_dual_boot.py", ("build",)),
    # BootInfo compared across the boot paths (KOS-110): run by os-kernel; its
    # tests run in os-build. os-qemu uses it through bios_hook.py.
    ("tools/ci/bootinfo_diff.py", ("build", "qemu", "kernel")),
    ("tools/ci/test_bootinfo_diff.py", ("build",)),
    # Damaged images for the loaders' negative tests (KOS-104, KOS-106): run
    # by os-qemu; its tests run in os-build.
    ("tools/ci/damage_image.py", ("build", "qemu")),
    ("tools/ci/test_damage_image.py", ("build",)),
    # Firmware answers for the BIOS loader's tests (KOS-106), the same way.
    ("tools/ci/bios_hook.py", ("build", "qemu")),
    ("tools/ci/test_bios_hook.py", ("build",)),
    # Shared by the lane workflows: failure diagnostics (os-build, os-image,
    # os-qemu, os-kernel) and the pinned QEMU install (os-qemu, os-kernel).
    ("tools/ci/ci-diag.sh", ("build", "qemu", "image", "kernel")),
    ("tools/ci/install-qemu.sh", ("qemu", "kernel")),
    ("tools/ci/os-qemu.sh", ("qemu",)),
    # Failure diagnostics wrapper for the build, QEMU, image and kernel jobs.
    ("tools/ci/ci-diag.sh", ("build", "qemu", "image", "kernel")),
    ("tools/ci/install-qemu.sh", ("qemu", "kernel")),
    # One-image check of the dual-boot runs (os-qemu, os-kernel); its tests
    # run in os-build.
    ("tools/ci/dual_boot.py", ("build", "qemu", "kernel")),
    ("tools/ci/test_dual_boot.py", ("build",)),
    ("tools/ci/screenshot.py", ("qemu",)),
    ("tools/ci/test-matrix.sh", ("test-matrix",)),
    ("tools/ci/os-fixtures.sh", ("fixtures",)),
    ("tools/ci/fixtures-negative.sh", ("fixtures",)),
    ("tools/ci/baseline-negative.sh", ("fixtures",)),
    ("tools/ci/governance.sh", ()),
    ("tools/ci/os-repro.sh", ("repro",)),
    ("tools/ci/governance-negative.sh", ()),
    ("tools/ci/dco-negative.sh", ()),
    # The G2 runs (KOS-312): by hand, once the code they boot is on main.
    ("tools/ci/g2.sh", ()),
    ("tools/ci/os-deps.sh", ("deps",)),
    ("tools/ci/deps-negative.sh", ("deps",)),
    ("tools/ci/deps-tool-negative.sh", ("deps",)),
    ("tools/ci/unsafe-*", ("unsafe",)),
    ("tools/ci/os-fuzz.sh", ("fuzz",)),
    ("tools/ci/fuzz-negative.sh", ("fuzz",)),
    ("tools/ci/os-image.sh", ("image",)),
    ("tools/ci/os-kernel.sh", ("kernel",)),
    # The reproducible build is checked by os-image.
    ("tools/ci/repro.sh", ("image",)),
    ("tools/ci/repro-env.sh", ("image",)),
    # Run by hand for gate G1, by no lane.
    ("tools/ci/g1.sh", ()),
    # Run by os-security.yml: seeded bugs on every pull request, the rest on
    # its schedule.
    ("tools/ci/fuzz-seeded.sh", ()),
    ("tools/ci/fuzz-corpus.sh", ()),
    ("tools/ci/test_fuzz_targets.py", ()),
    ("tools/ci/inventory-diff.sh", ()),
    # Code that runs on the machine: kernel, loaders, drivers, services.
    ("kernel/*", ("build", "qemu", "image", "kernel", "unsafe", "repro")),
    ("boot/*", ("build", "qemu", "image", "kernel", "unsafe", "repro")),
    ("drivers/*", ("build", "qemu", "image", "kernel", "unsafe", "repro")),
    ("services/*", ("build", "qemu", "image", "kernel", "unsafe", "repro")),
    ("userland/*", ("build", "qemu", "image", "kernel", "unsafe", "repro")),
    # Shared crates: built for host and guest, linked by the kernel.
    ("crates/*", ("build", "qemu", "image", "kernel", "unsafe", "repro")),
    ("crates/*/Cargo.toml", ("deps",)),
    # Parsers of untrusted input get their corpora and a short fuzz run.
    ("crates/fzkml-boot-info/*", ("fuzz",)),
    ("crates/fzkml-elf/*", ("fuzz",)),
    ("crates/fzkml-cpio/*", ("fuzz",)),
    ("crates/fzkml-graph/*", ("fuzz",)),
    ("crates/fzkml-model-format/*", ("fuzz",)),
    ("crates/fzkml-tensor/*", ("fuzz",)),
    ("crates/fzkml-package/*", ("fuzz",)),
    ("crates/fzkml-link/*", ("fuzz",)),
    ("crates/fzkml-supervise/*", ("fuzz",)),
    ("crates/fzkml-acpi/*", ("fuzz",)),
    ("crates/fzkml-syscall/*", ("fuzz",)),
    ("crates/fzkml-abi/*", ("fuzz",)),
    ("crates/fzkml-pci/*", ("fuzz",)),
    ("crates/fzkml-virtio/*", ("fuzz",)),
    ("crates/*/fuzz/*", ("fuzz",)),
    # Host tools.
    ("tools/qemu/*", ("build", "qemu", "image", "kernel")),
    ("tools/crashdisk/*", ("build", "qemu")),
    ("tools/qtest/*", ("build", "qemu")),
    ("tools/mkimage/*", ("build", "qemu", "image", "kernel", "repro")),
    ("tools/symbolize/*", ("build", "kernel")),
    ("tools/unsafe-audit/*", ("build", "unsafe")),
    # os-fuzz and os-kernel take the nightly and cargo-fuzz versions from the
    # ledger, through this tool.
    ("tools/deps-ledger/*", ("build", "deps", "fuzz", "kernel")),
    ("tools/matrix/*", ("test-matrix",)),
    ("tools/governance/*", ()),
    ("tools/fixtures/*", ("fixtures",)),
    ("tools/porting/*", ("fixtures",)),
    ("tools/hardware/*", ("test-matrix",)),
    # The Python reference of the AI crates: os-build.sh checks its vectors.
    ("tools/ai/*", ("build",)),
    # verify_vectors.py runs by hand until upstream's verifier has a pin
    # (KOS-316). os-build.sh tests round_outcome.py and what it recorded.
    ("tools/conformance/*", ("build",)),
    ("tools/README.md", ()),
    # Tests and their stubs boot under QEMU.
    ("tests/*", ("build", "qemu", "kernel")),
    ("tests/stubs/*", ("unsafe",)),
    ("tests/services/*", ("unsafe",)),
    # Data checked by lanes.
    ("fixtures/*", ("fixtures",)),
    ("fixtures/rounds/*", ("build",)),
    ("evidence/*", ("test-matrix",)),
    ("schemas/*", ("qemu", "kernel", "test-matrix", "fixtures")),
    ("docs/hardware/*", ("test-matrix",)),
    ("docs/porting/*", ("fixtures",)),
    # fzkml-abi's test compares these two ADRs' tables with its constants.
    ("docs/adr/0007-capabilities.md", ("build",)),
    ("docs/adr/0008-process-and-ipc-abi.md", ("build",)),
    ("unsafe-inventory.txt", ("unsafe",)),
    ("governance/unsafe-allowlist.toml", ("unsafe",)),
    ("governance/allowed_signers", ("unsafe",)),
    ("compliance/*", ("deps",)),
    ("compliance/dependencies.toml", ("fuzz", "kernel")),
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
    for lane in ALWAYS:
        reasons[lane] = reasons[lane] or ["every change"]
    return result(full_reasons, reasons, paths)


def result(full_reasons: list[str], reasons: dict[str, list[str]], paths: list[str]) -> dict:
    full = bool(full_reasons)
    return {
        "version": VERDICT_VERSION,
        "mode": "diff",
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


# ---------------------------------------------------------------------------
# Workflow files, read just far enough to check them against CONTRACT. Not a
# YAML parser: it reads the subset these files use (block mappings, inline
# scalars, `[a, b]` lists) and refuses what it does not understand rather
# than guess.


def _strip(value: str) -> str:
    value = value.split(" #", 1)[0].strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "'\"":
        value = value[1:-1]
    return value


def triggers(text: str) -> set[str]:
    """The event names under the top-level `on:` key."""
    found: set[str] = set()
    inside = False
    for line in text.splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if not line.startswith(" "):
            inside = line.rstrip() in ("on:", '"on":', "'on':")
            continue
        if inside and line.startswith("  ") and not line.startswith("   "):
            found.add(line.strip().split(":", 1)[0])
    return found


def jobs(text: str) -> dict[str, dict]:
    """Top-level jobs: id -> {key: scalar, 'outputs': {name: scalar}}."""
    result: dict[str, dict] = {}
    inside = False
    job: dict | None = None
    block: str | None = None
    for line in text.splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        indent = len(line) - len(line.lstrip(" "))
        if indent == 0:
            inside = line.rstrip() == "jobs:"
            job = None
            continue
        if not inside:
            continue
        key, _, value = line.strip().partition(":")
        if indent == 2:
            job = result.setdefault(key, {"outputs": {}})
            block = None
        elif indent == 4 and job is not None:
            block = key if not value.strip() else None
            if value.strip():
                job[key] = _strip(value)
        elif indent == 6 and job is not None and block == "outputs":
            job["outputs"][key] = _strip(value)
    return result


def needs_list(value: str) -> list[str]:
    value = value.strip()
    if value.startswith("[") and value.endswith("]"):
        return [v.strip() for v in value[1:-1].split(",") if v.strip()]
    return [value] if value else []


def check_contract(root: str | pathlib.Path,
                   contract: dict[str, dict[str, str]] | None = None) -> list[str]:
    """Everything on which CONTRACT and the branch's workflows disagree."""
    contract = CONTRACT if contract is None else contract
    wf_dir = pathlib.Path(root, ".github", "workflows")
    errors: list[str] = []

    if set(contract) != set(LANES):
        errors.append(f"contract lanes {sorted(contract)} differ from LANES {sorted(LANES)}")
    for lane, entry in contract.items():
        state = entry.get("state")
        if state not in STATES:
            errors.append(f"{lane}: unknown state {state!r}")
        if not entry.get("workflow", "").endswith(".yml"):
            errors.append(f"{lane}: no workflow file named")
        if state == "planned" and not entry.get("tracking"):
            errors.append(f"{lane}: planned without a tracking reference")
        if state == "separate" and not entry.get("check"):
            errors.append(f"{lane}: separate without the check name to require")

    try:
        dispatcher = (wf_dir / DISPATCHER).read_text(encoding="utf-8")
    except OSError as e:
        return errors + [f"cannot read {DISPATCHER}: {e}"]
    ci_jobs = jobs(dispatcher)
    called = [lane for lane in LANES if contract.get(lane, {}).get("state") == "called"]

    want_jobs = {"classify", "ci-summary", *called}
    for extra in sorted(set(ci_jobs) - want_jobs):
        errors.append(f"{DISPATCHER}: job {extra!r} is not a called lane in the contract")
    for missing in sorted(want_jobs - set(ci_jobs)):
        errors.append(f"{DISPATCHER}: no job {missing!r}")

    outputs = ci_jobs.get("classify", {}).get("outputs", {})
    if outputs.get("lanes") != "${{ steps.classify.outputs.lanes }}":
        errors.append(f"{DISPATCHER}: classify does not output the verdict as `lanes`")
    summary = ci_jobs.get("ci-summary", {})
    if sorted(needs_list(summary.get("needs", ""))) != sorted(["classify", *called]):
        errors.append(f"{DISPATCHER}: ci-summary needs {needs_list(summary.get('needs', ''))}, "
                      f"not classify plus the called lanes {called}")
    if summary.get("if") != "always()":
        errors.append(f"{DISPATCHER}: ci-summary must run always()")

    for lane in called:
        wf = contract[lane]["workflow"]
        job = ci_jobs.get(lane, {})
        if outputs.get(lane) != f"${{{{ steps.classify.outputs.{lane} }}}}":
            errors.append(f"{DISPATCHER}: classify does not output {lane!r}")
        if job and needs_list(job.get("needs", "")) != ["classify"]:
            errors.append(f"{DISPATCHER}: job {lane!r} must need only classify")
        if job and job.get("if") != f"needs.classify.outputs.{lane} == 'true'":
            errors.append(f"{DISPATCHER}: job {lane!r} must run exactly when {lane} is selected")
        if job and job.get("uses") != f"./.github/workflows/{wf}":
            errors.append(f"{DISPATCHER}: job {lane!r} must call ./.github/workflows/{wf}")
        path = wf_dir / wf
        if not path.is_file():
            errors.append(f"{lane}: called, but {wf} does not exist")
            continue
        on = triggers(path.read_text(encoding="utf-8"))
        if "workflow_call" not in on:
            errors.append(f"{lane}: {wf} has no workflow_call trigger")
        if on & {"pull_request", "pull_request_target", "push"}:
            errors.append(f"{lane}: {wf} also runs on its own; a called lane runs only via {DISPATCHER}")
        for name, body in jobs(path.read_text(encoding="utf-8")).items():
            if body.get("if", "always()") != "always()" and (wf, name) not in MAY_SKIP:
                errors.append(f"{lane}: {wf} job {name!r} is conditional; skipped, it would "
                              "still count as passed")

    # `continue-on-error` turns a failure into a success ci-summary cannot see.
    for wf in [DISPATCHER, *(contract[lane]["workflow"] for lane in called)]:
        path = wf_dir / wf
        if path.is_file() and any("continue-on-error" in line.split("#", 1)[0]
                                  for line in path.read_text(encoding="utf-8").splitlines()):
            errors.append(f"{wf}: continue-on-error would hide a failure from ci-summary")

    for lane in LANES:
        entry = contract.get(lane, {})
        wf, state = entry.get("workflow", ""), entry.get("state")
        path = wf_dir / wf if wf else None
        if state == "planned" and path is not None and path.is_file():
            errors.append(f"{lane}: planned, but {wf} exists on this branch; "
                          "call it from ci.yml or declare it separate")
        if state == "separate":
            if path is None or not path.is_file():
                errors.append(f"{lane}: separate, but {wf} does not exist")
                continue
            text = path.read_text(encoding="utf-8")
            if "pull_request" not in triggers(text):
                errors.append(f"{lane}: separate, but {wf} does not run on pull requests")
            names = {j: d.get("name", j) for j, d in jobs(text).items()}
            if entry.get("check") not in set(names) | set(names.values()):
                errors.append(f"{lane}: {wf} has no job {entry.get('check')!r} to require")

    for wf, checks in SEPARATE_CHECKS.items():
        path = wf_dir / wf
        if not path.is_file():
            errors.append(f"separate check workflow {wf} does not exist")
            continue
        text = path.read_text(encoding="utf-8")
        on = triggers(text)
        if wf in TRUSTED_CHECKS:
            if on != {"pull_request_target"}:
                errors.append(f"{wf} must run on pull_request_target only, as the base branch has it")
        elif "pull_request" not in on:
            errors.append(f"{wf} does not run on pull requests")
        found = jobs(text)
        names = set(found) | {d.get("name", "") for d in found.values()}
        for check in checks:
            if check not in names:
                errors.append(f"{wf} has no job {check!r}")

    known = {DISPATCHER, *SEPARATE_CHECKS, *(e.get("workflow") for e in contract.values()
                                            if e.get("state") in ("called", "separate"))}
    if wf_dir.is_dir():
        for path in sorted(wf_dir.iterdir()):
            if path.suffix in (".yml", ".yaml") and path.name not in known:
                errors.append(f"{path.name}: a workflow the lane contract does not account for")
    return errors


# ---------------------------------------------------------------------------
# ci-summary: the one check to require.


def summarize(needs: object, event: str | None, base: str | None, head: str | None,
              contract: dict[str, dict[str, str]] | None = None) -> dict:
    """Judge the lanes from `needs` (as toJSON(needs) gives it).

    Returns {"ok", "failures", "gaps", "separate", "rows", "scope"}. Every
    doubt is a failure: this check must never pass on a state it does not
    understand.
    """
    contract = CONTRACT if contract is None else contract
    failures: list[str] = []
    gaps: list[str] = []
    rows: list[tuple[str, str, str, str]] = []
    out = {"ok": False, "failures": failures, "gaps": gaps, "rows": rows, "scope": "",
           "separate": [f"{c} ({wf})" for wf, cs in SEPARATE_CHECKS.items() for c in cs]}

    if not isinstance(needs, dict):
        failures.append("needs is not an object")
        return out
    called = [lane for lane in LANES if contract[lane]["state"] == "called"]
    for extra in sorted(set(needs) - {"classify", *called}):
        failures.append(f"job {extra!r} in needs is not a called lane")

    cls = needs.get("classify")
    if not isinstance(cls, dict) or cls.get("result") != "success":
        result = cls.get("result") if isinstance(cls, dict) else "missing"
        failures.append(f"classify did not succeed ({result}); nothing can be trusted")
        return out
    outputs = cls.get("outputs")
    if not isinstance(outputs, dict):
        failures.append("classify has no outputs")
        return out
    try:
        verdict = json.loads(outputs.get("lanes", ""))
    except (TypeError, ValueError):
        failures.append("the classify verdict is not JSON")
        return out
    shape = {"version": int, "mode": str, "full": bool, "full_reasons": list,
             "changed": int, "lanes": dict, "why": dict}
    for key, kind in shape.items():
        if not isinstance(verdict, dict) or key not in verdict:
            failures.append(f"the verdict omits {key!r}")
        elif not isinstance(verdict[key], kind) or (kind is int and isinstance(verdict[key], bool)):
            failures.append(f"the verdict's {key!r} is not {kind.__name__}")
    if failures:
        return out
    if verdict["version"] != VERDICT_VERSION:
        failures.append(f"verdict version {verdict['version']}, expected {VERDICT_VERSION}")
    lanes, why = verdict["lanes"], verdict["why"]
    if set(lanes) != set(LANES):
        failures.append(f"the verdict's lanes {sorted(lanes)} are not {sorted(LANES)}")
        return out
    for lane, selected in lanes.items():
        if not isinstance(selected, bool):
            failures.append(f"{lane}: selection {selected!r} is not true or false")
    if failures:
        return out

    # Base and head: the verdict must be about this event's change.
    if event == "pull_request":
        if verdict["mode"] != "diff":
            failures.append(f"pull request classified in mode {verdict['mode']!r}, not by its diff")
        elif not base or not head:
            failures.append("the event has no base or head SHA")
        elif (verdict.get("base"), verdict.get("head")) != (base, head):
            failures.append(f"verdict is for {verdict.get('base')}..{verdict.get('head')}, "
                            f"the event is {base}..{head}")
    elif event:
        if verdict["mode"] != "all" or not verdict["full"]:
            failures.append(f"a {event} run must take every lane")
    else:
        failures.append("no event given")

    for lane in LANES:
        entry, selected = contract[lane], lanes[lane]
        reason = ", ".join(str(r) for r in why.get(lane, [])) or "-"
        state = entry["state"]
        if state == "called":
            flag = outputs.get(lane)
            if flag not in ("true", "false"):
                failures.append(f"{lane}: classify output {flag!r} is not true or false")
            elif (flag == "true") != selected:
                failures.append(f"{lane}: classify output {flag} disagrees with the verdict")
            job = needs.get(lane)
            result = job.get("result") if isinstance(job, dict) else None
            if job is None:
                status = "**missing: no job in needs**"
                failures.append(f"{lane}: called lane has no job")
            elif result not in RESULTS:
                status = f"**unknown result {result!r}**"
                failures.append(f"{lane}: unknown result {result!r}")
            elif selected and result != "success":
                status = f"**{result}**"
                failures.append(f"{lane}: selected and {result}")
            elif not selected and result != "skipped":
                status = f"**ran unexpectedly: {result}**"
                failures.append(f"{lane}: not selected but {result}")
            else:
                status = "passed" if selected else "skipped: not needed"
        elif state == "planned":
            if selected:
                status = f"**coverage gap**: no workflow on this branch ({entry['tracking']})"
                gaps.append(f"{lane} ({entry['tracking']})")
            else:
                status = "not needed (planned lane)"
        else:  # separate
            status = (f"selected; required separately as check `{entry['check']}` "
                      f"({entry['workflow']})" if selected
                      else f"not needed here (check `{entry['check']}` runs separately)")
        rows.append((lane, state, status, reason))

    out["scope"] = ("full coverage: " + "; ".join(str(r) for r in verdict["full_reasons"])
                    if verdict["full"] else f"{verdict['changed']} changed path(s)")
    out["ok"] = not failures
    return out


def render(s: dict) -> str:
    lines = ["## CI summary", "", s["scope"] or "(no verdict)", ""]
    if s["rows"]:
        lines += ["| Lane | Contract | Result | Why |", "|---|---|---|---|"]
        lines += [f"| {a} | {b} | {c} | {d} |" for a, b, c, d in s["rows"]]
        lines.append("")
    if s["gaps"]:
        lines.append("**Coverage gaps** (selected, but no workflow on this branch): "
                     + "; ".join(s["gaps"]))
    if s["separate"]:
        lines.append("Required separately, not judged here: " + ", ".join(s["separate"]))
    lines.append("")
    if s["failures"]:
        lines.append("**Failed:**")
        lines += [f"- {f}" for f in s["failures"]]
    else:
        lines.append("Every called lane that was selected passed; every other one was skipped.")
    return "\n".join(lines) + "\n"


def main(argv: list[str]) -> int:
    args = argv[1:]
    if args[:1] == ["--check-contract"] and len(args) <= 2:
        root = args[1] if len(args) == 2 else pathlib.Path(__file__).resolve().parents[2]
        errors = check_contract(root)
        for e in errors:
            print(f"lane contract: {e}", file=sys.stderr)
        if not errors:
            states = ", ".join(f"{lane}={CONTRACT[lane]['state']}" for lane in LANES)
            print(f"lane contract: ok ({states})")
        return 1 if errors else 0
    if args == ["--summary"]:
        try:
            needs = json.loads(os.environ.get("NEEDS", ""))
        except ValueError:
            needs = None
        s = summarize(needs, os.environ.get("EVENT") or None,
                      os.environ.get("BASE_SHA") or None, os.environ.get("HEAD_SHA") or None)
        text = render(s)
        print(text)
        print("ci-summary: " + json.dumps({"ok": s["ok"], "failures": s["failures"],
                                            "gaps": s["gaps"]}))
        if os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
                f.write(text)
        return 0 if s["ok"] else 1

    output = None
    if "--github-output" in args:
        i = args.index("--github-output")
        output = args[i + 1]
        del args[i : i + 2]
    if len(args) == 2 and args[0] == "--all":
        verdict = everything(args[1])
        verdict.update(mode="all", base=None, head=None)
    elif len(args) == 2:
        paths = changed_paths(args[0], args[1])
        verdict = everything(paths) if isinstance(paths, str) else classify(paths)
        verdict.update(base=args[0], head=args[1])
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
