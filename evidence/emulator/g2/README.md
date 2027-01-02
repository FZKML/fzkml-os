# Gate G2: isolation demonstration (KOS-312)

**Status: emulator evidence prepared, gate not signed.** It still needs a
second person's reproduction, a named independent reviewer who has reviewed,
and the maintainer's signature, all on
[#55](https://github.com/FZKML/fzkml-os/issues/55).

An assistant recorded this on 2026-12-29, in a container, from a clean clone
of `main`.

## Limits

- **Emulator only:** QEMU 8.2.2, machine `q35`, one CPU, no hardware
  acceleration, with the OVMF and SeaBIOS builds pinned in
  `tools/qemu/pins.json`. It shows nothing about physical hardware (ADR 0005).
- **No single run shows every claim.** The access checks are tests inside the
  kernel image, with programs in ring 3. The restart scenario is a separate
  boot with the real `init`.
- **Unsafe code is unsigned.** The kernel code this rests on was merged before
  the maintainer had a signing key listed, so none of it has a signed review.
- **Known defect in the recorded code:** in `fzkml-runtime`, code without
  `unsafe` can unmap memory it still refers to, and the process then ends with
  a page fault. S02 found and reproduced it. It harms only that process, so it
  does not touch the isolation claims. The fix is in
  [#203](https://github.com/FZKML/fzkml-os/pull/203), not merged.
- **SMEP, SMAP and UMIP are off,** because QEMU's default CPU model has none
  of them. `tools/ci/os-kernel.sh` also runs the suite with them on.
- **Latency** compares builds with one another and says nothing about a real
  machine. Drivers that can use DMA are not part of the claim (ADR 0002).

## What was recorded

Commit `cf529ba4f9c3a0a245903584c3d9241c66344af0`. One disk image per
scenario, each booted under OVMF and SeaBIOS. All digests are in
[`digests.txt`](digests.txt).

| Claim | Where it shows, on both boot paths |
|---|---|
| Two user processes run isolated | [`clauses.txt`](clauses.txt): `user.isolated-and-preempted`, `user.wx-walk` |
| Reading a kernel page fails | `user.faults-are-reported`, and in [`measurements.txt`](measurements.txt) the report: page fault 14, error 5 |
| IPC without a capability, or without the right, fails | `ipc.calls-from-ring3` |
| A revoked capability or region stops working | `caps.revoked-while-in-use`, `shm.shared-and-revoked` |
| One process faults and is restarted while its peer keeps serving | [`lifecycle.txt`](lifecycle.txt): `crash` faults in all three runs and is given up; `witness` ends with status 0, which it does only if `echo` answered throughout |

`g2-*-restart` has the outcome `fail`, as expected: when `init` ends, the
machine has nothing left to do, and the harness calls that a failure. The
verdict is the line `INIT-EXIT exit 0 0x0`.

| Measured | UEFI | BIOS |
|---|---|---|
| In-kernel tests | 66 passed, 0 failed | 66 passed, 0 failed |
| Frames handed out until none were left | 49,261 | 61,367 |
| Heap limit | 16 MiB, then an error, then recovery | the same |
| Four equal threads, 100 ms each: count, lowest to highest | 851,736 to 871,816 | 790,886 to 821,009 |
| IPC round trips, optimised kernel | 1,000,000 of 1,000,000 answered | 1,000,000 of 1,000,000 answered |
| Latency p50 / p99 / p99.9, below | 63 / 177 / 252 µs | 63 / 177 / 252 µs |
| Longest round trip, below | 2.1 ms | 4.1 ms |

## Which commits it covers

The evidence is for `cf529ba`. Up to `ae4fc89` (#195, #196 and #199), `main`
changed only under `docs/`. An assistant ran `tools/ci/g2.sh` from a clean
clone of each on 2027-01-02:

- `cf529ba`: passed; `digests.txt`, `clauses.txt` and `lifecycle.txt` equal the
  files here.
- `ae4fc89`: passed, with another kernel digest (`f2e8a9ec…`), because the
  build writes the commit ID into the kernel. In the part of each kernel that
  is loaded, test and optimised, only that ID and the 20-byte build ID differ
  from the recorded one. Loaders and services have the recorded digests.

This is again not the second person's reproduction. A later commit that changes
code is not covered.

## Checks on the evidence itself

- **Built twice:** a second clean clone at another path, with another cargo
  home, gave the same `digests.txt` and also passed. Same machine and same
  operator, so it is not the second person's reproduction.
- **It can fail.** Each fault below was put into this commit alone, and
  `tools/ci/g2.sh` ended with exit code 1:

| Fault | What turned red, on both paths |
|---|---|
| `crash` gets a restart budget of 1 in place of 2 | the restart scenario |
| The test `user.wx-walk` is renamed | its clause, by name |
| No check of the right to copy a capability | `caps.calls-from-ring3` |
| No check of the right when a capability is used | `caps.calls-from-ring3`, `caps.threads-from-ring3`, `ipc.calls-from-ring3` |

## Reproduce it

You need Ubuntu 24.04 (x86-64) with `git`, a C compiler, `python3` and
`rustup`, on a machine of your own. Use a fresh clone. Its path does not
matter, nor does where cargo and rustup are installed.

```bash
git clone https://github.com/FZKML/fzkml-os
```

```bash
cd fzkml-os && git checkout --detach cf529ba4f9c3a0a245903584c3d9241c66344af0
```

```bash
rustup toolchain install && tools/ci/install-qemu.sh
```

```bash
tools/ci/g2.sh --expect-kernel b26d26d193339160077c54f22b3b8595f0a80409b3720820789b08553bcd3ef9
```

`install-qemu.sh` uses `sudo apt-get`. If Ubuntu has withdrawn a pinned
package version, it fails; do not work around that with `--allow-unpinned`,
because the pin has to be updated first (ADR 0005).

**Expected result:** exit code 0, and these lines:

```text
ok: the kernel has the expected digest b26d26d193339160077c54f22b3b8595f0a80409b3720820789b08553bcd3ef9
ok: both runs booted one disk image (664c365842f6ffcbb493d496e564195a17f3eca069ffecb7153b53fa27d212b9)
G2 emulator runs: ok, kernel b26d26d193339160077c54f22b3b8595f0a80409b3720820789b08553bcd3ef9
```

`target/g2/digests.txt` and `target/g2/clauses.txt` must equal the files here.
`lifecycle.txt` may differ in the values of `rip` and `address`. Memory
totals, counts, durations and latencies vary from run to run, so
`measurements.txt` and the serial logs are not expected to match.

If anything fails, keep the output and report it on
[#55](https://github.com/FZKML/fzkml-os/issues/55). The gate then stays open.

## Sign-off

To be filled in by people, not by an assistant.

| Role | Name | Date | Kernel digest obtained | Result |
|---|---|---|---|---|
| Second person, reproduction | | | | |
| Independent reviewer | | | | |
| Maintainer, gate signature | | | | |
