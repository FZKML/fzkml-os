#!/usr/bin/env python3
"""Capture and judge a series of cold boots on a physical machine
(KOS-111, KOS-112; docs/hardware/lab-checklist.md).

    cold_boots.py capture --port DEV --out DIR --off-seconds N [--boots 10] [--seconds 180]
    cold_boots.py check DIR --firmware uefi|legacy-bios --digests FILE
        [--boots 10] [--record OUT --machine-id ID --vendor V --model M
         --firmware-revision R --operator NAME --revision COMMIT --image FILE]

capture runs on the capture host. For each boot it asks the operator to cut
and restore power, then stores what the serial port receives as
boot-NN.log, with its times in boot-NN.json. It refuses to go on before the
power has been off for --off-seconds, and notes how long it was. It opens the
port for reading only and sends nothing to the board. It never replaces a boot that
is already there: a failed boot stays in the series.

check judges the series. It passes only if there are exactly --boots
boots, numbered from 01, and every one reached the end of the boot, with
each milestone once and in order, and printed the digest of the kernel in
FILE (tools/ci/os-repro.sh writes it). Every failure is listed and counted;
nothing is retried. --record writes one evidence-v1 record per boot, for
review and then evidence/physical/. A log made by QEMU is not physical
evidence, and this tool cannot tell: the operator's name on the record
answers for it.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import pathlib
import platform
import re
import select
import sys
import termios
import time

VERSION = "1.1.0"
END = "kernel: nothing more to do; halting"
HEX = r"([0-9a-f]{64})"
# In order, each exactly once. {loader} and {source} depend on the boot path.
MILESTONES = (
    ("loader banner", r"^{loader} \S+$"),
    ("kernel digest", rf"^kernel-sha256 {HEX}$"),
    ("jump to the kernel", r"^loader: kernel .*; entering kernel$"),
    ("kernel banner", r"^FZKML kernel \S+ \(source [0-9a-f]+\)$"),
    ("BootInfo from this boot path", r"^bootinfo: v1 from {source}, \d+ bytes$"),
    ("end of boot", rf"^{re.escape(END)}$"),
)
PATHS = {"uefi": {"loader": "fzkml-boot-uefi", "source": "uefi"},
         "legacy-bios": {"loader": "fzkml-boot-bios", "source": "bios"}}
TEST = {"uefi": "uefi-boot", "legacy-bios": "bios-boot"}  # rows of the test matrix
BAD = re.compile(r"FZKML-KERNEL-ERROR|BOOTINFO-REJECT|fzkml-panic|^panicked at|EXCEPTION", re.M)


def lines_of(data: bytes) -> list[str]:
    """Lines without terminal escapes: firmware may draw on the same port."""
    text = data.decode("utf-8", "replace")
    text = re.sub(r"\x1b(\[[0-?]*[ -/]*[@-~]|[@-Z\\-_])", "", text)
    return [line.strip() for line in re.split(r"[\r\n]+", text)]


def judge(data: bytes, firmware: str, kernel: str) -> list[str]:
    """What is wrong with one boot's log; empty if nothing."""
    lines, problems, last = lines_of(data), [], -1
    for name, pattern in MILESTONES:
        pattern = pattern.replace("{loader}", PATHS[firmware]["loader"])
        pattern = pattern.replace("{source}", PATHS[firmware]["source"])
        hits = [(i, m) for i, m in ((i, re.search(pattern, line)) for i, line in enumerate(lines)) if m]
        if not hits:
            problems.append(f"no {name}")
            continue
        if len(hits) > 1:
            problems.append(f"{name} printed {len(hits)} times")
        at, match = hits[0]
        if at < last:
            problems.append(f"{name} out of order")
        last = max(last, at)
        if name == "kernel digest" and match.group(1) != kernel:
            problems.append(f"kernel digest {match.group(1)} is not {kernel}")
    bad = BAD.search("\n".join(lines))
    if bad:
        problems.append(f"the log reports {bad.group(0)!r}")
    return problems


def arrival(result: dict, line: str) -> int | None:
    """When `line` had arrived, in ms since the prompt that power was about to
    return; None if it did not, or the capture kept no times."""
    end = 0
    for part in result["data"].splitlines(keepends=True):
        end += len(part)
        if line in lines_of(part):
            times = result["meta"].get("arrivals") or []
            return next((ms for ms, total in times if total >= end), None)
    return None


def digest_of(path: pathlib.Path, name: str) -> str:
    found = re.findall(rf"^{HEX}  {re.escape(name)}$", path.read_text(encoding="utf-8"), re.M)
    if len(found) != 1:
        sys.exit(f"{path}: expected one digest of {name}, found {len(found)}")
    return found[0]


def check_series(folder: pathlib.Path, firmware: str, kernel: str, boots: int) -> tuple[list[dict], list[str]]:
    """Each boot's result, and what is wrong with the series as a whole."""
    logs = sorted(folder.glob("boot-*.log"))
    want = [f"boot-{n:02}.log" for n in range(1, boots + 1)]
    series = []
    if [p.name for p in logs] != want:
        series.append(f"expected exactly {want[0]} to {want[-1]}, found {len(logs)}: "
                      + (", ".join(p.name for p in logs) or "none"))
    results, seen = [], {}
    for log in logs:
        data = log.read_bytes()
        problems = judge(data, firmware, kernel)
        meta: dict = {}
        try:
            meta = json.loads(log.with_suffix(".json").read_text(encoding="utf-8"))
            if meta["log_sha256"] != hashlib.sha256(data).hexdigest():
                problems.append("the log changed after it was captured")
            if meta["timed_out"]:
                problems.append("the capture timed out")
        except (OSError, ValueError, KeyError, TypeError) as e:
            problems.append(f"no usable {log.stem}.json from capture ({type(e).__name__})")
        # Two real boots differ at least in their clock calibration.
        twin = seen.setdefault(hashlib.sha256(data).hexdigest(), log.name)
        if twin != log.name:
            problems.append(f"same bytes as {twin}: not a boot of its own")
        results.append({"log": log, "data": data, "meta": meta, "problems": problems})
    return results, series


def record(result: dict, args: argparse.Namespace, kernel: str) -> dict:
    data, meta = result["data"], result["meta"]
    timed_out = bool(meta.get("timed_out", False))
    outcome = "pass" if not result["problems"] else "timeout" if timed_out else "fail"
    text = "\n".join(lines_of(data))
    panic = re.search(r"^(fzkml-panic.*|panicked at.*)$", text, re.M)
    test = TEST[args.firmware]
    digests = pathlib.Path(args.digests)
    image = pathlib.Path(args.image)
    loader = "fzkml-boot-uefi.efi" if args.firmware == "uefi" else "fzkml-bios-stage2"
    parts = [("kernel", "fzkml-kernel"), ("loader", loader), ("initramfs", "initrd.img")]
    artifacts = [{"role": role, "path": name, "sha256": digest_of(digests, name),
                  "bytes": (image.parent / name).stat().st_size, "version": None} for role, name in parts]
    artifacts.append({"role": "disk-image", "path": image.name, "sha256": digest_of(digests, image.name),
                      "bytes": image.stat().st_size, "version": None})
    return {
        "schema_version": "1.0.0", "record_kind": "physical",
        "name": f"{test}-{result['log'].stem}", "created_utc": meta["started_utc"],
        "source_revision": args.revision, "source_tree_clean": True, "payload": "kernel",
        "outcome": outcome, "expected_outcome": "pass", "artifacts": artifacts,
        "firmware": {"name": args.firmware, "version": args.firmware_revision, "pinned": False, "files": []},
        "machine": {"machine_id": args.machine_id, "vendor": args.vendor, "model": args.model,
                    "firmware_revision": args.firmware_revision, "operator": args.operator,
                    "procedure": "docs/hardware/lab-checklist.md, cold-boot series"},
        "serial": {"path": "serial.log", "sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data)},
        "exit": {"debug_exit_value": None, "process_exit_code": None, "timed_out": timed_out,
                 "duration_ms": meta["duration_ms"]},
        "tests": [{"name": test, "outcome": "pass" if outcome == "pass" else "fail"}],
        "panic": {"detected": bool(panic), "message": panic.group(1) if panic else None},
        "environment": {"harness": "tools/hardware/cold_boots.py", "harness_version": VERSION,
                        "host_os": meta["host_os"], "runner_image": None},
    }


def check(args: argparse.Namespace) -> int:
    digests = pathlib.Path(args.digests)
    kernel = digest_of(digests, "fzkml-kernel")
    results, series = check_series(pathlib.Path(args.dir), args.firmware, kernel, args.boots)
    for r in results:
        print(f"{r['log'].name}: " + ("pass" if not r["problems"] else "FAIL: " + "; ".join(r["problems"])))
    for problem in series:
        print(f"series: {problem}")
    good = sum(not r["problems"] for r in results)
    ok = not series and good == args.boots
    print(f"{args.firmware}: {good} of {len(results)} boots passed, {args.boots} required; "
          f"kernel {kernel}: {'PASS' if ok else 'FAIL'}")
    if args.record:
        needed = ("machine_id", "vendor", "model", "firmware_revision", "operator", "revision", "image")
        missing = [f"--{n.replace('_', '-')}" for n in needed if not getattr(args, n)]
        if missing:
            sys.exit(f"--record also needs {', '.join(missing)}")
        if not re.fullmatch(r"[0-9a-f]{40}", args.revision):
            sys.exit("--revision must be a full commit hash")
        with open(args.image, "rb") as f:
            if hashlib.file_digest(f, "sha256").hexdigest() != digest_of(digests, pathlib.Path(args.image).name):
                sys.exit(f"{args.image} does not have the digest {digests} gives")
        unusable = [r["log"].name for r in results if not {"started_utc", "duration_ms", "host_os"} <= set(r["meta"])]
        if unusable:
            sys.exit(f"no record can be written without the capture data of {', '.join(unusable)}")
        for r in results:
            folder = pathlib.Path(args.record, r["log"].stem)
            folder.mkdir(parents=True)
            (folder / "serial.log").write_bytes(r["data"])
            (folder / "record.json").write_text(json.dumps(record(r, args, kernel), indent=2) + "\n", encoding="utf-8")
        print(f"wrote {len(results)} records to {args.record}")
    return 0 if ok else 1


def open_port(path: str) -> int:
    """The serial port, raw, 115200 8N1, for reading only."""
    fd = os.open(path, os.O_RDONLY | os.O_NOCTTY | os.O_NONBLOCK)
    mode = termios.tcgetattr(fd)
    mode[0] = mode[1] = mode[3] = 0
    mode[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
    mode[4] = mode[5] = termios.B115200
    termios.tcsetattr(fd, termios.TCSANOW, mode)
    termios.tcflush(fd, termios.TCIFLUSH)
    return fd


def capture_one(fd: int, seconds: float, settle: float = 5.0) -> tuple[bytes, bool, list[list[int]]]:
    """Read until `settle` seconds after the end of the boot, or time out. The
    extra time catches a machine that resets after it seemed to finish. Also
    returns [ms, bytes so far] after each read, the ms at most 20 too late."""
    start = time.monotonic()
    data, deadline, ended, times = b"", start + seconds, False, []
    while (left := deadline - time.monotonic()) > 0:
        if select.select([fd], [], [], min(left, 0.5))[0]:
            try:
                data += os.read(fd, 4096)
            except BlockingIOError:
                continue
            times.append([int((time.monotonic() - start) * 1000), len(data)])
            time.sleep(0.02)  # a UART buffers more than this at 115200 baud
        if not ended and END in lines_of(data):
            ended, deadline = True, time.monotonic() + settle
    return data, not ended, times


def capture(args: argparse.Namespace, ask=input) -> int:
    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    fd = open_port(args.port)
    try:
        for n in range(1, args.boots + 1):
            log = out / f"boot-{n:02}.log"
            if log.exists():
                print(f"{log.name} is already there; it stays as it is")
                continue
            ask(f"boot {n} of {args.boots}: cut power, then press Enter ")
            off = time.monotonic()
            while (left := args.off_seconds - (time.monotonic() - off)) > 0:
                print(f"  leave it off for {left:.0f} s more", flush=True)
                time.sleep(min(left, 10))
            ask("  press Enter, then restore power ")
            off_ms = int((time.monotonic() - off) * 1000)
            termios.tcflush(fd, termios.TCIFLUSH)
            started = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
            t0 = time.monotonic()
            data, timed_out, times = capture_one(fd, args.seconds)
            with open(log, "xb") as f:
                f.write(data)
            log.with_suffix(".json").write_text(json.dumps({
                "started_utc": started, "duration_ms": int((time.monotonic() - t0) * 1000),
                "off_ms": off_ms, "timed_out": timed_out, "arrivals": times, "log_sha256": hashlib.sha256(data).hexdigest(),
                "host_os": f"{platform.system()} {platform.release()}"}) + "\n", encoding="utf-8")
            print(f"{log.name}: {len(data)} bytes, " + ("TIMED OUT" if timed_out else "reached the end of the boot"))
    finally:
        os.close(fd)
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    c = sub.add_parser("capture")
    c.add_argument("--port", required=True)
    c.add_argument("--out", required=True)
    c.add_argument("--off-seconds", type=float, required=True)
    c.add_argument("--boots", type=int, default=10)
    c.add_argument("--seconds", type=float, default=180)
    k = sub.add_parser("check")
    k.add_argument("dir")
    k.add_argument("--firmware", required=True, choices=sorted(PATHS))
    k.add_argument("--digests", required=True)
    k.add_argument("--boots", type=int, default=10)
    for name in ("record", "machine-id", "vendor", "model", "firmware-revision", "operator", "revision", "image"):
        k.add_argument(f"--{name}")
    args = parser.parse_args(argv)
    if not 1 <= args.boots <= 99:
        parser.error("--boots must be from 1 to 99")
    return capture(args) if args.command == "capture" else check(args)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
