#!/usr/bin/env python3
"""Check that two or more QEMU runs booted one image and one kernel.

Used by os-qemu for the loader-banner runs (KOS-109) and by os-kernel for the
in-kernel suite runs. Given the run directories the harness wrote (each with
record.json and serial.log), it checks:

- every run passed, and none timed out or shows a panic marker;
- every record names the kernel ELF with the given SHA-256;
- every serial log has the loader's `kernel-sha256 <digest>` line;
- every record names one and the same disk image;
- every record has one and the same source revision;
- with --debug-exit, every run ended through isa-debug-exit with that value;
- with --min-tests, every run reported at least that many tests and none
  that failed;
- with --firmware, the runs cover exactly those firmware names.

Each check prints `ok: ...` or `FAILED: ...`; the exit code is 1 if any
failed and 2 if an input is missing or unreadable.

Usage:
  dual_boot.py --kernel-sha256 HEX [--debug-exit N] [--min-tests N]
               [--firmware ovmf,seabios] RUN_DIR RUN_DIR...
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path


class Checker:
    def __init__(self) -> None:
        self.ok = True
        self.lines: list[str] = []

    def check(self, what: str, good: bool) -> None:
        line = ("ok: " if good else "FAILED: ") + what
        self.lines.append(line)
        print(line)
        self.ok = self.ok and good


def load(run: Path) -> tuple[dict, str]:
    record = json.loads((run / "record.json").read_text())
    serial = (run / "serial.log").read_text(errors="replace")
    return record, serial


def check_runs(
    runs: list[tuple[dict, str]],
    kernel_sha: str,
    debug_exit: int | None = None,
    min_tests: int | None = None,
    firmware: list[str] | None = None,
) -> Checker:
    c = Checker()
    images: set[str] = set()
    revisions: set[str] = set()
    seen_firmware: list[str] = []
    for record, serial in runs:
        name = record.get("name", "?")
        roles: dict[str, list[str]] = {}
        for a in record.get("artifacts", []):
            roles.setdefault(a["role"], []).append(a["sha256"])
        exit_ = record.get("exit", {})
        panic = record.get("panic", {})
        c.check(f"{name}: outcome pass", record.get("outcome") == "pass")
        c.check(f"{name}: record names the kernel ELF {kernel_sha}", roles.get("kernel") == [kernel_sha])
        c.check(f"{name}: loader printed kernel-sha256 {kernel_sha}", f"kernel-sha256 {kernel_sha}" in serial)
        c.check(f"{name}: no panic marker", "fzkml-panic:" not in serial and not panic.get("detected"))
        c.check(f"{name}: did not time out", exit_.get("timed_out") is False)
        if debug_exit is not None:
            got = exit_.get("debug_exit_value")
            shown = "none" if got is None else hex(got)
            c.check(f"{name}: debug exit {hex(debug_exit)} (got {shown})", got == debug_exit)
        if min_tests is not None:
            tests = record.get("tests") or []
            failed = [t["name"] for t in tests if t.get("outcome") != "pass"]
            c.check(f"{name}: {len(tests)} tests executed, at least {min_tests}", len(tests) >= min_tests)
            c.check(f"{name}: no failed test{(' (' + ', '.join(failed) + ')') if failed else ''}", not failed)
        images.update(roles.get("disk-image", []))
        if len(roles.get("disk-image", [])) != 1:
            images.add(f"<{name}: {len(roles.get('disk-image', []))} disk images>")
        revisions.add(str(record.get("source_revision")))
        seen_firmware.append(str(record.get("firmware", {}).get("name")))
    c.check(f"both runs booted one disk image ({', '.join(sorted(images))})", len(images) == 1)
    c.check(f"one source revision ({', '.join(sorted(revisions))})", len(revisions) == 1)
    if firmware is not None:
        c.check(
            f"firmware {', '.join(sorted(seen_firmware))} is {', '.join(sorted(firmware))}",
            sorted(seen_firmware) == sorted(firmware),
        )
    return c


def main(argv: list[str]) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--kernel-sha256", required=True)
    p.add_argument("--debug-exit", type=lambda s: int(s, 0))
    p.add_argument("--min-tests", type=int)
    p.add_argument("--firmware", type=lambda s: [f for f in s.split(",") if f])
    p.add_argument("runs", nargs="+", type=Path)
    a = p.parse_args(argv)
    if len(a.runs) < 2:
        print("dual_boot.py: need at least two run directories", file=sys.stderr)
        return 2
    try:
        runs = [load(r) for r in a.runs]
    except (OSError, ValueError) as e:
        print(f"dual_boot.py: {e}", file=sys.stderr)
        return 2
    c = check_runs(runs, a.kernel_sha256, a.debug_exit, a.min_tests, a.firmware)
    return 0 if c.ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
