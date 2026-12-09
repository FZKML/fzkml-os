"""Import and verify the pilot-a1 fixtures from FZKML/fzkml (KOS-012).

    python3 -I tools/fixtures/pilot_a1.py import UPSTREAM_GIT_DIR
    python3 -I tools/fixtures/pilot_a1.py verify [--root DIR]
    python3 -I tools/fixtures/pilot_a1.py report [--root DIR]
    python3 -I tools/fixtures/pilot_a1.py compare-upstream UPSTREAM_GIT_DIR [--root DIR]

`import` reads the files from the git object store of an FZKML/fzkml checkout
at the commit in PIN, so the checkout's working tree is never used, and then
runs `verify`. `verify` checks the committed copies; it exits 1 if any byte of
any fixture differs from what was pinned. `compare-upstream` checks the
committed copies against the upstream commit itself.

Vectors are generated upstream and never regenerated here (ADR 0001 D3).
Exit codes: 0 ok, 1 a check failed, 2 usage or I/O error.
Standard library only.
"""

from __future__ import annotations

import hashlib
import json
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_ROOT = REPO_ROOT / "fixtures" / "pilot-a1"
VECTOR_DIR = "specs/vectors/pilot-a1"
UPSTREAM = "upstream"
PIN_KEYS = (
    "repository",
    "commit",
    "pinned_on",
    "vector_set",
    "relation_id",
    "profile_sha256",
    "vector_count",
)


class UsageError(Exception):
    pass


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def read_pin(root: Path) -> dict[str, str]:
    pin: dict[str, str] = {}
    try:
        text = (root / "PIN").read_text(encoding="utf-8")
    except OSError as e:
        raise UsageError(f"PIN: {e}") from e
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        key, sep, value = line.partition("=")
        if not sep:
            raise UsageError(f"PIN: malformed line {line!r}")
        pin[key.strip()] = value.strip()
    missing = [k for k in PIN_KEYS if not pin.get(k)]
    if missing:
        raise UsageError(f"PIN: missing {', '.join(missing)}")
    return pin


def read_sums(root: Path) -> dict[str, str]:
    """SHA256SUMS as {relative path: digest}, in sha256sum format."""
    sums: dict[str, str] = {}
    path = root / "SHA256SUMS"
    if not path.exists():
        return sums
    for line in path.read_text(encoding="utf-8").splitlines():
        digest, _, name = line.partition("  ")
        if len(digest) != 64 or not name:
            raise UsageError(f"SHA256SUMS: malformed line {line!r}")
        sums[name] = digest
    return sums


def upstream_files(root: Path) -> list[str]:
    base = root / UPSTREAM
    if not base.is_dir():
        return []
    return sorted(
        p.relative_to(root).as_posix() for p in base.rglob("*") if p.is_file()
    )


def git(upstream: Path, *args: str) -> bytes:
    r = subprocess.run(
        ["git", "-C", str(upstream), *args], capture_output=True, check=False
    )
    if r.returncode != 0:
        raise UsageError(
            f"git {' '.join(args)}: {r.stderr.decode(errors='replace').strip()}"
        )
    return r.stdout


def load_json(root: Path, rel: str, problems: list[str]) -> object | None:
    try:
        return json.loads((root / rel).read_bytes())
    except (OSError, ValueError) as e:
        problems.append(f"{rel}: cannot be read as JSON ({e})")
        return None


# ---------------------------------------------------------------------------
# verify
# ---------------------------------------------------------------------------


def verify(root: Path, check_report: bool = True) -> list[str]:
    pin = read_pin(root)
    sums = read_sums(root)
    problems: list[str] = []
    if not sums:
        return ["SHA256SUMS is missing or empty; run `import`"]

    # 1. Every pinned file is present and byte-identical.
    for rel, want in sums.items():
        path = root / rel
        if not path.is_file():
            problems.append(f"missing: {rel}")
        elif sha256(path.read_bytes()) != want:
            problems.append(f"sha256 mismatch: {rel}")

    # 2. Nothing else is present.
    for rel in upstream_files(root):
        if rel not in sums:
            problems.append(f"not in SHA256SUMS: {rel}")

    # 3. The manifest's own claims.
    vdir = f"{UPSTREAM}/{VECTOR_DIR}"
    manifest = load_json(root, f"{vdir}/manifest.json", problems)
    if not isinstance(manifest, dict):
        return problems

    listed = set()
    for entry in manifest.get("files", []):
        rel = f"{vdir}/{entry['path']}"
        listed.add(rel)
        path = root / rel
        if path.is_file() and sha256(path.read_bytes()) != entry["sha256"]:
            problems.append(f"manifest sha256 mismatch: {rel}")
        if rel not in sums:
            problems.append(f"manifest lists {rel}, which was not imported")
    for rel in sums:
        if (
            rel.startswith(vdir + "/")
            and rel != f"{vdir}/manifest.json"
            and rel not in listed
        ):
            problems.append(f"{rel} is not covered by the manifest")

    for key in ("relation_id", "profile_sha256", "vector_set"):
        if manifest.get(key) != pin[key]:
            problems.append(
                f"manifest {key} is {manifest.get(key)!r}; PIN expects {pin[key]!r}"
            )
    vectors = manifest.get("vectors", [])
    if str(len(vectors)) != pin["vector_count"]:
        problems.append(
            f"manifest has {len(vectors)} vectors; PIN expects {pin['vector_count']}"
        )

    # 4. Files the manifest names by reference are imported too.
    refs = {}
    for key in ("rejection_codes", "envelope_contract"):
        rel = f"{UPSTREAM}/{manifest.get(key, '')}"
        refs[key] = rel
        if rel not in sums:
            problems.append(f"manifest {key} names {rel}, which was not imported")

    # 5. Every vector's expectation is consistent with the code catalogue.
    catalogue = load_json(root, refs["rejection_codes"], problems)
    codes, exits = set(), set()
    if isinstance(catalogue, dict):
        codes = {c.get("code") for c in catalogue.get("codes", [])}
        exits = set(catalogue.get("verifier_exit_convention", []))
    for v in vectors:
        name = v.get("name", "")
        code = v.get("expected_code")
        if code != "accepted" and code not in codes:
            problems.append(f"vector {name}: code {code!r} is not in the catalogue")
        if str(v.get("expected_exit")) not in exits:
            problems.append(f"vector {name}: exit {v.get('expected_exit')!r} is not in the convention")
        if not is_synthesized(v) and f"{vdir}/{name}/envelope.json" not in sums:
            problems.append(f"vector {name}: no envelope was imported")

    # 6. The committed report matches.
    if check_report:
        try:
            committed = (root / "DIGEST-REPORT.md").read_text(encoding="utf-8")
        except OSError:
            committed = ""
        if committed != render_report(root):
            problems.append(
                "DIGEST-REPORT.md is out of date; run `python3 -I tools/fixtures/pilot_a1.py report`"
            )
    return problems


def is_synthesized(vector: dict) -> bool:
    """The oversized case is built by the upstream test, not checked in."""
    return "synthesized" in vector.get("name", "")


# ---------------------------------------------------------------------------
# report
# ---------------------------------------------------------------------------


def render_report(root: Path) -> str:
    pin = read_pin(root)
    sums = read_sums(root)
    vdir = f"{UPSTREAM}/{VECTOR_DIR}"
    try:
        manifest = json.loads((root / vdir / "manifest.json").read_bytes())
    except (OSError, ValueError):
        manifest = {}
    by_manifest = {
        f"{vdir}/{e['path']}": e["sha256"] for e in manifest.get("files", [])
    }

    out = [
        "# pilot-a1 digest report (KOS-012)",
        "",
        "Generated by `python3 -I tools/fixtures/pilot_a1.py report` from `PIN`,",
        "`SHA256SUMS` and the imported files. Do not edit; `verify` fails if this",
        "file is out of date.",
        "",
        f"- Upstream: {pin['repository']} at `{pin['commit']}` (pinned {pin['pinned_on']})",
        f"- Vector set: `{pin['vector_set']}`",
        f"- Relation ID: `{pin['relation_id']}`",
        f"- Profile digest: `{pin['profile_sha256']}`",
        "",
        "## Files",
        "",
        "| File (under `upstream/`) | Bytes | SHA-256 | Covered by |",
        "|---|---|---|---|",
    ]
    for rel, digest in sums.items():
        path = root / rel
        size = path.stat().st_size if path.is_file() else "missing"
        if rel in by_manifest:
            covered = (
                "manifest (matches)"
                if by_manifest[rel] == digest
                else "manifest (**differs**)"
            )
        else:
            covered = "`SHA256SUMS` only (the manifest does not hash itself or files it names by reference)"
        short = rel.removeprefix(f"{UPSTREAM}/")
        out.append(f"| `{short}` | {size} | `{digest}` | {covered} |")
    out += [
        "",
        "## Vectors",
        "",
        "| Vector | Expected code | Expected exit | Input |",
        "|---|---|---|---|",
    ]
    for v in manifest.get("vectors", []):
        source = (
            "synthesized by the upstream test; not checked in"
            if is_synthesized(v)
            else f"`{VECTOR_DIR}/{v['name']}/envelope.json`"
        )
        out.append(
            f"| `{v['name']}` | `{v['expected_code']}` | {v['expected_exit']} | {source} |"
        )
    out += [
        "",
        "## Upstream statements carried with the vectors",
        "",
        f"- Status: {manifest.get('status', '')}",
    ]
    out += [f"- Limitation: {lim}" for lim in manifest.get("limitations", [])]
    out.append("")
    return "\n".join(out)


# ---------------------------------------------------------------------------
# import and compare-upstream
# ---------------------------------------------------------------------------


def wanted_paths(upstream: Path, commit: str) -> list[str]:
    listing = git(upstream, "ls-tree", "-r", "--name-only", commit, "--", VECTOR_DIR)
    paths = [p for p in listing.decode().splitlines() if p]
    if f"{VECTOR_DIR}/manifest.json" not in paths:
        raise UsageError(f"{VECTOR_DIR}/manifest.json not found at {commit}")
    manifest = json.loads(git(upstream, "cat-file", "blob", f"{commit}:{VECTOR_DIR}/manifest.json"))
    paths += [manifest["rejection_codes"], manifest["envelope_contract"]]
    return sorted(set(paths))


def do_import(upstream: Path, root: Path) -> int:
    pin = read_pin(root)
    commit = pin["commit"]
    git(upstream, "cat-file", "-e", f"{commit}^{{commit}}")
    paths = wanted_paths(upstream, commit)

    base = root / UPSTREAM
    if base.exists():
        for p in sorted(base.rglob("*"), reverse=True):
            if p.is_file():
                p.unlink()
            else:
                p.rmdir()
    lines = []
    for rel in paths:
        data = git(upstream, "cat-file", "blob", f"{commit}:{rel}")
        dest = base / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data)
        lines.append(f"{sha256(data)}  {UPSTREAM}/{rel}")
    (root / "SHA256SUMS").write_text("\n".join(lines) + "\n", encoding="utf-8")
    (root / "DIGEST-REPORT.md").write_text(render_report(root), encoding="utf-8")
    print(f"imported {len(paths)} files from {commit}")
    return finish(verify(root), len(paths))


def compare_upstream(upstream: Path, root: Path) -> int:
    pin = read_pin(root)
    commit = pin["commit"]
    git(upstream, "cat-file", "-e", f"{commit}^{{commit}}")
    sums = read_sums(root)
    problems = []
    expected = {f"{UPSTREAM}/{p}" for p in wanted_paths(upstream, commit)}
    for rel in sorted(expected - set(sums)):
        problems.append(f"upstream has {rel} at the pin, but it was not imported")
    for rel in sorted(set(sums) - expected):
        problems.append(f"{rel} is not part of the upstream set at the pin")
    for rel, want in sums.items():
        if rel not in expected:
            continue
        data = git(upstream, "cat-file", "blob", f"{commit}:{rel.removeprefix(UPSTREAM + '/')}")
        if sha256(data) != want:
            problems.append(f"differs from upstream at the pin: {rel}")
        path = root / rel
        if not path.is_file() or path.read_bytes() != data:
            problems.append(f"committed copy differs from upstream bytes: {rel}")
    if not problems:
        print(f"all {len(sums)} files are byte-identical to {pin['repository']} at {commit}")
    return finish(problems, len(sums))


def finish(problems: list[str], count: int) -> int:
    if problems:
        for p in problems:
            print(f"violation: {p}")
        return 1
    print(f"pilot-a1 fixtures: ok ({count} files)")
    return 0


def main(argv: list[str]) -> int:
    args = list(argv)
    root = DEFAULT_ROOT
    if "--root" in args:
        i = args.index("--root")
        try:
            root = Path(args[i + 1]).resolve()
        except IndexError:
            raise UsageError("--root needs a directory") from None
        del args[i : i + 2]
    match args:
        case ["verify"]:
            return finish(verify(root), len(read_sums(root)))
        case ["report"]:
            (root / "DIGEST-REPORT.md").write_text(render_report(root), encoding="utf-8")
            print(f"wrote {root / 'DIGEST-REPORT.md'}")
            return 0
        case ["import", upstream]:
            return do_import(Path(upstream).resolve(), root)
        case ["compare-upstream", upstream]:
            return compare_upstream(Path(upstream).resolve(), root)
        case _:
            raise UsageError(
                "usage: pilot_a1.py import DIR | verify | report | compare-upstream DIR [--root DIR]"
            )


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except UsageError as e:
        print(f"pilot_a1.py: {e}", file=sys.stderr)
        sys.exit(2)
