#!/usr/bin/env python3
"""Compare the portable verifier's dependencies with this repository (KOS-013).

    python3 -I tools/porting/verifier-pins.py UPSTREAM_CHECKOUT

UPSTREAM_CHECKOUT is a FZKML/fzkml tree that has crates/fzkml-verifier. Read
only: cargo runs there with --locked. For every package the crate brings to a
bare-metal image (normal dependencies, without proc-macros), prints its version, the
version in this repository's Cargo.lock, and its licence. Then what stands in the way
of one shared lockfile: a version the crate pins exactly and we have another of, two
incompatible versions of a package, or a licence that deny.toml does not allow.

Whether a version is yanked needs the registry index: `cargo deny` checks that.
"""

import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CRATE = "fzkml-verifier"
TARGET = "x86_64-unknown-none"


def compatible(version: str) -> str:
    """The part of a version that cargo keeps unique in a graph."""
    major, minor, patch = version.split("+")[0].split("-")[0].split(".")
    if major != "0":
        return major
    return f"0.{minor}" if minor != "0" else f"0.0.{patch}"


def allowed(expression: str, licences: set[str]) -> bool:
    """Whether an SPDX expression of OR and AND can be met. No other operator is read."""
    expression = expression.replace("/", " OR ")
    tokens = re.findall(r"\(|\)|[^\s()]+", expression)

    def any_of() -> bool:
        ok = all_of()
        while tokens and tokens[0] == "OR":
            tokens.pop(0)
            ok = all_of() or ok
        return ok

    def all_of() -> bool:
        ok = one()
        while tokens and tokens[0] == "AND":
            tokens.pop(0)
            ok = one() and ok
        return ok

    def one() -> bool:
        token = tokens.pop(0)
        if token == "(":
            ok = any_of()
            tokens.pop(0)
            return ok
        return token in licences

    ok = any_of()
    return ok and not tokens


def main() -> int:
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    upstream = Path(sys.argv[1]).resolve()
    manifest = upstream / "crates" / CRATE / "Cargo.toml"
    if not manifest.is_file():
        raise SystemExit(f"verifier-pins: no {manifest}")
    pins = {}
    for name, given in tomllib.loads(manifest.read_text())["dependencies"].items():
        wanted = given if isinstance(given, str) else given["version"]
        if wanted.startswith("="):
            pins[name] = wanted[1:].strip()
    # `cargo tree -p`, not `cargo metadata`: that one turns on what the features of the
    # rest of the workspace need. The upstream toolchain file applies there.
    command = ["cargo", "tree", "--locked", "-p", CRATE, "--target", TARGET]
    command += ["-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}|{l}"]
    result = subprocess.run(command, cwd=upstream, stdout=subprocess.PIPE, text=True, check=True)
    packages = set()
    for line in result.stdout.splitlines():
        package, _, licence = line.removesuffix(" (*)").partition("|")
        words = package.split()
        if words and words[0] != CRATE:
            packages.add((words[0], words[1].removeprefix("v"), licence or "none given"))
    revision = ["git", "-C", str(upstream), "rev-parse", "HEAD"]
    head = subprocess.run(revision, capture_output=True, text=True, check=True).stdout.strip()
    ours: dict[str, list[str]] = {}
    for package in tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]:
        ours.setdefault(package["name"], []).append(package["version"])
    licences = set(tomllib.loads((ROOT / "deny.toml").read_text())["licenses"]["allow"])

    print(f"FZKML/fzkml {head}, {CRATE}, {TARGET}: {len(packages)} packages")
    print("package version | here | licence")
    conflicts, differ, second, refused = [], [], [], []
    for name, version, licence in sorted(packages):
        here = ours.get(name, [])
        print(f"{name} {version} | {', '.join(here) or '-'} | {licence}")
        for other in here:
            line = f"{name}: upstream {version}, here {other}"
            if compatible(other) != compatible(version):
                second.append(line)
            elif other != version:
                (conflicts if name in pins else differ).append(line)
        if not allowed(licence, licences):
            refused.append(f"{name} {version}: {licence}")
    for title, lines in (
        ("exact pins that conflict", conflicts),
        ("other versions that differ; one lockfile takes ours", differ),
        ("both versions would be needed, which deny.toml refuses", second),
        ("licences not allowed", refused),
    ):
        print(f"\n{title}: {len(lines)}")
        print("".join(f"  {line}\n" for line in lines), end="")
    return 0


if __name__ == "__main__":
    sys.exit(main())
