# ADR 0015: Key custody

Status: proposed (KOS-409, [#71](https://github.com/FZKML/fzkml-os/issues/71)).
Decision owner: maintainer. Approval: pending.

Required review: the maintainer; a cryptographic reviewer if one is appointed (none is,
[ADR 0001](0001-scope-and-independence.md), U1); the upstream runtime owner for "Replacing
the authority's key". Upstream's decision on key custody (DEC-5) is open. Nothing here
decides who may hold a key, only how this system holds one.

Related records: capabilities, [ADR 0007](0007-capabilities.md); the entropy service,
[ADR 0008](0008-process-and-ipc-abi.md); storage, ADR 0010 (proposed,
[PR 177](https://github.com/FZKML/fzkml-os/pull/177)); who asks for which operation,
ADR 0012 (proposed,
[PR 199](https://github.com/FZKML/fzkml-os/pull/199)).

Statements about upstream were read from its sources at `8eb7f1d`, not run.

## Question

How does a private key come to be on this system, who can use it and for what, how does
another replace it, and when is it gone?

## One service

**`cryptod` holds the keys** and is the `identity` service of KOS-409. Two services, one
that keeps keys and one that uses them, would have to pass keys between them, and "never the
key bytes" would be false for the one that asks. KOS-409 is its first version: signing.
KOS-507 adds opening HPKE packets (K1).

It holds no network capability, reads no file through `vfs`, and parses nothing but its own
messages.

## Which keys

| Key | Held here | Signs |
|---|---|---|
| Authority | Yes | `run-manifest-v1`, `release-permit-v1`, `release-certificate-v1`, `skip-certificate-v1`, `ledger-checkpoint-v1`, `revocation-list-v1`; and `authority-rotation-v1`, only as below |
| Coordinator | Yes | `run-hello-v1` |
| Recipient 1 to 3, signing | Yes | `run-hello-v1`, `recipient-availability-v1`, `aggregate-share-v1`, `recipient-encryption-key-v1` |
| Client 1 to 3 | Yes | `run-hello-v1`, `signed-contribution-v1` |
| Recipient 1 to 3, HPKE | With KOS-507 | Nothing. It opens packets |
| **Issuer, operator** | **No** | They say who takes part, and belong to people. How their signatures get to this machine is still to be specified (KOS-707) |
| Proving and verifying keys | No | They are files. The verifying key is public. Who saw the proving key's setup can forge proofs, which no custody changes |

- **A caller is a role, by its badge.** It does not name a key.
- **A role signs only its own statements.** `cryptod` makes the digest from the domain and
  the body, so a coordinator cannot have a certificate signed, and a digest cannot be passed
  off as something else.
- `cryptod` does not judge what a body says. An authority that is taken over can have any
  certificate signed while it runs. It cannot take the key away.

## The life of a key

| Step | Rule |
|---|---|
| **Made** | Here, from `entropy_get`, and only when that is ready. No seed comes from anywhere else, outside a test build that says so in its log. A key is stored durably before its public half is told to anyone |
| **Known** | The console shows the public half (`identity`, KOS-707). The issuer signs it elsewhere. Until then the role has a key that nobody accepts |
| **Used** | As above. Each use is recorded: role, domain, round. Never the body, the digest or the signature |
| **Replaced** | The authority: below. Any other role: a new key and a new enrolment, between runs, never in one |
| **Revoked** | Upstream's rule: the serial is in the ledger, and the authority refuses it. `cryptod` is not asked, and a revoked key it still has signs what nobody accepts |
| **Gone** | Erased in memory and in the store when it is replaced or removed. What erasing in a store can promise is ADR 0010's P9: **not on an SSD that has moved the sector** |

**Stale keys** are refused by who verifies, not by who signs: a hello names the key, the
epoch and the run, and the manifest says which key a role has. `cryptod` does not decide
that a second time.

**There is no export.** A key that is lost is replaced. For the authority, which cannot
hand over without its key, this means the lineage ends (K2).

## Replacing the authority's key

Upstream writes one record, signed by the old and the new key, and changes the ledger's
binding in the same transaction. Here the keys are in another store than the ledger, so
a crash could leave one with the new key and the other without it.

1. `cryptod` makes the next key, given the current one's public half, and stores it. **From
   now on it signs nothing for the authority but the hand-over.** Asked again, it answers
   with the same next key.
2. It signs the record with both. The ledger commits it.
3. The authority tells `cryptod` which key the ledger names. That one stays, the other is
   erased.

**Step 3 is also the first thing after every start,** and before it `cryptod` signs nothing
for the authority. So a crash before the commit leaves the old key and one after it the new
key, whichever store was written last. If the ledger names a key that is not held, it is
the wrong ledger or a restored one: nothing is erased and nothing signed.

Upstream's `rotate_authority` holds both private keys itself. It would have to take the two
signatures from outside, as `KeySource` does for reading keys (K3).

[`fzkml-custody`](../../crates/fzkml-custody/src/lib.rs) has these rules, without any
cryptography, tested with a stop after each step.

## In memory

- Keys exist only in `cryptod`. Another process cannot read its memory (ADR 0006), and it
  lends out none that a key was ever in.
- A key's memory is overwritten when it is dropped. **This cannot reach copies the compiler
  made on the stack or in registers.** `cryptod` therefore uses one stack, which the kernel
  clears before anybody else gets the pages, as it does all memory.
- A panic writes its place, never a value. The type of a key has no `Debug`.
- What a fault report holds is ADR 0008's: a vector, an error code, two addresses.
- The kernel, `init` and whoever has the machine can read everything. There is no protection
  from them.

## On the disk

Keys are records in `cryptod`'s own store (ADR 0010), on a partition nobody else has a
capability for. **They are not encrypted, and whoever has the disk has the keys.** Encrypting
them needs a secret that is not on the same disk: a passphrase at every start, or a TPM
(KOS-705). Until K4 is decided, the installer and the console say so.

## How it is tested

| Claim | Test |
|---|---|
| A role gets its own signatures only | Every role with every domain (host, done). A client without the capability, in QEMU |
| Signatures are upstream's | The hosted verifier accepts them; Ed25519 gives the same bytes for the same key and body |
| No key bytes elsewhere | The key is known to the test. After use, the memory of every other process, the kernel's log, the serial output and a fault report are searched for it and for its parts of 8 bytes |
| No key without randomness | The boot without any source (KOS-311): `create` is refused |
| A hand-over survives a crash | A stop after each step (host, done). With both stores, at each write (KOS-408's simulated disk) |

Finding nothing says that these places did not have these bytes then. It does not prove that
a key cannot leak.

## Open questions

| ID | Question | Recommended default | Owner | Needed by |
|---|---|---|---|---|
| K1 | Are `identity` and `cryptod` one service? | Yes, for the reason above | Maintainer | KOS-409 |
| K2 | Is there a way to back up the authority's key? | No, for the pilot. State that losing it ends the lineage | Maintainer (DEC-5) | KOS-409 |
| K3 | Will upstream let the two signatures of a rotation come from outside? | Yes. Until then this system does not rotate | Upstream runtime owner | KOS-509 |
| K4 | What protects keys on a disk that is taken away? | Nothing for synthetic data, and it is said. A decision before any real data | Maintainer (DEC-5) | KOS-705 |

## What this ADR does not decide

- Who holds which role in a deployment (DEC-5, DEC-6).
- The node's key for channels (ADR 0011), though it is held in the same way.
- Which library signs. That is an entry in the dependency ledger, under its review.
