# Machine-level acceptance

What CI checks today to show the runtime boots and runs with no Linux, macOS
or Windows underneath it, what kind of evidence each check is, and what still
needs a person or a physical machine.

## Three kinds of evidence, never mixed

| Tag | What it shows | Where it comes from | What it does not show |
|---|---|---|---|
| **host** | The build tools and checkers behave: unit tests, fixture generation, the freestanding and milestone checkers' own tests | `cargo test` on the runner, `tools/ci/test_*.py` | Anything about the kernel at run time |
| **emulator** | The image boots under the pinned QEMU, machine type and firmware (ADR 0005), and the guest printed what it printed | `os-kernel`, `os-qemu`, `image` jobs; evidence records of kind `emulator` | Behaviour on any physical machine |
| **physical** | A named board at a recorded firmware revision booted a named image | `evidence/lab/<machine>/r<revision>/` (the series) and `evidence/physical/<row>/` (the matrix records made from it) only, under the lab rules in [README.md](README.md) | Any other board or firmware revision |

A job summary and an evidence record name their tag. An emulator result is
never reported as hardware support (ADR 0005).

## What CI checks now

**Freestanding image (host check of the build output).** `os-build` runs
`tools/ci/freestanding.py` on the kernel (dev and release) and the UEFI
loader (dev and release) after cross-building them:

- kernel, an ELF for `x86_64-unknown-none`: ELF64, little-endian, x86-64,
  System V ABI byte (not GNU/Linux); not `ET_DYN`; no `PT_INTERP` or
  `PT_DYNAMIC`; no `.interp`, `.dynamic`, `.dynsym`, `.plt*`, `.got.plt`,
  `.gnu.*`, `.hash` or `.note.ABI-tag` section; no undefined symbol.
- UEFI loader, a PE32+: x86-64, subsystem EFI application, empty import and
  delay-import tables. It reaches firmware services only through the system
  table it is handed.
- The BIOS stages are flat binaries (`OUTPUT_FORMAT(binary)`): no headers, no
  symbols, no way to name an import. Their linker scripts assert their size.

The checker's tests build a host-style ELF in memory, and run the check on the
Python interpreter itself, and require both to fail.

**Same kernel on both paths (emulator).** One disk image carries one kernel
for both loaders (KOS-109). Each loader prints `kernel-sha256` of the kernel it
loaded; `os-qemu` requires the two to match, and `os-kernel` requires each to
equal the SHA-256 of the kernel it just built.

**Bounded boot with milestones (emulator).** Every QEMU run is bounded by the
harness timeout and runs with `-no-reboot`, so a triple fault ends QEMU instead
of restarting it; the harness records that as `error` and a timeout as
`timeout`. On top of that, `os-kernel` runs `tools/ci/milestones.py` on the
suite boot of each path. It requires, in order:

1. the firmware handoff (OVMF `BdsDxe: starting Boot…`; on SeaBIOS, our stage 2
   banner),
2. the loader banner, then the kernel digest (the built kernel),
3. `entering kernel`, the kernel banner, `cpu: nx on`, the frame allocator,
   the kernel's own page tables, the guarded stack, the interrupt controller,
4. `ktest: N passed, 0 failed`.

It fails on a missing or out-of-order milestone (a boot that stopped, hung
or timed out says where), on a firmware, loader or kernel banner printed more
than once (a reset loop or re-entry), and on any exception report, kernel
error or panic.

**In-guest invariants (emulator).** The suite itself checks, in the guest:
the memory map is sorted and reservations lie in it; a map and unmap round
trip returns its frame; no page is writable and executable and nothing is
executable outside kernel text; a guard-page write and stack overflow fault
as they should (separate boots, each must report the expected exception);
frame exhaustion and recovery, below-4 GiB frames, a bad free refused; the
serial interrupt arrives through the I/O APIC; the clock is calibrated and
monotonic; the timer rate is within 10 %. The heap allocator's invariants join
when KOS-207 lands.

## Native verifier vectors

The verifier is not yet ported (KOS-314, blockers in
[../porting/verifier-matrix.md](../porting/verifier-matrix.md)). When it is,
the split is: fixtures (envelopes, keys, epochs) are generated on the host and
committed with their digests (host evidence); the native verifier runs them
in the guest and prints one verdict per vector (emulator, then physical
evidence). The vector set must hold negative cases beside the pilot-a1
positives: wrong key, wrong epoch, a bad binding, a malformed and an
oversized envelope, each with its expected rejection code. Until then, no
claim is made about verification on this OS.

## Hardware lab plan

Physical runs follow the lab rules in [README.md](README.md). In addition:

- **Only trusted images.** A lab machine boots only images built by CI from a
  commit on `main`, identified by digest. No pull-request code, and no public
  runner, ever runs on a persistent lab machine or on the capture host.
- **Each record carries** the board's machine ID and firmware revision, the
  image digest, the full serial transcript and its digest, the operator and
  the procedure; the same milestone checker runs on the transcript.
- **Cold boot.** Power is cut and restored by the fixture before each run, so
  the result is from a cold start, not a warm reset.
- **Later, before any persistence or privacy claim:** isolated federated
  roles on separate boards, with message replay, node dropout and power loss
  mid-write exercised and recovered from. None of that is claimed now.

## What still needs a person or a machine

- The reference board measured and recorded (`reference-x86_64.md`), and an
  operator for the first physical record.
- Admins: make the summary check and the review gate required on `main`
  (see the CI notes in the pull request that added this page).
