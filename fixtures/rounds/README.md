# The outcome of a round (KOS-510)

What upstream's demo decides, to compare a round on this system with: two connected
rounds of pilot-a1 with synthetic inputs, 36/4 = 9 and 40/4 = 10, a refused client, an
authority that stops at K4 and is started again, five changed receipts and five broken
chains. [`round_outcome.py`](../../tools/conformance/round_outcome.py) writes and compares
these files, and says which fields are compared.

| File | FZKML/fzkml | What it is for |
|---|---|---|
| `pilot-a1-780e723.json` | `780e723eda17f0198998748f124d0825c4a1d0cd`, the pin of `fixtures/pilot-a1` | **The baseline** |
| `current-8eb7f1d.json` | `main` on 2026-12-24, `8eb7f1d` | Seeing what changed since. No baseline |

Both are **hosted** results, from Ubuntu on x86_64 with upstream's toolchain. No round has
run on this system yet: that needs KOS-507 to KOS-509. The inputs are synthetic, and one
operator ran every role.

The baseline came out the same in two runs with different keys. The other file is from one
run.

## What changed since the baseline

- **Equal:** every verdict and code, the order of events, the sums and models, who took
  part, and all else that is compared.
- **The digest of the consent policy,** which is part of a state. Upstream added version
  0.3.0 (`a654bfa`), and a state takes the newest. So **the digests of all states differ,
  for the same model.** A genesis state made here has to come from the revision it is
  compared with.
- **The publication** has fewer fields, under other names (version 2, DEC-9).

## Record one

```sh
cargo build --release --locked -p fzkml-run --features fault-injection
cargo build --release --locked -p fzkml-core --bin fzkml-verify
target/release/fzkml-run demo --out DIR --fault K4 --rounds 2
```

in a checkout of upstream, and then here:

```sh
tools/conformance/round_outcome.py record --demo DIR --bin CHECKOUT/target/release --out FILE
```
