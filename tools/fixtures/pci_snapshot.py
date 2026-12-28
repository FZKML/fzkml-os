#!/usr/bin/env python3
"""Record PCI configuration space and QEMU's own device list from one Q35
machine, for the tests of crates/fzkml-pci (KOS-403).

    pci_snapshot.py write [DIR]    (default: crates/fzkml-pci/tests/qemu)

QEMU stops after its firmware has assigned the bus numbers and BARs. The
script then reads each function's first 256 bytes through the memory-mapped
window (ECAM), the way the PCI service will, and asks QEMU itself for the
devices (QMP `query-pci`). The two come from different code in QEMU, so the
enumeration in fzkml-pci is checked against QEMU's list, not against itself.

Needs the pinned QEMU and firmware (tools/ci/install-qemu.sh). Output lines:

    qemu VERSION / firmware NAME / buses LAST
    config BB:DD.F HEX             256 bytes
    device BB:DD.F VVVV:DDDD CLASS
    region BB:DD.F BAR mem32|mem64|io ADDRESS SIZE prefetch|-
"""

from __future__ import annotations

import json
import pathlib
import shutil
import socket
import subprocess
import sys
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parents[2]
OVMF = pathlib.Path("/usr/share/OVMF")
# Storage and network as the drivers will meet them, one of each behind a
# root port, and a slot with two functions.
DEVICES = [
    "-device", "pcie-root-port,id=rp1,chassis=1,addr=0x2.0,multifunction=on",
    "-device", "pcie-root-port,id=rp2,chassis=2,addr=0x2.1",
    "-drive", "if=none,id=d0,file=null-co://,format=raw",
    "-device", "virtio-blk-pci,drive=d0,bus=rp1,disable-legacy=on",
    "-drive", "if=none,id=d1,file=null-co://,format=raw",
    "-device", "nvme,serial=test,drive=d1,bus=rp2",
    "-netdev", "user,id=n0,restrict=on",
    "-device", "virtio-net-pci,netdev=n0,addr=0x4,romfile=",
    "-netdev", "user,id=n1,restrict=on",
    "-device", "igb,netdev=n1,addr=0x5,romfile=",
]


class Qmp:
    def __init__(self, path: str):
        self.sock = socket.socket(socket.AF_UNIX)
        for _ in range(100):
            try:
                self.sock.connect(path)
                break
            except OSError:
                time.sleep(0.05)
        self.file = self.sock.makefile("rw")
        self.file.readline()
        self("qmp_capabilities")

    def __call__(self, command: str, **arguments):
        self.file.write(json.dumps({"execute": command, "arguments": arguments}) + "\n")
        self.file.flush()
        while True:
            reply = json.loads(self.file.readline())
            if "error" in reply:
                raise RuntimeError(f"{command}: {reply['error']}")
            if "return" in reply:
                return reply["return"]

    def hmp(self, line: str) -> str:
        return self("human-monitor-command", **{"command-line": line})


def flatten(devices: list[dict], out: list[dict]) -> list[dict]:
    for d in devices:
        out.append(d)
        flatten(d.get("pci_bridge", {}).get("devices", []), out)
    return out


def snapshot(firmware: str) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        args = ["qemu-system-x86_64", "-machine", "q35", "-m", "256", "-accel", "tcg", "-display", "none",
                "-vga", "none", "-serial", "none", "-nodefaults", "-no-reboot", "-boot", "menu=off",
                "-qmp", f"unix:{tmp}/qmp,server,nowait", *DEVICES]
        if firmware == "ovmf":
            shutil.copy(OVMF / "OVMF_VARS_4M.fd", f"{tmp}/vars.fd")
            args += ["-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={OVMF}/OVMF_CODE_4M.fd",
                     "-drive", f"if=pflash,format=raw,unit=1,file={tmp}/vars.fd"]
        vm = subprocess.Popen(args)
        try:
            qmp = Qmp(f"{tmp}/qmp")
            # The firmware is done with the bus when the list stops changing.
            last, same, deadline = None, 0, time.monotonic() + 40
            while same < 6:
                if time.monotonic() > deadline:
                    raise RuntimeError(f"{firmware}: the device list never settled")
                time.sleep(0.5)
                devices = flatten([d for bus in qmp("query-pci") for d in bus["devices"]], [])
                assigned = all(r["address"] not in (-1, 0) for d in devices for r in d["regions"])
                now = json.dumps(devices, sort_keys=True)
                same = same + 1 if now == last and assigned else 0
                last = now
            qmp("stop")
            # Where the firmware put the window: PCIEXBAR, host bridge 0x60.
            qmp.hmp("o /w 0xcf8 0x80000060")
            bar = int(qmp.hmp("i /w 0xcfc").split("=")[1], 16)
            if not bar & 1:
                raise RuntimeError(f"{firmware}: ECAM is off ({bar:#x})")
            ecam, last_bus = bar & 0xF000_0000, {0: 255, 1: 127, 2: 63}[bar >> 1 & 3]
            version = qmp("query-version")
            lines = [f"qemu {version['package'].strip('() ') or version['qemu']}", f"firmware {firmware}",
                     f"buses {last_bus}"]
            buses = sorted({d["bus"] for d in devices})
            for bus in buses:
                dump = pathlib.Path(tmp, "bus")
                qmp("pmemsave", val=ecam + (bus << 20), size=1 << 20, filename=str(dump))
                data = dump.read_bytes()
                for fn in range(256):
                    config = data[fn << 12:(fn << 12) + 256]
                    if config[:2] != b"\xff\xff":
                        lines.append(f"config {bus:02x}:{fn >> 3:02x}.{fn & 7} {config.hex()}")
            for d in sorted(devices, key=lambda d: (d["bus"], d["slot"], d["function"])):
                at = f"{d['bus']:02x}:{d['slot']:02x}.{d['function']}"
                lines.append(f"device {at} {d['id']['vendor']:04x}:{d['id']['device']:04x} {d['class_info']['class']:04x}")
                for r in d["regions"]:
                    kind = "io" if r["type"] == "io" else "mem64" if r["mem_type_64"] else "mem32"
                    lines.append(f"region {at} {r['bar']} {kind} {r['address']:#x} {r['size']:#x} "
                                 + ("prefetch" if r.get("prefetch") else "-"))
            return "\n".join(lines) + "\n"
        finally:
            vm.kill()
            vm.wait()


def main(argv: list[str]) -> int:
    if len(argv) not in (2, 3) or argv[1] != "write":
        print(__doc__, file=sys.stderr)
        return 2
    out = pathlib.Path(argv[2]) if len(argv) == 3 else ROOT / "crates/fzkml-pci/tests/qemu"
    out.mkdir(parents=True, exist_ok=True)
    for firmware in ("ovmf", "seabios"):
        text = snapshot(firmware)
        (out / f"q35-{firmware}.txt").write_text(text, encoding="utf-8")
        print(f"{firmware}: {text.count(chr(10) + 'device ')} devices")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
