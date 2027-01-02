#!/usr/bin/env python3
"""Read and replay a TPM 2.0 event log (proposed KOS-705, #101).

PROPOSAL, NOT IN USE. No loader measures anything today and no CI lane calls
this file. It is the checker half of docs/proposals/measured-boot.md: given
the log firmware and loader wrote, it recomputes the PCR values the log
claims, to compare with values read from the TPM.

    tpm_eventlog.py replay LOG [--pcrs FILE]

LOG is a TCG crypto-agile log: one TCG_PCR_EVENT header (`Spec ID Event03`),
then TCG_PCR_EVENT2 records. FILE has one `<index> <sha256 hex>` line per PCR
read from the TPM. Exit 0 when every PCR in FILE matches, 1 when one does
not, 2 when the log is malformed.

What a match shows: the log is the one those PCRs were extended with. It does
not show that the measured software is good, and it does not show who
produced the PCR values: that needs a quote, signed by a key in the TPM.
"""

from __future__ import annotations

import argparse
import dataclasses
import hashlib
import pathlib
import struct
import sys

SHA256 = 0x000B
DIGEST_SIZES = {0x0004: 20, 0x000B: 32, 0x000C: 48, 0x000D: 64}
EV_NO_ACTION, EV_SEPARATOR, EV_IPL = 0x3, 0x4, 0xD
PCR_COUNT = 24
MAX_EVENT_DATA = 1 << 20
MAX_EVENTS = 4096

# --- The events the FZKML loader would add ---------------------------------

FZKML_MAGIC = b"FZKMEAS1"
FZKML_EVENT = struct.Struct("<8sIIQ32s")  # magic, kind, flags, size, SHA-256
PCR_CODE, PCR_CONFIG = 8, 9
ABSENT = 1
# kind: (name, PCR). Always all of them, in this order.
MEASURED = {
    1: ("policy", PCR_CODE),
    2: ("manifest", PCR_CODE),
    3: ("kernel", PCR_CODE),
    4: ("initramfs", PCR_CODE),
    5: ("cmdline", PCR_CONFIG),
}
HANDOFF = bytes(4)


class Malformed(Exception):
    pass


@dataclasses.dataclass(frozen=True)
class Event:
    pcr: int
    type: int
    digests: dict[int, bytes]
    data: bytes


class _Reader:
    def __init__(self, data: bytes) -> None:
        self.data, self.at = data, 0

    def take(self, n: int) -> bytes:
        if n > len(self.data) - self.at:
            raise Malformed(f"{n} bytes wanted at offset {self.at}, {len(self.data) - self.at} left")
        self.at += n
        return self.data[self.at - n : self.at]

    def u16(self) -> int:
        return int.from_bytes(self.take(2), "little")

    def u32(self) -> int:
        return int.from_bytes(self.take(4), "little")

    def data_field(self) -> bytes:
        size = self.u32()
        if size > MAX_EVENT_DATA:
            raise Malformed(f"event data of {size} bytes")
        return self.take(size)


def parse(log: bytes) -> list[Event]:
    """Every event after the header, or `Malformed`."""
    r = _Reader(log)
    pcr, kind, digest = r.u32(), r.u32(), r.take(20)
    spec = _Reader(r.data_field())
    if (pcr, kind, digest) != (0, EV_NO_ACTION, bytes(20)) or spec.take(16) != b"Spec ID Event03\0":
        raise Malformed("not a crypto-agile log")
    spec.take(8)  # platform class, spec version and errata, size of UINTN
    sizes = {}
    for _ in range(spec.u32()):
        alg, size = spec.u16(), spec.u16()
        if DIGEST_SIZES.get(alg, size) != size or alg in sizes:
            raise Malformed(f"algorithm {alg:#x} with {size}-byte digests")
        sizes[alg] = size
    if SHA256 not in sizes:
        raise Malformed("no SHA-256 bank")
    events = []
    while r.at < len(log):
        if len(events) == MAX_EVENTS:
            raise Malformed(f"more than {MAX_EVENTS} events")
        pcr, kind, count = r.u32(), r.u32(), r.u32()
        if pcr >= PCR_COUNT:
            raise Malformed(f"PCR {pcr}")
        digests: dict[int, bytes] = {}
        if count != len(sizes):
            raise Malformed(f"{count} digests, {len(sizes)} banks")
        for _ in range(count):
            alg = r.u16()
            if alg not in sizes or alg in digests:
                raise Malformed(f"digest algorithm {alg:#x}")
            digests[alg] = r.take(sizes[alg])
        events.append(Event(pcr, kind, digests, r.data_field()))
    return events


def extend(pcr: bytes, digest: bytes) -> bytes:
    return hashlib.sha256(pcr + digest).digest()


def replay(events: list[Event]) -> list[bytes]:
    """The SHA-256 PCR values the log claims."""
    pcrs = [bytes(32)] * 17 + [b"\xff" * 32] * 6 + [bytes(32)]
    for i, e in enumerate(events):
        if e.type == EV_NO_ACTION:
            # Not extended. A StartupLocality event says PCR 0 started from
            # the locality TPM2_Startup came from.
            if e.data[:16] == b"StartupLocality\0" and len(e.data) == 17:
                if e.pcr != 0 or any(x.pcr == 0 and x.type != EV_NO_ACTION for x in events[:i]):
                    raise Malformed("StartupLocality after PCR 0 was extended")
                pcrs[0] = bytes(31) + e.data[16:]
            continue
        pcrs[e.pcr] = extend(pcrs[e.pcr], e.digests[SHA256])
    return pcrs


def fzkml_events(items: dict[int, bytes | None]) -> list[Event]:
    """The records a loader would add for `items`, in order, with the separators."""
    out = []
    for kind, (_, pcr) in MEASURED.items():
        data = items.get(kind)
        flags, body = (ABSENT, b"") if data is None else (0, data)
        # What is extended is the hash of this record, which is also the
        # event data. So the log can be checked without the files, and an
        # absent file and an empty one, or the same bytes in two roles, differ.
        record = FZKML_EVENT.pack(FZKML_MAGIC, kind, flags, len(body), hashlib.sha256(body).digest())
        out.append(Event(pcr, EV_IPL, {SHA256: hashlib.sha256(record).digest()}, record))
    for pcr in (PCR_CODE, PCR_CONFIG):
        out.append(Event(pcr, EV_SEPARATOR, {SHA256: hashlib.sha256(HANDOFF).digest()}, HANDOFF))
    return out


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description="Replay a TPM 2.0 event log (KOS-705); not in use.")
    ap.add_argument("cmd", choices=["replay"])
    ap.add_argument("log", type=pathlib.Path)
    ap.add_argument("--pcrs", type=pathlib.Path)
    a = ap.parse_args(argv)
    try:
        events = parse(a.log.read_bytes())
        got = replay(events)
        want = {}
        for line in a.pcrs.read_text().splitlines() if a.pcrs else ():
            index, value = line.split()
            if int(index) not in range(PCR_COUNT) or len(bytes.fromhex(value)) != 32:
                raise ValueError(line)
            want[int(index)] = bytes.fromhex(value)
        if a.pcrs and not want:
            raise ValueError("no PCR values")
    except (Malformed, ValueError) as e:
        print(f"malformed: {e}", file=sys.stderr)
        return 2
    bad = 0
    for i, value in enumerate(got):
        if i in want and want[i] != value:
            bad += 1
            print(f"PCR {i}: log gives {value.hex()}, TPM has {want[i].hex()}")
        elif i in want or (not want and any(e.pcr == i for e in events)):
            print(f"PCR {i}: {value.hex()}" + (" matches" if want else ""))
    print(f"{len(events)} events, {bad} mismatches in {len(want)} PCRs compared")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
