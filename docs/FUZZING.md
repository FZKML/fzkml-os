# Fuzzing and the daily security run (KOS-710)

## What runs

| Workflow | When | What |
|---|---|---|
| `os-fuzz` | Pull requests and pushes: 120 s per parser. Weekly: 900 s | Every parser, from its committed seeds |
| `os-security` | Daily at 02:23 UTC, and by hand | Every parser for 900 s with the kept corpus; dependency checks against today's advisories; the week's changes to the unsafe inventory |
| `os-security`, job `seeded-bugs` | The same, and every pull request | One validation check is removed from each parser. The fuzzer must find the bug within 120 s, starting from valid inputs only |

GitHub runs schedules only from the default branch, and turns them off in a
public repository after 60 days without activity.

## Parsers

| Input | Target | State |
|---|---|---|
| BootInfo | `crates/fzkml-boot-info/fuzz`, `validate` | Fuzzed |
| ELF | `crates/fzkml-elf/fuzz`, `parse` | Fuzzed |
| ACPI tables | `crates/fzkml-acpi/fuzz`, `tables` | Fuzzed |
| System calls: the registers | `crates/fzkml-syscall/fuzz`, `dispatch` | Fuzzed |
| Initramfs | `crates/fzkml-cpio/fuzz`, `cpio` | Fuzzed |
| PCI configuration space | `crates/fzkml-pci/fuzz`, `config` | Fuzzed |
| VirtIO block device answers | `crates/fzkml-virtio/fuzz`, `block` | Fuzzed |
| VirtIO network device answers | `crates/fzkml-virtio/fuzz`, `net` | Fuzzed |
| IPC messages | — | Not fuzzed: fields at fixed places, and two counts the kernel holds to their limits (KOS-306) |
| Network framing | — | No parser yet (KOS-504, KOS-505) |
| Model format | — | No parser yet (KOS-603) |
| Package format | — | No parser yet (KOS-708) |

A pull request that adds a parser of untrusted input adds, in the same
change: its fuzz target, a line in `tools/ci/os-fuzz.sh`, a line in
`tools/ci/fuzz-corpus.sh`, a seeded bug in `tools/ci/fuzz-seeded.sh`, and its
row here. `tools/ci/test_fuzz_targets.py` fails if a target is missing from
any of these.

## The corpus

- **Seeds** are committed next to each parser (`tests/corpus`,
  `tests/vectors`) and reviewed like code.
- **The grown corpus** is kept as the artifact `untrusted-fuzz-corpus`, for
  90 days. Each daily run starts from the last one kept on `main` and drops
  the inputs that add no coverage. If every kept corpus has expired, fuzzing
  starts again from the seeds and the summary says so.
- A corpus is kept only after fuzzing and minimising both succeeded. A crash
  leaves the last good one in place; a failure in another job, such as a new
  advisory, does not stop it from growing.
- A corpus that exists but cannot be downloaded fails the run.

## When `seeded-bugs` fails

The bug was planted in a copy, so a failure here says nothing against a parser on
`main`. The summary and `results.json` in `untrusted-fuzz-seeded` give each target
one reason, with the exit status, the time, the tool versions and the run attempt.
`tools/ci/fuzz-seeded.sh` lists all reasons. What to do:

| Reason | Meaning | Do |
|---|---|---|
| `not-found` | The time was up | Look at the target: can it still reach the check? Do not raise the budget first |
| `found-elsewhere` | The planted bug set off another panic | Plant it so that only the fuzzer's own check can see it |
| `input-timeout`, `out-of-memory` | One input took too long or too much | Try the kept input on the real parser; if it does the same there, treat it as a crash |
| `seeds-failed`, `no-seeds` | The valid inputs fail with the bug in place, or are gone | Plant another bug, or restore the seeds |
| `build-failed`, `hung`, `other-stop`, `no-input-kept`, `no-result` | The run itself went wrong | Read `TARGET.log` |

A second attempt that passes does not explain the first one. This happened on
[#214](https://github.com/FZKML/fzkml-os/pull/214#issuecomment-8187012746): `config`
ended as `found-elsewhere` in [attempt 1](https://github.com/FZKML/fzkml-os/actions/runs/52529412201/attempts/1)
and passed in [attempt 2](https://github.com/FZKML/fzkml-os/actions/runs/52529412201/attempts/2).

## When a run finds a crash

1. **Decide whether it is a vulnerability.** If the input can reach a real
   machine and does more than get rejected, follow [SECURITY.md](../SECURITY.md)
   and open no public issue. The artifact is already visible to anyone who can
   read the workflow run, so do this first.
2. **Get the input.** Download `untrusted-os-security-fuzz` from the run (or
   `untrusted-os-fuzz`), and take the `crash-*`, `timeout-*`, `oom-*` or
   `leak-*` file. Treat it as data: never run it.
3. **Reproduce it,** from the crate's directory, with the nightly the
   dependency ledger pins:

   ```bash
   cargo +NIGHTLY fuzz run --fuzz-dir fuzz TARGET PATH/TO/crash-FILE
   ```

4. **Shrink it:**

   ```bash
   cargo +NIGHTLY fuzz tmin --fuzz-dir fuzz TARGET PATH/TO/crash-FILE
   ```

5. **Fix the parser, not the target.** Add the shrunk input to the committed
   seeds and a test that names the expected rejection. Both must fail before
   the fix.
6. **Never** raise a limit, skip an input or remove a property to get green.

`timeout-*` means one input took over 10 s, and `oom-*` that it used over
2 GiB. Both are bugs in a parser that promises bounded work.
