#!/usr/bin/env python3
"""Tests of round_outcome.py, on the recorded outcome and a receipt made up here."""

import contextlib
import copy
import io
import json
import pathlib
import sys
import tempfile
import unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import round_outcome as tool  # noqa: E402

RECORDED = HERE.parents[1] / "fixtures/rounds/pilot-a1-780e723.json"
STATE = {"version": 2, "sequence": 0, "model": 8, "momentum": None, "snapshot": [7] * 32}
RECEIPT = {
    "version": "fzkml-receipt-v1",
    "certificate": {"model": 9, "parent": [1] * 32, "child": [2] * 32, "predecessor": None, "signature": [3] * 64},
    "released": {"model": 9, "parent": [1] * 32, "child": {**STATE, "model": 9}},
    "context": {"parent": STATE, "weights": [1, 2, 1], "clients": [[1] * 32, [2] * 32], "expires_at": 5},
    "accepted": [{"weight": 1, "proof": [4] * 128, "credential": {"serial": [1] * 32, "signature": [5] * 64}}],
    "shares": [{"recipient": 1, "share": [6] * 32}],
    "authority_chain": [],
    "verifying_key": "00",
}


def changed(**where):
    r = copy.deepcopy(RECEIPT)
    for path, value in where.items():
        *way, last = path.split("__")
        at = r
        for k in way:
            at = at[int(k) if k.isdigit() else k]
        at[int(last) if last.isdigit() else last] = value
    return r


class Outcome(unittest.TestCase):
    def test_what_is_decided_is_compared_and_what_is_fresh_is_not(self):
        base = tool.compared(RECEIPT)
        for fresh in (
            {"certificate__signature": [9] * 64},
            {"context__expires_at": 6},
            {"accepted__0__proof": [9] * 128},
            {"shares__0__share": [9] * 32},
            {"verifying_key": "01"},
        ):
            self.assertEqual(tool.differences(base, tool.compared(changed(**fresh))), [], fresh)
        for same in (
            {"certificate__model": 10},
            {"certificate__child": [9] * 32},
            {"released__child__snapshot": [9] * 32},
            {"context__weights": [1, 1, 2]},
            {"context__clients__1": [3] * 32},
            {"accepted__0__weight": 2},
            {"shares__0__recipient": 3},
            {"certificate__predecessor": [9] * 32},
        ):
            self.assertEqual(len(tool.differences(base, tool.compared(changed(**same)))), 1, same)

    def test_a_missing_or_second_entry_is_a_difference(self):
        base = tool.compared(RECEIPT)
        for r in (changed(accepted=RECEIPT["accepted"] * 2), changed(shares=[])):
            self.assertTrue(tool.differences(base, tool.compared(r)))

    def test_an_unknown_field_stops_it(self):
        for where in ({"extra": 1}, {"certificate__extra": None}, {"released__child__extra": 1}, {"authority_chain": [{"a": 1}]}):
            with self.assertRaises(tool.Unexpected):
                tool.compared(changed(**where))

    def test_a_publication_says_what_the_receipt_says(self):
        whole = {"certificate": RECEIPT["certificate"], "released": RECEIPT["released"]}
        self.assertEqual(tool.publication(RECEIPT, whole), ["certificate", "released"])
        fewer = {"version": "x", "model": 9, "parent_state": "01" * 32, "child_state": "02" * 32}
        self.assertEqual(len(tool.publication(RECEIPT, fewer)), 4)
        for bad in ({"model": 8}, {"child_state": "01" * 32}, {"new": 1}, {"released": {}}):
            with self.assertRaises(tool.Unexpected):
                tool.publication(RECEIPT, bad)

    def test_the_verifier_has_to_say_what_it_exits_with(self):
        for code, said, want in ((0, {"accepted": True}, "accepted"), (3, {"accepted": False, "code": "x"}, "x")):
            with mock.patch.object(tool, "call", return_value=(code, said)):
                self.assertEqual(tool.verdict("v", "a", "r"), want)
        with mock.patch.object(tool, "call", return_value=(0, {"accepted": False})):
            with self.assertRaises(tool.Unexpected):
                tool.verdict("v", "a", "r")

    def test_the_recorded_outcome_is_the_round_of_the_demo(self):
        o = json.loads(RECORDED.read_text())
        numbers = [[r["receipt"][f"certificate.{k}"] for k in ("weighted_sum", "denominator", "model")] for r in o["rounds"]]
        self.assertEqual(numbers, [[36, 4, 9], [40, 4, 10]])
        self.assertEqual([r["verdict"] for r in o["rounds"]] + [o["chain"]], ["accepted"] * 3)
        self.assertEqual(set(o["changed_receipts"]), set(tool.MUTATIONS))
        self.assertEqual(set(o["broken_chains"]), set(tool.CHAINS))
        self.assertNotIn("accepted", {*o["changed_receipts"].values(), *o["broken_chains"].values()})

    def test_compare_says_so(self):
        o = json.loads(RECORDED.read_text())
        o["rounds"][1]["events"].reverse()
        with tempfile.TemporaryDirectory() as d:
            other = pathlib.Path(d, "o.json")
            other.write_text(json.dumps(o))
            for file, want in ((RECORDED, 0), (other, 1), (__file__, 2)):
                with mock.patch.object(sys, "argv", ["x", "compare", str(RECORDED), str(file)]):
                    with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                        self.assertEqual(tool.main(), want)


if __name__ == "__main__":
    unittest.main()
