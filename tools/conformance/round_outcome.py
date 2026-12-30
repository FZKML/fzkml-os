#!/usr/bin/env python3
"""KOS-510: what has to be equal when the same round runs here and hosted.

    round_outcome.py record --demo DIR --bin DIR [--out FILE]
    round_outcome.py compare FILE FILE

`record` reads what upstream's `fzkml-run demo --rounds 2 --fault K4` left in DIR, or
a run of the OS that left the same files, and has the hosted `fzkml-verify` in `--bin`
check every receipt, the five changed ones and the five broken chains. It writes the
outcome as JSON with sorted keys. `compare` says where two outcomes differ.

Every field of a receipt is either compared or fresh:

- compared: the numbers, the states with their digests, the profile, the relation, who
  took part with what weight, and which recipients gave a share;
- fresh: keys, signatures, proofs, commitments, times, and every ID and root over any
  of these. Two hosted runs differ in them too.

A field that is in neither list stops this, so that a new one is not overlooked.

`fixtures/rounds/README.md` says what the recorded outcome is of. Equal outcomes say
that two runs decided the same. They are no independent verification.

Exit: 0 if done or equal, 1 if the outcomes differ, 2 if something is not as expected.
"""

import argparse
import json
import pathlib
import re
import subprocess
import sys

VERSION = "fzkml-os-round-outcome-v1"
MUTATIONS = ("changed_model", "removed_contribution", "swapped_share", "wrong_verifying_key", "foreign_permit")
CHAINS = (
    "round2_with_stale_parent",
    "reordered_receipts",
    "receipt2_without_certificate1",
    "receipt2_linking_other_ledger_certificate",
    "released_model_outside_next_context_range",
)

# Paths as `flat` writes them, with `[]` for any place in a list.
FRESH = re.compile(
    r"""verifying_key
    |certificate\.(proof_key|run_id|context|session|accepted_root|release_id
        |observer_ledger_root|predecessor|authority|signature)
    |released\.(release_id|context|accepted_root)
    |context\.(session|recipients\[\]|recipient_encryption_keys\[\]|issuer|authority
        |proof_key|expires_at|parent_release)
    |accepted\[\]\.(context|output|coefficient|data|child_state|proof|signature
        |credential\.(public_key|signature))
    |permit\.(context|accepted_root|release_id|signature)
    |shares\[\]\.(context|accepted_root|release_id|share|blind|signature)""",
    re.X,
)
STATE = r"(version|sequence|model_id|model_version|model|optimizer|momentum|error_feedback|preprocessing|initialization|local_steps|policy|snapshot|value_kind)"
COMPARED = re.compile(
    rf"""version
    |certificate\.(version|profile|relation_id|key_epoch|round|parent|child|weighted_sum
        |denominator|model|observation|writer_epoch|rotations)
    |released\.(weighted_sum|denominator|model|parent|child\.{STATE})
    |context\.(version|profile_digest|relation_id|key_epoch|round|parent\.{STATE}
        |clients\[\]|weights|dimensions|encoding|max_corrupt_recipients
        |max_unavailable_recipients|max_contributions_per_entity|supersedes)
    |accepted\[\]\.(weight|credential\.(serial|entity|first_round|last_round))
    |shares\[\]\.recipient
    # These only if there is nothing in them.
    |accepted|shares|authority_chain""",
    re.X,
)


class Unexpected(Exception):
    pass


def flat(value, path=""):
    """The leaves of a JSON value with their paths. Bytes are written as hex."""
    if isinstance(value, dict):
        for key, inner in value.items():
            yield from flat(inner, f"{path}.{key}" if path else key)
    elif isinstance(value, list):
        if all(type(x) is int for x in value):
            octets = len(value) >= 32 and all(0 <= x < 256 for x in value)
            yield path, bytes(value).hex() if octets else value
            return
        for i, inner in enumerate(value):
            yield from flat(inner, f"{path}[{i}]")
    else:
        yield path, value


def compared(receipt):
    """The fields of a receipt that have to be equal, and those that are null though
    they are fresh, as the first certificate's predecessor is."""
    out = {}
    for path, value in flat(receipt):
        general = re.sub(r"\[\d+\]", "[]", path)
        fresh, same = FRESH.fullmatch(general), COMPARED.fullmatch(general)
        if bool(fresh) == bool(same):
            raise Unexpected(f"receipt field {path}: not known whether it is compared")
        if same:
            out[path] = value
        elif value is None:
            out[path] = "absent"
        else:
            out[path] = "fresh"
    return out


def load(path):
    try:
        return json.loads(pathlib.Path(path).read_text())
    except (OSError, ValueError) as e:
        raise Unexpected(f"{path}: {e}") from e


def call(*args):
    done = subprocess.run([str(a) for a in args], capture_output=True, text=True, timeout=60, env={})
    if done.returncode not in (0, 3):
        raise Unexpected(f"{args[0]} exited with {done.returncode}: {done.stderr[-300:]}")
    try:
        return done.returncode, json.loads(done.stdout)
    except ValueError as e:
        raise Unexpected(f"{args[0]}: no JSON") from e


def verdict(verifier, anchors, *receipts, chain=False):
    code, said = call(verifier, "receipt", *(["--chain"] if chain else []), *receipts, "--trust", anchors)
    if (code == 0) != said.get("accepted"):
        raise Unexpected("the verifier's exit code and words differ")
    return "accepted" if code == 0 else said["code"]


def events(run, setup, ledger):
    code, said = call(run, "events", "--setup", setup, "--ledger", ledger)
    if code != 0:
        raise Unexpected("no events")
    return [e["kind"] for e in sorted(said, key=lambda e: e["sequence"])]


def record(demo, bin_dir):
    verifier, run = bin_dir / "fzkml-verify", bin_dir / "fzkml-run"
    report, anchors = load(demo / "demo-report.json"), demo / "anchors.json"
    files = [demo / f"{r['release_id']}.json" for r in report["rounds"]]
    if len(files) != 2:
        raise Unexpected("not a demo of two rounds")
    setups = (demo / "setup", demo / "setup-round-2")
    refused = [s for s in report["refused_client_status"]["submissions"] if s["state"] == "rejected"]
    rounds = []
    for file, setup in zip(files, setups):
        release = load(file)["certificate"]["release_id"]
        published = load(demo / "published" / f"{bytes(release).hex()}.publication.json")
        rounds.append(
            {
                "receipt": compared(load(file)),
                "verdict": verdict(verifier, anchors, file),
                "events": events(run, setup, demo / "authority" / "ledger.sqlite"),
                # What it says of the same round may not differ from the receipt.
                "publication": publication(load(file), published),
            }
        )
    chains = {n: [demo / "chain-mutations" / n / f"receipt-{i}.json" for i in (1, 2)] for n in CHAINS}
    return {
        "version": VERSION,
        "refused_client": [[s["serial"], s["code"]] for s in refused],
        "authority_stopped_with": report["authority_fault_exit"],
        "rounds": rounds,
        "chain": verdict(verifier, anchors, *files, chain=True),
        "changed_receipts": {n: verdict(verifier, anchors, demo / "mutations" / f"{n}.json") for n in MUTATIONS},
        "broken_chains": {n: verdict(verifier, anchors, *f, chain=True) for n, f in chains.items()},
    }


def publication(receipt, published):
    """The names of what is published. Each value is in the receipt too."""
    known = {**receipt["certificate"], **receipt["released"]}
    # Newer revisions publish fewer fields, some under other names.
    known.update(known["child"] if isinstance(known["child"], dict) else {})
    known.update(parent_state=known["parent"], child_state=receipt["certificate"]["child"])
    out = []
    # Version 2 has the roots in an object of their own.
    for name, value in [*published.items(), *published.get("roots", {}).items()]:
        if name == "roots":
            continue
        if name in ("certificate", "released"):
            good = value == receipt[name]
        else:
            is_id = isinstance(known.get(name), list)
            good = name == "version" or (bytes(known[name]).hex() if is_id else known.get(name)) == value
        if not good:
            raise Unexpected(f"published {name} is not the receipt's")
        out.append(name)
    return sorted(out)


def differences(a, b):
    a, b = dict(flat(a)), dict(flat(b))
    missing = "(none)"
    return [(k, a.get(k, missing), b.get(k, missing)) for k in sorted({*a, *b}) if a.get(k, missing) != b.get(k, missing)]


def main():
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="what", required=True)
    r = sub.add_parser("record")
    r.add_argument("--demo", type=pathlib.Path, required=True)
    r.add_argument("--bin", type=pathlib.Path, required=True)
    r.add_argument("--out", type=pathlib.Path)
    c = sub.add_parser("compare")
    c.add_argument("a")
    c.add_argument("b")
    args = p.parse_args()
    try:
        if args.what == "record":
            text = json.dumps(record(args.demo.resolve(), args.bin.resolve()), indent=1, sort_keys=True) + "\n"
            args.out.write_text(text) if args.out else print(text, end="")
            return 0
        a, b = load(args.a), load(args.b)
        if a.get("version") != VERSION or b.get("version") != VERSION:
            raise Unexpected("not an outcome of this version")
        found = differences(a, b)
    except (Unexpected, KeyError, subprocess.TimeoutExpired) as e:
        print(f"round-outcome: {e!r}", file=sys.stderr)
        return 2
    for path, x, y in found:
        print(f"{path}: {x} / {y}")
    print("round-outcome:", f"{len(found)} differences" if found else "equal")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
