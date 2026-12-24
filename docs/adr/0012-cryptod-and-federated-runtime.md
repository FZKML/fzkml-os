# ADR 0012: Cryptographic service and federated runtime

Status: proposed (KOS-506, [#81](https://github.com/FZKML/fzkml-os/issues/81)).
Decision owner: maintainer. Approval: pending. It waits for gate G3 (KOS-318).

Required review: the maintainer, and the upstream runtime owner for "Repeating a
request" and "What has to change upstream". No independent cryptographer has been
appointed ([ADR 0001](0001-scope-and-independence.md), U1).

Related records: claims, [ADR 0001](0001-scope-and-independence.md); IPC and lent
memory, [ADR 0008](0008-process-and-ipc-abi.md); storage, ADR 0010 (proposed,
[PR 177](https://github.com/FZKML/fzkml-os/pull/177)); channels between nodes, ADR 0011
(proposed, [PR 198](https://github.com/FZKML/fzkml-os/pull/198); the maintainer has
chosen a Noise handshake).

Statements about upstream were read from its sources at `a45808f`, not run.

## Question

How do upstream's roles become isolated services without a second implementation of
their rules? Which process holds which key? Which upstream code runs here unchanged,
and what has to change there first?

## Roles

Each role of upstream's `fzkml-run` is one service, with its own process.

| Service | Key it uses | May call | Keeps data |
|---|---|---|---|
| `authority` | Authority, signing | Persistence, `cryptod` | The ledger |
| `coordinator` | Coordinator, signing | `authority`, each recipient, `cryptod` | Nothing |
| `recipient-1` to `-3` | Its own, signing; its own, HPKE | Persistence (its own store), `cryptod` | Its packets |
| `client-1` to `-3` | Its own, signing | `coordinator`, each recipient, `prover`, `cryptod` | Its cached contribution |
| `prover` | None | Nothing | Nothing |
| `verifyd` | None | Nothing | Nothing |

A role can reach only what is in its row, because it has no other capability. A
coordinator cannot open a packet: it has no HPKE key handle, and no recipient answers it
with one.

**Isolated is not independent.** All these run under one kernel, one `init` and one
operator, who can read all of them. This is upstream's DEC-6, and it is no weaker on
this system: nine processes on one machine are not three institutions. Each result of
a round names how many machines and operators it had.

## The cryptographic service

`cryptod` holds private keys for others and uses them. It gives none away.

| Operation | Who may ask | Input | Limit |
|---|---|---|---|
| Sign with a role's key | That role | The **domain**, and the bytes of the body | 65,536 bytes |
| Open an HPKE packet | That recipient | A frame, its context | 115-byte frames in pilot-a1; at most 4 KiB |
| Diffie-Hellman with the node key | `linkd` | A public key | ADR 0011 |
| Tell a public key | Anyone it serves | — | — |

- **The badge says who asks.** `cryptod` maps it to that role's keys. A request does not
  name a key, so there is nothing to name wrongly.
- **Signing takes a domain from a fixed list for each role** (`run-hello-v1` and so on)
  **and the body itself, not its digest.** Upstream signs `hash(domain, body)`: SHA-256
  over the domain, a zero byte and the encoded body. `cryptod` makes that hash. Given a
  digest it could not tell which statement it signs, and a role could have any made.
- **Verifying needs no key and no `cryptod`.** Each service verifies in its own process.
  Asking another process for a verdict would only put that process into its trusted base.
- **Verifying a proof is `verifyd`'s.** KOS-507 speaks of absorbing it. This ADR proposes
  not to: `verifyd` reads data from strangers and holds nothing; `cryptod` holds every
  key. Joining them puts a parser of hostile input next to the keys (F1).
- **Each use of a key is recorded:** who, which operation, which domain, which round. Never
  the digest or the result (`docs/operations/observability.md`).

## Proving

The prover is its own process, started for one proof and ended after it.

- It gets the witness in a region that only it and the client can read, and the proving
  key as a read-only region.
- Its memory quota is fixed before it starts. Upstream measured 21.7 MiB as the peak of a
  whole client process and 0.36 s for a proof, on its own host (`docs/ROUND-COST.md`).
  **Those are hosted results.** Nothing was measured here.
- **Its randomness comes from `entropy_get`,** and it starts only when that is ready. Proofs
  that share their randomness can give the witness away, so no seed is ever taken from
  a test, a clock or a caller outside a test build.
- Cancelling is ending the process. There is no other way in.
- Two proofs of the same statement differ. They are compared by whether they verify, never
  by bytes.

## Messages

**The bodies are upstream's, byte for byte:** the same JSON, the same codes, at most
65,536 bytes (`transport::MAX_FRAME`). Only what carries them differs:

| Upstream | Here, on one machine | Between machines |
|---|---|---|
| A Unix socket in a `0700` directory | A capability for an endpoint | A session of `linkd` |
| A 4-byte length before each frame | The length in the message; the body in a lent region (ADR 0008) | Records of ADR 0011 |
| Signed `hello` first | The same, unchanged | The same, and the list of roles for each node |
| One thread for each connection | One request at a time for each service | — |

**The `hello` stays,** although the badge already says who calls. The receiving code is
upstream's and checks it. Leaving it out would be a change of upstream's protocol, and a
role would then depend on where it runs.

**Too much at once:** a caller waits in its call. A service has no queue of its own, so a
slow service makes its callers wait and uses no more memory. A caller that wants to give
up is ended by its supervisor: a call has no timeout in v0.

## Repeating a request

An answer can get lost: the service restarted, or the link broke. The caller then does
not know whether anything happened. ADR 0011 asks which operations may be repeated.
Read from `roles.rs`, `api.rs`, `durable.rs` and `recipient_store.rs`:

| Request | Repeated with the same content | May be repeated |
|---|---|---|
| `check-hello` | Checked again. A refusal is recorded once for each code | Yes |
| `packet` | The same acknowledgement. Another body is `recipient-equivocation` | Yes, if the recipient's store is durable |
| `submit`, `admit` | Accepted again, without a second row. Another body is `duplicate-submission` | **Until the round's deadline.** After it the answer is `round-expired`, although the submission counts |
| `freeze` | The root that was stored, because the role reads it first. The ledger's own call says `round-already-frozen` | Yes, through the role |
| `reserve` | The permit that was stored. A new attempt is noted | Yes |
| `aggregate` | Reads only | Yes |
| `finish` | The release that was stored. Another result is `release-decision-substitution`. **If the round was aborted because of the range,** the first answer is `released-model-outside-parent-range` and later ones `unreserved-or-aborted-observation` | Yes. After a refusal, ask for the status |
| `publish`, `resume`, `status`, `events` | Nothing new | Yes |
| `cancel` | Stays aborted. The first reason stays | Yes |
| `rotate-authority` | **Rotates again** | **No** |

Two rules follow:

1. After a lost answer to `admit`, a refusal with `round-expired` says nothing about the
   submission. The caller asks for the status.
2. Rotation names the key it replaces, and is refused if that is not the current one
   (`docs/operations/shell.md`). This check is new, and belongs upstream.

**Proving is not repeated** to get the same contribution: a new proof is another body and
would be refused. The client stores its contribution before it sends the first packet, as
upstream does.

## Time

**Upstream decides by the time of day in three places:** the deadline of a round, the
validity of an enrolment, and the window `setup` writes. This system has no clock it could
vouch for: the hardware clock is set by whoever has the machine, and there is no time
from the network.

The effect of a wrong clock is limited: a late submission is accepted, or a good one is
refused. It does not touch budgets or disclosure, which count events.

Proposed: only `authority` and the recipients, which check these, are told the time. They
get it from one service, which reads the hardware clock at start and counts on with
the monotonic one. It **never goes back**: the ledger keeps the latest time it has seen,
and a clock that starts before that is reported and refused. What a receipt or report
says about time names its source as "unverified local clock" (F2).

## What runs unchanged, and what does not

Nothing is copied. Each change is made upstream, under its review, with the hosted
runtime's tests unchanged.

| Upstream | Used here | Has to change first |
|---|---|---|
| `aggregation/mod.rs`, `profile.rs`, `receipt.rs` | As in the portable verifier | upstream [#409](https://github.com/FZKML/fzkml/pull/409) |
| `aggregation/roles.rs` | The rules for recipients and shares | Randomness as a parameter; `BTreeMap` from `alloc` |
| `aggregation/wire.rs` | HPKE seal and open | Randomness as a parameter; opening through a key handle |
| `aggregation/crypto.rs` | Proving | Randomness as a parameter; `no_std` proving with `ark-groth16` |
| `aggregation/durable.rs` | All rules of the ledger | Storage behind an interface (ADR 0010); the clock as a parameter |
| `aggregation/recipient_store.rs` | Its rules | The same |
| `fzkml-run` `api.rs`, `profile.rs` | Manifest, `hello`, operations | `std` only in name; follows the ledger |
| `fzkml-run` `roles.rs` | What each role answers | Answering has to be separated from sockets, files and threads |
| `transport.rs`, `commit.rs`, `keys.rs`, `ops.rs`, `main.rs` | **Not used** | Sockets, files and processes. Their counterparts here are this ADR's, ADR 0010's and KOS-409's |

The order is: verifier, then recipient (no ledger, no clock but the enrolment's), then
prover, then authority. **Until the ledger's rules run on ADR 0010's interface, there is
no authority here,** and no service pretends to be one.

## Synthetic rounds

The first round here is upstream's demo (KOS-510): the same inputs, 36 / 4 = 9, a threshold
of 2 of 3, a stop at K4, and the same five mutations of the receipt. It is compared with
a hosted run at the pinned revision:

- **Must be equal:** acceptance and rejection with their codes, the order of events, the
  released values, the publication's fields, the digests of the states, and the verdicts on
  the mutated receipts. `fixtures/rounds/` has them, from two hosted runs with other keys.
- **Must differ, and is not compared:** proofs, HPKE frames, keys, and all that hashes them.
- **Is compared where both runs use the same keys and contributions,** recorded from the
  hosted run: every ID, root and signature, byte for byte. This is the stronger test, and it
  needs no prover here.

The inputs are synthetic. A round here is no statement about real data.

## Open questions

| ID | Question | Recommended default | Owner | Needed by |
|---|---|---|---|---|
| F1 | Does `cryptod` absorb `verifyd`, as #82 says? | No, for the reason above | Maintainer | KOS-507 |
| F2 | Where does the time of day come from? | The hardware clock, marked as unverified, never going back | Maintainer, upstream runtime owner | KOS-509 |
| F3 | Will upstream take randomness and the clock as parameters? | Yes. The `KeySource` of #409 is the same idea | Upstream | KOS-508, KOS-509 |
| F4 | Will upstream separate what a role answers from its sockets? | Yes; otherwise nothing of `roles.rs` can be used | Upstream runtime owner | KOS-509 |
| F5 | Is one request at a time enough for each service? | Yes for pilot-a1, with three clients. Measure in KOS-510 | Session C | KOS-509 |

## Alternatives not chosen

| Alternative | Why not |
|---|---|
| The roles written again for this system | A second set of rules that can differ from upstream's (ADR 0001) |
| All roles in one process | No isolation between recipients, which is what G2 is for |
| Messages in a format of our own | Every comparison with a hosted run would go through a converter |
| A library that gives each role its key | Then a fault in a role discloses the key, not just one signature |

## What this ADR does not decide

- Key custody, provisioning and rotation in `identity` (KOS-409).
- Any proof system, curve or parameter: those are upstream's.
