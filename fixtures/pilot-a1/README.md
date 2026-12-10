# pilot-a1 fixtures (KOS-012)

Contribution-envelope vectors imported byte for byte from
[FZKML/fzkml](https://github.com/FZKML/fzkml) at a pinned commit. They are
the oracle that later envelope verification in this OS is checked against.
They are generated upstream and never regenerated here.

| What | Where |
|---|---|
| Pin and expected constants | [`PIN`](PIN) |
| Imported files, exact upstream paths | [`upstream/`](upstream/) |
| SHA-256 of every imported file | [`SHA256SUMS`](SHA256SUMS) |
| Digest report (generated) | [`DIGEST-REPORT.md`](DIGEST-REPORT.md) |
| Hosted baseline log | [`baseline/hosted-baseline.txt`](baseline/hosted-baseline.txt) |
| Import, verify, report and compare | [`tools/fixtures/pilot_a1.py`](../../tools/fixtures/pilot_a1.py) |
| CI | [`os-fixtures`](../../.github/workflows/os-fixtures.yml), [`tools/ci/os-fixtures.sh`](../../tools/ci/os-fixtures.sh) |

## What is imported

From `780e723eda17f0198998748f124d0825c4a1d0cd`, 16 files:

- `specs/vectors/pilot-a1/manifest.json`, `round.json`, the key registry, two
  setup records and two verifying keys (epochs 3 and 4);
- seven checked-in vectors: `positive-001`, `trailing-bytes-001`,
  `unknown-version-001`, `wrong-key-001`, `wrong-key-002`, `wrong-parent-001`
  and `wrong-profile-001`. The manifest lists eight; the eighth (oversized
  envelope) has no file upstream and is synthesized by upstream's own test,
  so there is nothing to import for it;
- `specs/rejection-codes-v1.json`, the catalogue the expected codes come from;
- `specs/contribution-envelope-v1.json`, which the manifest names by reference.

The manifest hashes 13 of these. It cannot hash itself, and it does not hash
the two `specs/*.json` files it names by reference; `SHA256SUMS` covers all 16,
and the digest report says which check covers each file.

**Licence and origin.** Every imported file is listed as original work under
Apache-2.0 in upstream's `compliance/files.json` at the pin. No third-party
material is imported.

## Checks

`python3 -I tools/fixtures/pilot_a1.py verify` exits non-zero if:

- any file's SHA-256 differs from `SHA256SUMS`, or a file is missing or extra
  under `upstream/`;
- any manifest hash differs from the imported file;
- the relation ID, profile digest, vector set name or vector count in the
  manifest differs from `PIN`;
- a file the manifest names by reference was not imported;
- an expected rejection code is missing from the catalogue, or an expected
  exit code breaks the manifest's convention;
- `DIGEST-REPORT.md` is not what `report` would write now.

`compare-upstream DIR` checks every file against a checkout of upstream at the
pin, which catches a forgery that updates `SHA256SUMS` and the report
together. CI fetches the pin and runs it on every push and PR.

`tools/ci/fixtures-negative.sh` proves the acceptance test: it flips the
first, middle and last byte of each of the 16 files (48 cases), deletes a
file, adds one, changes a `PIN` constant, and forges a consistent change that
only `compare-upstream` can catch. All 53 must be rejected.

`.gitattributes` marks `upstream/**` as `-text` so git never converts line
endings in the imported bytes.

## Hosted baseline

[`baseline/hosted-baseline.txt`](baseline/hosted-baseline.txt) is the
manifest's own check run on upstream at the pin:

```
cargo test --release --locked -p fzkml-core --test verify_cli
```

Stored result: exit 0, `10 passed; 0 failed; 1 ignored`. The ignored test is
`generate_pilot_a1_vectors`, the generator, which is meant to stay ignored.

This was run from a clean target directory on upstream's pinned toolchain
(Rust 1.85.1) in the Linux cloud container this PR was prepared in (Ubuntu
24.04.5, x86_64), by `tools/fixtures/hosted-baseline.sh`. It is not a result
from upstream's own CI. To re-run it on a GitHub runner, start `os-fixtures`
by hand with **hosted_baseline** checked (it also runs weekly). That job
compares the fresh log with the stored one by meaning
(`tools/fixtures/compare_baseline.py`): timing and host lines are ignored,
and any change in the result, the counts, a test's outcome, the commit, the
command or the toolchain fails it. The fresh log is kept as the
`untrusted-hosted-baseline` artifact for 14 days.

## Re-pinning

A re-pin is one PR, with maintainer review, that does all of:

1. Change `commit`, `pinned_on` and, if they changed upstream, the expected
   constants in `PIN`.
2. Check out upstream at the new commit with a clean tree and run
   `python3 -I tools/fixtures/pilot_a1.py import UPSTREAM_DIR`. It reads blobs
   at the `PIN` commit with `git cat-file`, not the working tree.
3. Run `tools/fixtures/hosted-baseline.sh UPSTREAM_DIR
   fixtures/pilot-a1/baseline/hosted-baseline.txt`.
4. Run `tools/ci/os-fixtures.sh UPSTREAM_DIR`.
5. Re-check upstream's `compliance/files.json` for the licence of every file.

Never edit files under `upstream/` by hand, and never regenerate vectors in
this repository.

## Out of scope

The v1 vector set (key epochs 1 and 2) stays verifiable only with the
upstream v1 build and is not imported.
