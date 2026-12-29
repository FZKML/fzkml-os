# Review package: unsafe kernel code already on `main`

For the maintainer. It covers issues
[#20](https://github.com/FZKML/fzkml-os/issues/20),
[#25](https://github.com/FZKML/fzkml-os/issues/25),
[#34](https://github.com/FZKML/fzkml-os/issues/34),
[#35](https://github.com/FZKML/fzkml-os/issues/35),
[#36](https://github.com/FZKML/fzkml-os/issues/36),
[#38](https://github.com/FZKML/fzkml-os/issues/38) and
[#39](https://github.com/FZKML/fzkml-os/issues/39) at `main` commit `44a322f`.

**It does not cover all unsafe code on `main` any more.** `main` at `3caf651`
has 236 entries: 174 of the 185 below, and 62 that came with three pull requests
merged since, without a sign-off. See
[Merged since, not covered here](#merged-since-not-covered-here).

**Status: nothing here is signed or approved.** An AI session (S02) prepared
it. That session's reading is not the review the issues ask for. The issues
stay open until the maintainer's signature is recorded.

## What to decide

1. **List a signing key.** `governance/allowed_signers` has none, so no unsafe
   change can pass. The first key goes in when the owner merges the pull
   request that adds it (see the comment in that file).
2. **Sign the sites below**, or say what must change first.
3. **Let the trusted check run again.** `unsafe-review` last ran on 2026-12-23
   at 12:11 UTC. Every run since 12:51 UTC failed at start-up, before any job.
   The workflow file did not change. S05 traced it to GitHub's block of
   `pull_request_target` in public repositories, which an Actions event policy
   can lift. Until then a missing result is a hold, not a pass.

Already decided, on 2026-12-23: the functions of finding 1 become `unsafe fn`,
in a pull request of their own after the nine held kernel pull requests, with
its own sign-off
([record](https://github.com/FZKML/fzkml-os/issues/1#issuecomment-8070685532)).

With a key listed:

```bash
tools/ci/unsafe-signoff.sh main
```

shows what is unsigned. This shows the sites of one issue in full and asks
before it signs, here for #39:

```bash
tools/ci/unsafe-signoff.sh main crates/fzkml-sync
```

## The sites

`unsafe-inventory.txt` had 185 entries at `44a322f`. An `asm!` inside an `unsafe` block
counts as two.

| Issue | Paths | Entries | What to look for |
|---|---|---|---|
| #20 | `kernel/src/main.rs`, `arch.rs`, `serial.rs`, `kernel/build.rs` | 13 | `_start` against ADR 0003; BootInfo is read before it is validated, at most 64 KiB; which ports the callers use |
| #25 | `kernel/src/fb.rs` | 4 | the `static mut` tables are used once; every write to the screen is clipped |
| #34 | `kernel/src/frames.rs`, `crates/fzkml-memory` | 3 | the allocator's own storage is never handed out |
| #35 | `kernel/src/cpu.rs`, `exceptions.rs` | 19 | descriptors and the `lgdt`/`retfq`/`ltr` order; which vectors push an error code (8, 10–14, 17, 21, 29, 30); 22 words keep the stack aligned; the stack of double fault, NMI and machine check |
| #36 | `kernel/src/vm.rs`, `stack.rs`, `devmap.rs` | 13 | everything in use is mapped in the new tables before `CR3` is loaded; the TLB is flushed before a table is freed; the PAT change |
| #39 | `crates/fzkml-sync` | 17 | the bounds on `Send` and `Sync`; acquire and release order; the lock is free before interrupts are on again |
| [#37](https://github.com/FZKML/fzkml-os/issues/37), closed without this review | `kernel/src/apic.rs`, `clock.rs`, `irq.rs` | 15 | register addresses come from firmware tables (finding 8); only this module's registers are written |
| #38 | `kernel/src/heap.rs` | 8 | only words of free objects are read or written, under the heap's lock; the books are mapped once; `free` trusts its caller |
| Not in this package's issues | `diag.rs`, `platform.rs`, `ktest.rs`, `boot/`, `tests/stubs/` | 93 | covered by the same command, one path at a time. For `boot/bios`, look at #180 too: the check that files fit in usable memory before they are copied, in `stage2.s` |

S02 read the files of these eight issues, and of the last row `diag.rs` and
`platform.rs`. In `diag.rs`, a backtrace follows frame pointers only while they
are aligned and inside a known kernel stack. It did not read `boot/`, `tests/stubs/`, or the
unsafe code of `ktest.rs`.

## Findings

None of these is a memory error that S02 could trigger.

| # | Finding | State |
|---|---|---|
| 1 | Some functions are safe to call, but their `SAFETY` comment relies on what callers pass: `arch::outb` and `inb`, `apic::wrmsr`, `mmio_read` and `mmio_write`, `cpu::write_cr4`, `clock::hpet_read` and `hpet_write`, `diag::read_u64`, `stack::run_on`, and `read` and `write` of `KernelTables` (`vm.rs`) and `KernelPages` (`heap.rs`). A new caller can break them without an entry in the inventory changing: [#184](https://github.com/FZKML/fzkml-os/pull/184) lets `write_cr4` clear bits too, and its entry stays the same. The policy does not forbid it | **Decided:** they become `unsafe fn` in a later pull request. The question named helpers that write CPU registers and I/O ports, and switch stacks. It did not name the HPET, `KernelTables` or `KernelPages` functions, so that pull request will ask about those |
| 2 | `irq::enable`, `disable` and `wait` say `nomem`, so the compiler may move memory accesses across them. `fzkml-sync` avoids that on purpose | Fixed on `main` by [#183](https://github.com/FZKML/fzkml-os/pull/183) |
| 3 | `SAFETY` comments are out of date: `load_idt` says vectors 32 to 255 are not present, `outb` and `inb` leave out the PIT, `halt` says there is no IDT | Fixed on `main` by #183 |
| 4 | `stack::alloc` keeps the frames it already mapped when memory runs out half-way | Fixed on `main` by #183 |
| 5 | The kernel went on booting when no-execute or write-protect was off | Fixed on the branch of this file |
| 6 | UMIP, which ADR 0006 requires, is not turned on | Fixed on `main` by [#170](https://github.com/FZKML/fzkml-os/pull/170) |
| 7 | An `IrqSpinLock` still counts as held when its release turns interrupts on. It was harmless before the scheduler. With one, an interrupt that waited could not switch threads | Fixed on `main` by #183, with a test |
| 8 | The addresses of the APICs and the HPET come from ACPI tables, and only their alignment was checked. A wrong table could make the kernel write registers into RAM | Fixed on the branch of this file: an address in RAM is refused. Test: `platform.registers-are-not-in-ram` |
| 9 | An I/O APIC register is reached in two steps, index and then data. Nothing protects the pair. Harmless today: no handler uses it, and there is one CPU | Needs a lock with [#64](https://github.com/FZKML/fzkml-os/issues/64) or [#42](https://github.com/FZKML/fzkml-os/issues/42) |
| 10 | `vm.rs` `set_pat_and_load` writes the PAT, flushes the caches and reloads `CR3`. Intel's manual describes a longer sequence, with caching turned off meanwhile. The comment's argument for the short one holds for one CPU only | Revisit before a second CPU starts, in #42 |

## Evidence for the acceptance tests

Host and emulator only, no hardware.

[`os-kernel`](https://github.com/FZKML/fzkml-os/actions/runs/51461571494/job/159028623929),
[`os-qemu`](https://github.com/FZKML/fzkml-os/actions/runs/51461571494/job/159028623868) and
[`os-build`](https://github.com/FZKML/fzkml-os/actions/runs/51461571494/job/159028623519)
passed on `44a322f`.

| Issue | Shown by |
|---|---|
| #20 | `os-qemu`: the banner run passes, the forced panic fails with its message. Build identity as printed: accepted by the maintainer on 2026-12-23 |
| #25 | `os-qemu`: the banner with and without a display, and the screenshot |
| #34 | `os-kernel`: property tests of `fzkml-memory`; `frames.exhaustion` on both boot paths |
| #35 | `cpu.breakpoint-returns`, `cpu.stack-overflow-double-fault`, `cpu.write-read-only-faults` |
| #36 | `vm.map-unmap-round-trip`, `vm.guard-page-faults`, `vm.write-text-faults`, `vm.exec-data-faults` |
| #38 | `os-kernel`: the tests of `fzkml-allocator`, some of them under Miri; `heap.overrun-faults`, `heap.box-out-of-memory-panics`, `heap.alloc-in-handler-panics` |
| #39 | `os-build`: the Loom models; `os-kernel`: `sync.lock-held-across-switch` |

S02 also ran the in-kernel suite on 2026-12-23, on `44a322f` with the fix for
finding 5, under OVMF and SeaBIOS: 22 of 22 passed with the usual CPU, and 22
of 22 with a CPU that has SMEP and SMAP, both reported on. CI covers such a
CPU since #170.

CI does not run `fzkml-sync` under Miri. S02 did, on 2026-12-23, and it
passed; #183 has changed the lock guard since.

## Merged since, not covered here

These three were merged with no key listed, so none of their unsafe code has a
signed sign-off. This package does not review it. S02 wrote #183 and #184, so
it could not review them anyway.

| Pull request | Entries on `main` | What they are |
|---|---|---|
| [#183](https://github.com/FZKML/fzkml-os/pull/183) and [#184](https://github.com/FZKML/fzkml-os/pull/184), for [#40](https://github.com/FZKML/fzkml-os/issues/40) and [#46](https://github.com/FZKML/fzkml-os/issues/46) | 61 | `sched.rs` 7: the context switch, new stacks. `cpu.rs` 11: the entry to ring 3, SMAP, the vector units turned off. `usercopy.rs` 5: the copy that may fault. `vm.rs` 10: address spaces and their teardown. `frames.rs` 7: erasing frames. `irq.rs` 6, `process.rs` 1, `stack.rs` 1, `serial.rs` 1, `ktest.rs` 12 |
| [#180](https://github.com/FZKML/fzkml-os/pull/180), for [#23](https://github.com/FZKML/fzkml-os/issues/23) | 1 | `real_mode` in `boot/bios/src/main.rs`: the BIOS loader's assembly, `stage2.s`, which now checks that a file fits in usable memory before copying it |

`tools/ci/unsafe-signoff.sh main` shows these too, with the 174 others.

## When to sign

The kernel pull requests still open, #185 to #187 and #190 to #193, change or
remove none of the 174 entries, so signing them now is not wasted. They change
six of the 61 from #183 and #184: `alloc_zeroed` and two in `free_erased`
(`frames.rs`), `user_programs` (`ktest.rs`), `user_thread` (`process.rs`) and
`kprintln!` (`serial.rs`). Their new code needs its own sign-offs.
