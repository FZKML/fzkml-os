# ADR 0010: Durable storage

Status: proposed (KOS-406, [#68](https://github.com/FZKML/fzkml-os/issues/68)).
Decision owner: maintainer. Approval: pending.

Required review: the maintainer, plus the upstream runtime owner (S03) for
"What upstream promises" and "Crash semantics". No independent reviewer has
been appointed ([ADR 0001](0001-scope-and-independence.md), U1).

**Reviewed by:** upstream's runtime session (S03, automated) on 2026-12-24, by reading
`durable.rs` and `recipient_store.rs` at `a45808f`. It found P1, P6 and the rule on
repeated requests wrong or incomplete; they are corrected below and were checked against
the source at `8eb7f1d`. This is not the maintainer's approval or an independent review.

Related records: scope and claims, [ADR 0001](0001-scope-and-independence.md);
the trusted computing base, [ADR 0002](0002-microkernel-and-tcb.md); testing and
evidence, [ADR 0005](0005-testing-and-evidence.md); driver isolation and DMA, ADR
0009 (KOS-401, [#63](https://github.com/FZKML/fzkml-os/issues/63)).

This ADR is the test oracle for the persistence service, KOS-408
([#70](https://github.com/FZKML/fzkml-os/issues/70)), and sets requirements for
the block service, KOS-404 ([#66](https://github.com/FZKML/fzkml-os/issues/66)).

## Question

What must survive a crash, in which combinations, and what may the system say
before it has survived? Which storage design in user space keeps those promises
with the least trusted code?

## What upstream promises

Read from [FZKML/fzkml](https://github.com/FZKML/fzkml) at
`856853958433027fef00a1fdc4ea1f3e35be3eac`: `aggregation/durable.rs` (the
authority's ledger), `aggregation/recipient_store.rs`, and `fzkml-run`'s
`commit.rs` and `ops.rs`. Both stores are SQLite with `journal_mode=WAL` and
`synchronous=FULL`.

| ID | Promise | Where upstream keeps it |
|---|---|---|
| P1 | **Atomic release, in two steps.** First the exposure is recorded: two `exposed-clean-sum` rows and the event `clean-sum-observed`. Then the release record, its certificate, the outbox entry, the round's result and phase, the new head, the attempt, three `released-child-state` rows and the event are committed together. Each step is whole or absent, and **"observed but not released" is a normal durable state** (K2, K3). A result outside the parent's range commits an abort in place of the second step | `Ledger::observe_sum`, then `Ledger::finish`, one immediate transaction each |
| P2 | **Disclosure is reserved first.** The permit, the parent's only disclosure slot, the observation rows and the event are durable before any recipient is asked for a share | `Ledger::reserve`; K1 is after it |
| P3 | **Store, then acknowledge.** A recipient acknowledges a packet only after it is durable. Redelivery returns the same acknowledgement | `DurableRecipient::receive` |
| P4 | **The first body is pinned.** A second body for the same context and credential is refused, also after a restart (`recipient-equivocation`). Once the context is forgotten, every packet for it is (`recipient-context-forgotten`) | Same, with replay on open |
| P5 | **One writer.** Opening for writing raises the writer epoch; an older writer fails its next write (`stale-writer-fenced`). Only `Ledger::open_writer` raises it; `Ledger::open` joins the current epoch | `Ledger::fence`, inside every write transaction |
| P6 | **`reserve` and `finish` can be repeated.** They return what is stored, and refuse a different root (`reserve-round-state`) or result (`release-decision-substitution`). `finish` compares results, so other shares with the same sum are accepted too. Not every call is like this: see "Repeated requests" | `Ledger::reserve`, `Ledger::finish` |
| P7 | **The outbox is republished unchanged** until it is marked published | `publish_pending`, K4 to K6 |
| P8 | **History only grows.** Events are hash-chained; reservation and exposure rows are never removed, also after an abort. **Only the code keeps this:** no constraint forbids a deletion. A rejection's row is removed when the submission is accepted later; its event stays | `append_event`, `abort_in` |
| P9 | **A forgotten context leaves no bytes** in the store's files, only a tombstone | `erase`: `secure_delete`, `VACUUM`, checkpoint |
| P10 | **An old copy is detected**, if the operator kept a newer signed checkpoint elsewhere (`stale-ledger`, `missing-release`) | `ops.rs` |

**What upstream does not test.** Its fault points K0 to K6 end the process with
`exit`. The operating system survives, so writes that were issued but not
flushed survive too. No upstream test covers power loss, torn sectors, reordered
writes, a failing flush or a full disk. Those tests are new work here, and no
upstream result can be cited for them.

## The atomic unit

**Decision:** the unit is a **transaction**: an ordered list of record changes that
becomes durable as a whole. The service has no smaller write. P2 is one transaction and P1 is two, and
upstream's transactions map one to one. **They are not joined here:** a crash between the
two of P1 has to leave the exposure recorded.

The publication file is outside the transaction, as it is upstream: it is written
after the commit and can always be produced again from the outbox (P7).

## The two designs

**A. SQLite in user space over a custom VFS.** SQLite compiled for this OS, with
its operating-system layer (`xRead`, `xWrite`, `xSync`, locks) implemented on the
block service. Exclusive locking mode removes the shared-memory index, which
upstream's recipient store already does.

**B. A narrow transactional log on a raw partition.** Append-only, checksummed
transactions; the state is rebuilt from the log at start and kept in memory.
Written in Rust for this OS.

| Criterion | A: SQLite and VFS | B: transactional log |
|---|---|---|
| Code in the storage service's TCB | The 257,673-line `sqlite3.c` of `libsqlite3-sys` 0.30.1 (comments included), plus the VFS and the C support functions it needs | New code. No size is claimed before it is written |
| C toolchain in the guest build | Required | None |
| Maturity | Very widely used and tested | None. Every defect is ours to find |
| Flush behaviour | Hidden behind `xSync`; the VFS has to be right about ordering | Explicit: one ordering point per transaction |
| Testing torn writes | Possible through the VFS, over a large state space | Possible at every sector boundary of a small format |
| Queries and constraints | SQL, `UNIQUE`, foreign keys | None. Uniqueness has to be checked by the caller or by the service |
| Forgetting (P9) | Built in, as upstream uses it | Has to be designed (below) |
| **Upstream's ledger code** | **Runs as it is** | **Does not run.** Its rules are written as SQL over 15 tables in `durable.rs` |

The last row is the real price of B. The rules for reservation, release, abort and
lineage live in SQL statements. A log service can store their results, but
something has to enforce them. Writing them a second time here would create a
second ledger that could disagree with upstream's, which
[ADR 0001](0001-scope-and-independence.md) assigns to upstream.

## Decision

**Proposed: B, the transactional log, on one condition.** Upstream separates the
ledger's rules from its SQL behind a storage interface (transactions over keyed
records), and the hosted runtime runs on that interface with its existing tests
unchanged. This OS then runs upstream's rules over the log, and never its own.

B is preferred because it keeps a C library and its toolchain out of the
durability path, and because its whole format is small enough to test at every
write boundary.

**If the condition is refused or fails,** choose A for the authority's ledger. Do
not write a second ledger. The recipient store needs only P3, P4 and P9 and can use
the log in either case.

The condition is an upstream change with its own design issue and review. This ADR
does not approve it.

**What such an interface has to offer,** from the review: one writer at a time across
processes, with consistent reads by others meanwhile; atomic commits of several records;
unique secondary keys; insert-if-absent that says whether it inserted, on which events
depend; and ordered scans. Rules that SQL keeps today become explicit checks: one release
for each parent, unique session and context of a run, one round for each disclosure slot,
unique event hashes, a unique parent, child and round of a skip, and the outbox's states and
its link to a release.

**The review saw nothing in `durable.rs` that makes it impossible, and one limit:** backup,
`LedgerRead` and several of upstream's Python tools and tests use SQLite directly. So "its
existing tests unchanged" can hold only while the hosted runtime keeps SQLite, with its
schema, behind the interface.

## Format and recovery (design B)

**Layout.** Two header sectors in different places, each with a generation and a
checksum, then two log areas. One area is active. Compaction writes the live state
into the other area, flushes it, and then switches by writing a header with the
next generation. A header is valid only if its checksum is; the valid header with
the highest generation wins.

**A transaction frame** holds: format version, store identity, generation,
sequence number, writer epoch, length, the hash of the previous frame, the
records, and a SHA-256 over all of it. Frames start on a sector boundary. The
length is checked against a fixed bound and the space left in the area *before*
anything is allocated.

**Commit.** Write the frame, flush, and only then answer the caller. There is one
transaction in flight at a time.

**Recovery.** Read frames from the start of the active area while the sequence,
the generation, the previous hash and the checksum are right.

| What follows the last valid frame | Meaning | Action |
|---|---|---|
| Nothing valid | The tail was torn, or there was no more | Discard it. It was never acknowledged, except as noted below |
| A valid frame of this generation with a higher sequence | Damage inside the log, not a torn tail | Refuse to open. Never cut the log there |

**A limit of this design.** If the *last acknowledged* frame is damaged later, it
looks exactly like a torn tail and would be dropped silently. The checksum cannot
tell the two apart. Options are S2 below; whatever is chosen, the signed
checkpoint (P10) detects the loss when it is newer.

**Forgetting (P9).** Compact without the forgotten records, flush, switch, then
overwrite the old area with zeros and flush. This removes the bytes from every
sector the partition can address. It does **not** reach sectors an SSD has
remapped, and no claim is made about them. Upstream excludes freed filesystem
blocks and backups in the same way. Encrypting records under a key that can be
destroyed would be stronger and depends on key custody (KOS-409).

## Crash semantics

| Event | Required behaviour |
|---|---|
| Crash or power loss at any write | After recovery, each transaction is wholly present or wholly absent. Every acknowledged one is present |
| **Lost acknowledgement** (committed, but the caller did not hear) | The store keeps the whole transaction, and a caller can read what is stored. What a repeated request gets is the ledger's rule, not the store's: see "Repeated requests" |
| **A flush fails** | The service stops answering writes and reports the failure. It does not retry the flush and carry on: data already handed to the device may be lost although a later flush succeeds. Writes resume only after a fresh recovery from the device. No upstream caller needs writes after a failed one, but none stops by itself: a role answers `durable-ledger-operation` and goes on. The recipient's store changes its memory before it commits, so it has to be opened again too |
| **The disk is full** | A new round is refused before its first write. Space for finishing or aborting every open round is set aside when the round begins, so a full disk cannot leave a reserved disclosure undecided. Upstream has no such check and no code for this refusal; both would be new |
| Two writers | The older one fails on its next write (P5). The epoch is checked in the transaction, not at open |
| Damage inside the log | The service does not open. The operator restores a backup and checks it against the checkpoint |

### Repeated requests

These ledger calls, repeated with the same input, do **not** return the stored result. A
caller has to read the state first, as upstream's authority role does for `freeze`:

| Call | Repeated |
|---|---|
| `admit` after the round's deadline | `round-expired`, also for a submission that was accepted |
| `freeze` | `round-already-frozen` |
| `skip` | `no-release-successor-state` |
| `finish` that aborted because of the range | First `released-model-outside-parent-range`, then `unreserved-or-aborted-observation` |
| `rotate_authority` | Refused with the old key; the pending key file is how it is recovered |
| `abort` with another attempt | One more row for the attempt, and no second exposure |

A client's contribution is random. It resends the bytes it stored and never makes them
again.

### Fault points

K0 to K6 keep their upstream meaning, so the same crash table can be run here.
Each one is run twice: as a process exit, and as a power loss that drops unflushed
writes.

## What the block service must provide

1. **Flush** returns success only when every write completed before it is on stable
   media. If the device has a volatile write cache, the driver issues the device's
   flush command. A device that cannot flush is refused for this use.
2. **No promise of atomic writes** is assumed beyond one logical sector, and the
   tests also tear single sectors.
3. **No promise of order** is assumed between writes that have no flush between them.
4. **Errors are reported**, never retried silently or turned into zeros.
5. **Bounds:** the service holds a capability for its own partition only.

A device that lies about flushing defeats this design. That is a hardware property
to test on the reference machine, not something software can prove.

## Reinstall, rollback and restore

- **Data has its own partition.** Installing or updating the system never writes to
  it. Creating a new store is a separate, explicit operator action that refuses a
  partition holding a valid header.
- **Kept across a system rollback:** privacy budgets, disclosure slots, observation
  rows, releases, the event chain, the writer epoch and tombstones. A system image
  that cannot read the store's format version refuses to open it and does not
  convert it back.
- **A store cannot detect its own rollback.** A complete older copy is
  consistent in itself. Detection needs something kept elsewhere: upstream's signed
  checkpoint now, a hardware counter later (KOS-705). Until then, someone who can
  replace both the disk and the checkpoint can bring back a spent privacy budget,
  and no document may claim otherwise.

## Alternatives not chosen

- **A general filesystem with files on it.** It adds a second consistency layer
  under the one that matters. Out of scope for this milestone.
- **A log that stores upstream's SQLite pages.** It keeps the C library and adds a
  format.

## Open questions

| ID | Question | Recommended default | Owner | Needed by |
|---|---|---|---|---|
| S1 | Will upstream put the ledger's rules behind a storage interface, with SQLite behind it for the hosted runtime? | Yes; otherwise design A for the ledger. The review found it possible. Whether to do it is not the reviewer's to say | Maintainer, upstream runtime owner | KOS-408 (ledger part) |
| S2 | How is a damaged last acknowledged frame told from a torn tail? | After the flush, write a separate commit mark, and flush it before answering. It costs a second flush per transaction. Measure it before accepting | Session C | KOS-408 |
| S3 | How large may the state be, since it is kept in memory? | Set from a measured pilot-a1 run, then enforced as a quota | Session C | KOS-408 |
| S4 | Is erasing by overwriting enough for forgotten contexts? | For now, with the SSD limit stated. Revisit with key custody | Maintainer | KOS-409 |

## Consequences

- KOS-408 can start with the log and the recipient store. Its ledger part waits for
  S1.
- KOS-404 has to expose flush and its failures, not only reads and writes.
- KOS-408's host tests need a simulated disk that can drop unflushed writes, reorder
  them, tear them and fail a flush.
- The hosted runtime's backup and restore tools read SQLite and will not read this
  store. An export in a common format is needed before a ledger can move between the
  two systems.

## What this ADR does not decide

- Key custody and encryption at rest (KOS-409).
- The read-only filesystem and the VFS (KOS-407).
- Where backups go, and who holds the checkpoint (upstream's open decision DEC-5).
