# fzkml-boot-info

BootInfo v1 ([ADR 0003](../../docs/adr/0003-boot-protocol.md)): the layout
types, the validator the kernel runs, and the encoder the loaders use.
KOS-101 ([#18](https://github.com/FZKML/fzkml-os/issues/18)).

- `no_std`, no `alloc`, and no `unsafe` code: the workspace's
  `unsafe_code = "forbid"` applies. Byte-level access goes through
  `zerocopy` 0.8.66, the first crate in the dependency ledger's `guest`
  class.
- Builds for the host and for `x86_64-unknown-none`. `tools/ci/os-build.sh`
  lints and builds it for both.

```rust
let info = fzkml_boot_info::parse(bytes)?;      // or validate() for the header only
for entry in info.memory_map() { /* ... */ }

let len = parts.encode(&mut buffer)?;           // loaders: lay out, then validate
```

`BootInfoError` has the ADR's 25 codes; its `Display` is the kernel's serial
report, `BOOTINFO-REJECT <code> <name>`. ADR 0003 records where three layout
rules that its table does not name sit in the order.

`dump()` writes a BootInfo as text, one field or map entry per line. The
kernel test `boot-info.dump` prints it on both boot paths and
`tools/ci/bootinfo_diff.py` compares them (KOS-110). It leaves out the bytes of
the entropy seed.

## Tests

| Test | What it shows |
|---|---|
| `tests/vectors.rs` | The 27 golden fixtures in `tests/vectors/`, which a script writes without this crate, give their MANIFEST results; the encoder reproduces the valid ones byte for byte; parse and re-encode round-trips; encoder errors |
| `tests/properties.rs` | Over seeded random valid BootInfos: they validate and round-trip; swapping entries, growing one into the next, touching equal kinds, unaligned or empty ranges, unknown kinds, misplaced ranges, truncation and stray bytes each give their code |
| `tests/dump.rs` | The text form of the two valid fixtures matches `tests/dumps/` line for line, and never holds the entropy seed |
| `tests/fuzz_smoke.rs` | The fuzz target's body over seeded mutations of every fixture and of 64 random BootInfos, plus random bytes |

`FZKML_PROPTEST_CASES=N` sets the number of cases for the randomised tests.

## Fuzzing

`fuzz/` is a `cargo-fuzz` target in its own workspace (nightly; see the
exceptions in docs/DEPENDENCY-POLICY.md). It checks the same properties as
`tests/fuzz_smoke.rs`, from `src/fuzz.rs`. The `os-fuzz` workflow
(`tools/ci/os-fuzz.sh`, KOS-102) runs it for a fixed budget on every PR.

```bash
cd crates/fzkml-boot-info
cargo +nightly fuzz run validate fuzz/corpus/validate tests/vectors -- -max_total_time=120 -max_len=8192
```

When the KOS-101 PR was opened, that ran 11,731,537 inputs in 121 seconds
(cargo-fuzz 0.13.2, nightly, `x86_64-unknown-linux-gnu`) with no failure.
That is a smoke test, not evidence that the validator is free of bugs.
