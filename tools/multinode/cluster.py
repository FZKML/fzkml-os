#!/usr/bin/env python3
"""Boot several QEMU machines on one network that loses, repeats, reorders or
cuts traffic on purpose (KOS-511; docs/multi-node.md).

    cluster.py run CONFIG --scenario NAME --seed TEXT --out DIR [--seconds N]
    cluster.py scenarios

Every node is a machine of its own: its own QEMU process, disk, MAC address,
UUID and serial port. The nodes reach each other only through the switch in
this program; they have no way to the host or to the internet. A frame whose
source address is not its node's is dropped and noted.

Whether a frame is lost, repeated or held back depends only on the seed, the
sender and the frame's number, so the same traffic meets the same faults. The
traffic itself is not the same twice.

DIR gets:
  NODE.log          what the node's serial port sent
  timeline.jsonl    every serial line, fault, start and stop of all nodes, with
                    milliseconds of one clock, that of this program
  sent.pcap         every frame as its node sent it
  delivered.pcap    every frame as a node received it
  run.json          the configuration, the scenario, the seed, the digests of
                    the images and the exact QEMU command lines
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import selectors
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time

HOLD_MS = 40  # a frame held back is overtaken by whatever comes in this time
# Chances in percent; `cut` and `restart` name a node by its role.
SCENARIOS: dict[str, dict] = {
    "baseline": {},
    "loss": {"lost": 10},
    "duplicates": {"repeated": 20},
    "reordering": {"held": 20},
    "dropped-recipient": {"cut": "recipient"},
    "authority-restart": {"restart": "authority"},
    # An old epoch is something a node says, not something a network does: the
    # node's image has to do it. The network is left alone.
    "stale-epoch": {},
}


def chance(seed: str, what: str, node: str, number: int) -> float:
    """From 0 to 100, the same everywhere."""
    h = hashlib.sha256(f"{seed}:{what}:{node}:{number}".encode()).digest()
    return int.from_bytes(h[:8], "big") / 2**64 * 100


def check_config(c: dict) -> list[str]:
    wrong = []
    nodes = c.get("nodes", [])
    if len(nodes) < 3:
        wrong.append("needs at least three nodes")
    for key in ("name", "mac", "uuid"):
        values = [n.get(key) for n in nodes]
        if len(set(values)) != len(values) or None in values:
            wrong.append(f"every node needs a {key} of its own")
    for n in nodes:
        if not re.fullmatch(r"[a-z][a-z0-9-]{0,30}", str(n.get("name"))):
            wrong.append(f"{n.get('name')}: not a name")
        # Locally administered, one receiver: never a real card's address.
        if not re.fullmatch(r"[0-9a-f][26ae](:[0-9a-f]{2}){5}", str(n.get("mac"))):
            wrong.append(f"{n.get('name')}: {n.get('mac')} is not a locally administered address")
        if n.get("firmware") not in ("uefi", "legacy-bios"):
            wrong.append(f"{n.get('name')}: firmware is uefi or legacy-bios")
    roles = [r for n in nodes for r in n.get("roles", [])]
    wrong += [f"role {r} is on more than one node" for r in sorted({r for r in roles if roles.count(r) > 1})]
    return wrong


class Capture:
    """A pcap file: microseconds since the start of the run."""

    def __init__(self, path: pathlib.Path) -> None:
        self.file = open(path, "xb")
        self.file.write(struct.pack("<IHHiIII", 0xA1B2C3D4, 2, 4, 0, 0, 65535, 1))

    def add(self, seconds: float, frame: bytes) -> None:
        self.file.write(struct.pack("<IIII", int(seconds), int(seconds % 1 * 1e6), len(frame), len(frame)) + frame)


class Port:
    def __init__(self, node: dict) -> None:
        self.node, self.name = node, node["name"]
        self.mac = bytes.fromhex(node["mac"].replace(":", ""))
        self.link: socket.socket | None = None
        self.buffer = b""
        self.unsent = b""  # the rest of a frame that is partly with the node
        self.frames = 0  # sent by this node
        self.up = True


class Switch:
    """Frames in, frames out, and what went wrong on purpose."""

    def __init__(self, nodes: list[dict], faults: dict, seed: str, note, sent: Capture, delivered: Capture) -> None:
        self.ports = {n["name"]: Port(n) for n in nodes}
        self.faults, self.seed, self.note, self.sent, self.delivered = faults, seed, note, sent, delivered
        self.held: list[tuple[float, str, int, bytes]] = []  # when, from, number, frame

    def connect(self, port: Port, link: socket.socket) -> None:
        """A node that does not read must not hold up the others."""
        link.setblocking(False)
        port.link, port.unsent = link, b""

    def hits(self, what: str, port: Port) -> bool:
        return chance(self.seed, what, port.name, port.frames) < self.faults.get(what, 0)

    def received(self, port: Port, data: bytes, now: float) -> None:
        """Bytes from a node: each frame after its length."""
        port.buffer += data
        while len(port.buffer) >= 4:
            size = int.from_bytes(port.buffer[:4], "big")
            if len(port.buffer) < 4 + size:
                return
            frame, port.buffer = port.buffer[4:4 + size], port.buffer[4 + size:]
            self.frame(port, frame, now)

    def frame(self, port: Port, frame: bytes, now: float) -> None:
        port.frames += 1
        self.sent.add(now, frame)
        if len(frame) < 14 or frame[6:12] != port.mac:
            self.note(now, node=port.name, event="wrong source address", frame=port.frames)
            return
        if not port.up:
            self.note(now, node=port.name, event="cut off", frame=port.frames)
            return
        if self.hits("lost", port):
            self.note(now, node=port.name, event="lost", frame=port.frames)
            return
        if self.hits("held", port):
            self.note(now, node=port.name, event="held", frame=port.frames)
            self.held.append((now + HOLD_MS / 1000, port.name, port.frames, frame))
            return
        self.deliver(port.name, frame, now)
        if self.hits("repeated", port):
            self.note(now, node=port.name, event="repeated", frame=port.frames)
            self.deliver(port.name, frame, now)

    def tick(self, now: float) -> None:
        due = [h for h in self.held if h[0] <= now]
        self.held = [h for h in self.held if h[0] > now]
        for _, name, _, frame in due:
            self.deliver(name, frame, now)
        for port in self.ports.values():
            if port.link:
                self.flush(port)

    def deliver(self, source: str, frame: bytes, now: float) -> None:
        for port in self.ports.values():
            # Bit 0 of the first byte: for more than one receiver.
            if port.name == source or not (frame[0] & 1 or frame[:6] == port.mac):
                continue
            if not port.up:
                self.note(now, node=port.name, event="not delivered: cut off")
                continue
            if not port.link:
                self.note(now, node=port.name, event="not delivered: no machine")
                continue
            if self.send(port, len(frame).to_bytes(4, "big") + frame):
                self.delivered.add(now, frame)
            else:  # it does not read, or it is gone
                self.note(now, node=port.name, event="not delivered: does not receive")

    def send(self, port: Port, data: bytes) -> bool:
        """Give the node the whole frame or nothing of it."""
        self.flush(port)
        if port.unsent:
            return False
        port.unsent = data
        self.flush(port)
        if len(port.unsent) == len(data):
            port.unsent = b""
            return False
        return True

    def flush(self, port: Port) -> None:
        try:
            while port.unsent:
                port.unsent = port.unsent[port.link.send(port.unsent):]
        except OSError:
            pass


def command(node: dict, memory: int, folder: pathlib.Path) -> list[str]:
    """One machine with nothing but a disk, a network card and a serial port."""
    out = ["qemu-system-x86_64", "-name", node["name"], "-uuid", node["uuid"], "-machine", "q35", "-m", str(memory),
           "-nodefaults", "-display", "none", "-no-reboot", "-serial", "stdio",
           "-netdev", f"stream,id=n0,server=off,addr.type=unix,addr.path={folder / node['name']}",
           "-device", f"virtio-net-pci,netdev=n0,mac={node['mac']}"]
    if node.get("disk"):
        # Changes go to a temporary file: every run starts from the same bytes.
        out += ["-drive", f"if=virtio,format=raw,snapshot=on,file={node['disk']}"]
    if node["firmware"] == "uefi":
        out += ["-drive", "if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd",
                "-drive", f"if=pflash,format=raw,file={folder / node['name']}.vars"]
    return out


class Node:
    def __init__(self, port: Port, argv: list[str], listener: socket.socket, log) -> None:
        self.port, self.argv, self.listener, self.log = port, argv, listener, log
        self.process: subprocess.Popen | None = None
        self.partial = b""

    def start(self) -> None:
        for n, a in enumerate(self.argv):
            if a.endswith(".vars"):  # firmware settings are new at every start
                shutil.copy("/usr/share/OVMF/OVMF_VARS_4M.fd", a.split("file=")[1])
        self.process = subprocess.Popen(self.argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    def stop(self) -> None:
        """At once, as if its power were cut."""
        if self.process:
            self.process.kill()
            self.process.wait()
            self.process.stdout.close()
        if self.port.link:
            self.port.link.close()
        self.process, self.port.link, self.port.buffer = None, None, b""


def run(config: dict, scenario: str, seed: str, out: pathlib.Path, seconds: float, argv_of=command) -> dict:
    """Returns how often each event was noted."""
    faults = SCENARIOS[scenario]
    target = next((n["name"] for n in config["nodes"] for r in n["roles"] if r in (faults.get("cut"), faults.get("restart"))), None)
    if ("cut" in faults or "restart" in faults) and not target:
        sys.exit(f"{scenario}: no node has the role it needs")
    out.mkdir(parents=True)
    folder = pathlib.Path(tempfile.mkdtemp(prefix="fzkml-nodes-"))  # socket paths must be short
    counts: dict[str, int] = {}
    epoch = time.monotonic()
    timeline = open(out / "timeline.jsonl", "x", encoding="utf-8")

    def note(at: float, **what) -> None:
        timeline.write(json.dumps({"ms": int(at * 1000)} | what) + "\n")
        if "event" in what:
            counts[what["event"]] = counts.get(what["event"], 0) + 1

    sent, delivered = Capture(out / "sent.pcap"), Capture(out / "delivered.pcap")
    switch = Switch(config["nodes"], faults, seed, note, sent, delivered)
    select, nodes = selectors.DefaultSelector(), {}
    trigger = config.get("fault_after_line")  # the serial line at which to cut or restart
    done = config.get("done_line")
    finished: set[str] = set()
    fault = "waiting" if target else "none"
    back = 0.0

    def up(node: Node, at: float) -> None:
        node.start()
        select.register(node.process.stdout, selectors.EVENT_READ, ("serial", node))
        note(at, node=node.port.name, event="started")

    def down(node: Node, at: float) -> None:
        for f in (node.process.stdout, node.port.link):
            if f and f.fileno() in select.get_map():
                select.unregister(f)
        node.stop()
        note(at, node=node.port.name, event="stopped")

    try:
        for n in config["nodes"]:
            listener = socket.socket(socket.AF_UNIX)
            listener.bind(str(folder / n["name"]))
            listener.listen()
            node = Node(switch.ports[n["name"]], argv_of(n, config.get("memory_mib", 512), folder), listener, open(out / f"{n['name']}.log", "xb"))
            nodes[n["name"]] = node
            select.register(listener, selectors.EVENT_READ, ("connect", node))
        (out / "run.json").write_text(json.dumps({
            "config": config, "scenario": scenario, "faults": faults, "seed": seed,
            "images": {n["name"]: digest(n["disk"]) if n.get("disk") else None for n in config["nodes"]},
            "commands": {name: node.argv for name, node in nodes.items()}}, indent=2) + "\n", encoding="utf-8")
        for node in nodes.values():
            up(node, time.monotonic() - epoch)
        while (now := time.monotonic() - epoch) < seconds and finished != set(nodes):
            for key, _ in select.select(0.005):
                kind, node = key.data
                now = time.monotonic() - epoch
                if kind == "connect":
                    link, _ = node.listener.accept()
                    switch.connect(node.port, link)
                    select.register(link, selectors.EVENT_READ, ("frames", node))
                    continue
                try:
                    data = key.fileobj.recv(65536) if kind == "frames" else key.fileobj.read1(65536)
                except OSError:
                    data = b""
                if not data:
                    select.unregister(key.fileobj)
                    note(now, node=node.port.name, event=f"{kind} ended")
                    continue
                if kind == "frames":
                    switch.received(node.port, data, now)
                    continue
                node.log.write(data)
                *lines, node.partial = (node.partial + data).split(b"\n")
                for line in lines:
                    text = line.decode("utf-8", "replace").strip()
                    note(now, node=node.port.name, line=text)
                    if text == done:
                        finished.add(node.port.name)
                    if fault == "waiting" and node.port.name == target and trigger and text == trigger:
                        fault = "now"
            switch.tick(now)
            if fault == "now":
                fault, back = "on", now + config.get("fault_seconds", 5)
                if "cut" in faults:
                    switch.ports[target].up = False
                    note(now, node=target, event="link down")
                else:
                    down(nodes[target], now)
            elif fault == "on" and now >= back:
                fault = "over"
                if "cut" in faults:
                    switch.ports[target].up = True
                    note(now, node=target, event="link up")
                else:
                    up(nodes[target], now)
        note(time.monotonic() - epoch, event="finished" if finished == set(nodes) else "time is up")
    finally:
        for node in nodes.values():
            node.stop()
            node.listener.close()
            node.log.close()
        for f in (timeline, sent.file, delivered.file):
            f.close()
        select.close()
        shutil.rmtree(folder)
    return counts


def digest(path: str) -> str:
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run")
    r.add_argument("config")
    r.add_argument("--scenario", required=True, choices=SCENARIOS)
    r.add_argument("--seed", required=True)
    r.add_argument("--out", required=True)
    r.add_argument("--seconds", type=float, default=600)
    sub.add_parser("scenarios")
    args = parser.parse_args(argv)
    if args.command == "scenarios":
        for name, faults in SCENARIOS.items():
            print(name, json.dumps(faults))
        return 0
    config = json.loads(pathlib.Path(args.config).read_text(encoding="utf-8"))
    if wrong := check_config(config):
        sys.exit("\n".join(wrong))
    counts = run(config, args.scenario, args.seed, pathlib.Path(args.out), args.seconds)
    print(json.dumps(counts, sort_keys=True))
    return 0 if counts.get("finished") else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
