# Observability, limits and key rotation: specification

For KOS-706 ([#102](https://github.com/FZKML/fzkml-os/issues/102)). **A proposal:**
nothing here is implemented beyond what "Today" says, and no soak test has run. It
needs gate G5 (KOS-512) first, and the maintainer's agreement to L1 to L4.

## Today

- The kernel's log: 64 KiB of text lines, copied to the serial port. Any service with
  the `log write` grant can write any text there, so a line is not evidence of who
  wrote it.
- `init` writes a line for each start, end, fault and restart (`FZKML-INIT`).
- Memory quotas and restart budgets are enforced. CPU time and the rate of calls are not.

## Records

A service gets the grant `16 diag send` instead of `log write`. `diag` is an endpoint of
the diagnostics service, and **the badge says who is calling**: the manifest sets it, so
no service can write a record in another's name.

A record is a kind (32 bits, from one registry in the repository) and at most 12 values of
64 bits. There is no text in it. The registry gives each kind its name, its fields, and for
each field whether it is **public or private** (ADR 0014, "Diagnostics").

- A field without a label does not compile.
- An export has the public fields only. In place of a private one it says `private`, so a
  reader sees that something was left out.
- What a caller sent to a service is never a value of a record, not even shortened. A
  rejection has upstream's code and the caller's badge.

**Losing records is allowed, not noticing is not.** A send that would block is given up,
and the service counts it. Each record has the service's own number, so gaps show.

Upstream's roles log JSON lines with an allow-list of fields (runbook, section 10).
Those fields are the public ones of the records here: `role` is the badge, `ts` is the
time since boot, and `pid` is the run.

## Counters

| Counter | Of | Kind |
|---|---|---|
| Requests, by outcome (`ok`, or a rejection code) | Each service with an endpoint | Since the service started |
| Records given up | Each service | Since the service started |
| Bytes of quota in use, and the most so far | Each process | From the kernel (L1) |
| CPU time | Each process | From the kernel (L2) |
| Restarts, and how many are left | Each service | From `init` |
| Transactions, flushes, failed flushes, bytes left | The persistence service | Since the service started |

A counter restarts at 0 with its service, so each reading has the run number `init`
gave it. Nobody adds up counters across runs without saying so.

## Export

`diag` answers one question: everything after a cursor, as lines of text, with the
public fields only. The shell prints them; the network service can send them. A line
that leaves the machine names the image's digest and the boot's number once at its head,
because a count without the build that produced it is not evidence (ADR 0005).

Time is the monotonic clock since boot. There is no wall clock in it: the machine has none
that it could vouch for.

## Limits

| Resource | Limit | What happens at the limit |
|---|---|---|
| Memory | Quota in `etc/services` | `QuotaExceeded`; the service answers `busy` and goes on |
| Capability slots | `slots` | The same |
| Restarts | `restart on-failure N` | `gave-up`, and the service stays down |
| CPU time | A budget for each period (L2) | The thread waits for the next period. It is counted, and nothing is ended |
| Calls waiting | One for each thread that calls | A thread waits; a client cannot queue more than it has threads |
| A single request | The step limit of the service (`model-runtime`: ADR 0013) | Refused before it starts |

The test for each: a service that takes all it can get, next to one with a deadline.
The second must keep it, and the counters must say which one hit its limit.

## Key rotation, end to end

The rules are upstream's: `rotate-authority` and `revoke`, with their codes
(`docs/RUNBOOK-PILOT-A1.md`, section 9). This system adds where the keys are:

1. The identity service makes the new key. It never leaves the service.
2. The ledger commits the hand-over, signed by both keys, as one transaction.
3. Only then does the identity service start to use the new key, and keep the old one's
   public half.
4. A cut between 2 and 3 is found at start: the ledger names a key that the identity
   service has marked as pending, and it finishes step 3. A pending key the ledger does
   not name is retired, never used.

Tests: a cut at each step; a message under the old key after step 2 gets upstream's
code and not a new one; a rotation during an open round is refused with
`rotation-with-active-round`.

## The soak run

**Written before it starts, and not changed after:** the image's digest, the machine, the
length, the load (rounds, clients, faults put in on purpose), and what counts as a failure.

It publishes, whatever they are: rounds started, released and aborted; each restart with
its cause; each rejection code with its count; records given up; the most memory each
service used; failed flushes. **A run that ended early is published as one that ended
early.** A run under QEMU says nothing about hardware, and is kept apart from one that
does.

A length is not proposed here. It follows from the first measured round (L3).

## Open questions

| ID | Question | Recommended default | Owner |
|---|---|---|---|
| L1 | May a supervisor read a process's use of its quota? ADR 0008 leaves it open as A16 | Yes: `proc_status` returns it in r3, to a holder of `READ` on the process | Session B, maintainer |
| L2 | Does the kernel account for CPU time, and enforce budgets? ADR 0002 defers budgets | Account now, enforce once a service is seen to starve another | Session B, maintainer |
| L3 | How long is the soak run? | Set from the first measured round, before the run | Session D, maintainer |
| L4 | Is `diag` a service of its own? | Yes. In `init` it would add parsing to a service that holds everything | Session C |
