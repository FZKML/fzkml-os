#!/usr/bin/env python3
"""Check a boot's serial log for the milestones of a good boot, in order.

    milestones.py --firmware ovmf|seabios --kernel-sha256 HEX [--min-tests N] LOG

A boot passes only if every milestone appears, each after the one before:
the firmware handing over, the loader's banner, the digest of the kernel it
loaded (which must be the one given), the jump to the kernel, the kernel's
banner, NX on, the frame allocator, the kernel's own page tables, the guarded
stack, the interrupt controller, and finally the test summary with no failure.

It fails on:
  - a missing milestone, or one out of order (a boot that stopped part way,
    or a timeout: the harness bounds the run, this says where it stopped);
  - the firmware, loader or kernel banner more than once (a reset loop: under
    `-no-reboot` a triple fault ends QEMU, but a firmware that restarts the
    loader, or a loader that re-enters, prints its banner again);
  - an exception report, a kernel error or a panic anywhere in the log;
  - a kernel digest that is not the one built (the image carries a different
    kernel), or a test summary with fewer tests than expected.

This is emulator evidence: it says what the guest printed under QEMU, not what
a physical machine does. Standard library only.
"""

from __future__ import annotations

import argparse
import re
import sys

FIRMWARE = {
    # The line each firmware path prints when it hands over to our code.
    "ovmf": ("firmware handoff", re.compile(r"BdsDxe: starting Boot")),
    "seabios": ("firmware handoff", re.compile(r"^fzkml-boot-bios stage 2$")),
}
LOADER_BANNER = {
    "ovmf": re.compile(r"^fzkml-boot-uefi \d+\.\d+\.\d+$"),
    "seabios": re.compile(r"^fzkml-boot-bios \d+\.\d+\.\d+$"),
}
KERNEL_SHA = re.compile(r"^kernel-sha256 ([0-9a-f]{64})$")
SUMMARY = re.compile(r"^ktest: (\d+) passed, (\d+) failed$")

# After the digest: (label, pattern), in the order a good boot prints them.
AFTER_DIGEST = [
    ("loader entering kernel", re.compile(r"^loader: .*; entering kernel$")),
    ("kernel banner", re.compile(r"^FZKML kernel \d+\.\d+\.\d+ ")),
    ("nx enabled", re.compile(r"^cpu: nx on ")),
    ("frame allocator", re.compile(r"^frames: span ")),
    ("kernel page tables", re.compile(r"^vm: kernel tables at ")),
    ("guarded stack", re.compile(r"^vm: running on guarded stack ")),
    ("interrupt controller", re.compile(r"^apic: ")),
    ("test summary", SUMMARY),
]

# Lines that must never appear in a passing boot.
FORBIDDEN = [
    ("exception report", re.compile(r"fzkml-exception:")),
    ("kernel error", re.compile(r"FZKML-KERNEL-ERROR")),
    ("panic", re.compile(r"fzkml-panic:")),
]

# Banners that a single boot prints exactly once.
ONCE = ("firmware handoff", "loader banner", "kernel banner")

ESCAPE = re.compile(r"\x1b\[[0-9;=?]*[A-Za-z]")


def lines_of(text: str) -> list[str]:
    """Split a serial log into lines without terminal escapes or carriage returns."""
    return [ESCAPE.sub("", line).replace("\r", "").rstrip() for line in text.split("\n")]


def check(text: str, firmware: str, kernel_sha: str, min_tests: int = 1) -> list[str]:
    """Return the problems with this log; an empty list means the boot passed."""
    lines = lines_of(text)
    problems: list[str] = []

    handoff_label, handoff = FIRMWARE[firmware]
    plan = [
        (handoff_label, handoff),
        ("loader banner", LOADER_BANNER[firmware]),
        ("kernel digest", KERNEL_SHA),
        *AFTER_DIGEST,
    ]

    for label, pattern in FORBIDDEN:
        for n, line in enumerate(lines, 1):
            if pattern.search(line):
                problems.append(f"line {n}: {label}: {line[:120]}")

    for label, pattern in plan:
        if label in ONCE:
            count = sum(1 for line in lines if pattern.search(line))
            if count > 1:
                problems.append(f"{label} printed {count} times: reset loop or re-entry")

    pos = 0
    for label, pattern in plan:
        found = None
        for n in range(pos, len(lines)):
            m = pattern.search(lines[n])
            if m:
                found = (n, m)
                break
        if found is None:
            earlier = any(pattern.search(line) for line in lines[:pos])
            where = "out of order" if earlier else "missing"
            problems.append(f"milestone {where}: {label}")
            break
        n, m = found
        if label == "kernel digest" and m.group(1) != kernel_sha.lower():
            problems.append(f"line {n + 1}: kernel digest {m.group(1)} is not the built kernel {kernel_sha.lower()}")
        if label == "test summary":
            passed, failed = int(m.group(1)), int(m.group(2))
            if failed:
                problems.append(f"line {n + 1}: {failed} test(s) failed")
            if passed < min_tests:
                problems.append(f"line {n + 1}: {passed} test(s) passed, expected at least {min_tests}")
        pos = n + 1

    return problems


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--firmware", required=True, choices=sorted(FIRMWARE))
    ap.add_argument("--kernel-sha256", required=True)
    ap.add_argument("--min-tests", type=int, default=1)
    ap.add_argument("log")
    args = ap.parse_args(argv[1:])
    if not re.fullmatch(r"[0-9a-fA-F]{64}", args.kernel_sha256):
        print("--kernel-sha256 must be 64 hex digits", file=sys.stderr)
        return 2
    try:
        with open(args.log, encoding="utf-8", errors="replace") as f:
            text = f.read()
    except OSError as e:
        print(f"{args.log}: {e}", file=sys.stderr)
        return 1
    problems = check(text, args.firmware, args.kernel_sha256, args.min_tests)
    if problems:
        for p in problems:
            print(f"{args.log}: {p}", file=sys.stderr)
        return 1
    print(f"{args.log}: all milestones in order ({args.firmware}, kernel {args.kernel_sha256[:12]})")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
