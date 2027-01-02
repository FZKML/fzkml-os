"""Tests for tpm_eventlog.py.

testdata/tpm holds a real log: OVMF 2024.02 under QEMU 8.2.2 with swtpm 0.7.3
(tpm-tis), written by a scratch UEFI program that extended PCR 8 with
`kernel bytes` and PCR 9 with `cmdline`, then read PCRs 0 to 9 from the TPM.
"""

from __future__ import annotations

import contextlib
import hashlib
import io
import pathlib
import struct
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import tpm_eventlog as tl  # noqa: E402

LOG = HERE / "testdata/tpm/ovmf-2024.02-tpm-tis.eventlog"
PCRS = LOG.with_suffix(".pcrs")
RAW = LOG.read_bytes()
HEADER_LEN = 32 + int.from_bytes(RAW[28:32], "little")


def run(*args) -> tuple[int, str]:
    out = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
        code = tl.main(["replay", *map(str, args)])
    return code, out.getvalue()


def startup(pcr: int = 0) -> tl.Event:
    return tl.Event(pcr, tl.EV_NO_ACTION, {}, b"StartupLocality\0\x03")


class RealLog(unittest.TestCase):
    def test_it_replays_to_the_values_the_tpm_reported(self):
        code, out = run(LOG, "--pcrs", PCRS)
        self.assertEqual(code, 0, out)
        self.assertEqual(out.count(" matches"), 10)
        self.assertIn("0 mismatches in 10 PCRs", out)

    def test_the_last_two_events_are_the_ones_the_program_measured(self):
        events = tl.parse(RAW)[-2:]
        self.assertEqual([(e.pcr, e.type) for e in events], [(8, tl.EV_IPL), (9, tl.EV_IPL)])
        self.assertEqual(events[0].digests[tl.SHA256], hashlib.sha256(b"kernel bytes").digest())

    def test_a_changed_digest_is_a_mismatch(self):
        digest = tl.parse(RAW)[-2].digests[tl.SHA256]
        with tempfile.TemporaryDirectory() as d:
            p = pathlib.Path(d) / "log"
            p.write_bytes(RAW.replace(digest, hashlib.sha256(b"other").digest()))
            code, out = run(p, "--pcrs", PCRS)
        self.assertEqual(code, 1)
        self.assertIn("PCR 8: log gives", out)
        self.assertIn("1 mismatches", out)

    def test_a_dropped_event_is_a_mismatch(self):
        events = tl.parse(RAW)
        self.assertNotEqual(tl.replay(events)[8], tl.replay(events[:-2])[8])


class MalformedLogs(unittest.TestCase):
    def malformed(self, log: bytes):
        with self.assertRaises(tl.Malformed):
            tl.parse(log)

    def test_every_truncation_is_refused_or_ends_at_an_event(self):
        whole = tl.parse(RAW)
        clean = 0
        for n in range(len(RAW)):
            try:
                events = tl.parse(RAW[:n])
            except tl.Malformed:
                continue
            clean += 1
            self.assertEqual(events, whole[: len(events)])
        self.assertEqual(clean, len(whole))  # one per event boundary

    def test_bad_fields(self):
        def patched(at, value):
            return RAW[:at] + struct.pack("<I", value) + RAW[at + 4 :]

        self.malformed(b"")
        self.malformed(patched(0, 1))  # header event not in PCR 0
        self.malformed(patched(28, 0xFFFFFFFF))  # header size
        self.malformed(patched(HEADER_LEN, 24))  # PCR out of range
        self.malformed(patched(HEADER_LEN + 8, 0xFFFFFFFF))  # digest count
        self.malformed(patched(HEADER_LEN + 12, 0xFFFF))  # unknown algorithm

    def test_command_line_reports_2(self):
        with tempfile.TemporaryDirectory() as d:
            empty = pathlib.Path(d) / "x"
            empty.write_bytes(b"")
            self.assertEqual(run(empty)[0], 2)
            # An empty PCR file must not count as "nothing mismatched".
            self.assertEqual(run(LOG, "--pcrs", empty)[0], 2)


class Replay(unittest.TestCase):
    def test_startup_locality(self):
        self.assertEqual(tl.replay([startup()])[0], bytes(31) + b"\x03")
        late = tl.Event(0, tl.EV_SEPARATOR, {tl.SHA256: bytes(32)}, b"")
        with self.assertRaises(tl.Malformed):
            tl.replay([late, startup()])
        with self.assertRaises(tl.Malformed):
            tl.replay([startup(pcr=1)])


class FzkmlEvents(unittest.TestCase):
    ITEMS = {1: b"policy", 2: b"manifest", 3: b"kernel", 4: b"initramfs", 5: b"cmdline"}

    def pcrs(self, **change):
        items = {**self.ITEMS, **{int(k[1:]): v for k, v in change.items()}}
        p = tl.replay(tl.fzkml_events(items))
        return p[tl.PCR_CODE], p[tl.PCR_CONFIG]

    def test_each_input_moves_its_own_pcr_only(self):
        code, config = self.pcrs()
        for kind, (name, pcr) in tl.MEASURED.items():
            c, f = self.pcrs(**{f"k{kind}": b"changed"})
            self.assertEqual(c != code, pcr == tl.PCR_CODE, name)
            self.assertEqual(f != config, pcr == tl.PCR_CONFIG, name)

    def test_absent_empty_and_swapped_differ(self):
        self.assertNotEqual(self.pcrs(k4=None), self.pcrs(k4=b""))
        self.assertNotEqual(self.pcrs(), self.pcrs(k3=b"initramfs", k4=b"kernel"))

    def test_the_separator_closes_the_loader_phase(self):
        events = tl.fzkml_events(self.ITEMS)
        self.assertNotEqual(tl.replay(events)[8], tl.replay(events[:-2])[8])


if __name__ == "__main__":
    unittest.main()
