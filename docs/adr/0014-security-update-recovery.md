# ADR 0014: Security, update and recovery

Status: proposed (KOS-701, [#97](https://github.com/FZKML/fzkml-os/issues/97)).
Decision owner: maintainer. Approval: pending.

**The part on boot signing may be accepted before gate G4, the rest may not.** The
maintainer decided this on 2026-12-24
([#98](https://github.com/FZKML/fzkml-os/issues/98#issuecomment-8033718635)). That part is "Four claims,
kept apart", "The trust root", and questions R1, R4, R6 and R7. The other sections are
here so that it can be judged with what depends on it.

Required review: maintainer approval, and an independent security reviewer when one
exists. None has been appointed ([ADR 0001](0001-scope-and-independence.md), U1).

Related records: claims, [ADR 0001](0001-scope-and-independence.md); the trusted
computing base, [ADR 0002](0002-microkernel-and-tcb.md); the disk and the loaders,
[ADR 0004](0004-boot-strategy.md); capabilities, [ADR 0007](0007-capabilities.md);
drivers and DMA, [ADR 0009](0009-drivers-and-hal.md); storage,
[ADR 0010](0010-durable-storage.md) (proposed); the format and the checks of signed
images, the proposal `docs/proposals/verified-boot.md`
([PR 214](https://github.com/FZKML/fzkml-os/pull/214)). This ADR has the policy, and that
proposal the bytes. Where they differ, it is said here.

Once approved, this ADR is the test oracle for signed images (KOS-702,
[#98](https://github.com/FZKML/fzkml-os/issues/98)), updates (KOS-703,
[#99](https://github.com/FZKML/fzkml-os/issues/99)) and packages (KOS-708,
[#104](https://github.com/FZKML/fzkml-os/issues/104)).

## Question

Who may decide what code runs on a machine, and how does the machine check it? How
does a system change without ever being unable to boot, and without losing a ledger
or giving back a spent privacy budget? What does the system say about itself when
something goes wrong, and to whom?

## Four claims, kept apart

Each has its own verifier and evidence. None follows from another, and no document
may use one as evidence for another.

| Claim | Says | Who checks | Does not say |
|---|---|---|---|
| **Secure Boot** | The firmware started a loader that its owner's keys allow | The firmware | Anything after the loader. Not possible on the BIOS path |
| **Signed images** (KOS-702) | The loader started a kernel and initramfs signed by the release key | Our loader | That the loader is ours. On a machine without Secure Boot, whoever writes the disk can replace it |
| **Measured boot and attestation** (KOS-705) | What was started, told to another machine and signed by a TPM | That other machine | That what was started is good, or what it did afterwards |
| **A verified computation** | A receipt has the verdict that the pinned verifier gives | Anyone with the verifier | Where or on what it was computed |

Today none of the first three exists here.

## Threats

| Attacker | What holds | What does not |
|---|---|---|
| A malicious application, or a compromised service | It has the capabilities it was given and no others (ADR 0007) | Timing and other side channels are not addressed |
| A malformed model, package, receipt or message | Bounded parsers without `unsafe`, each fuzzed; a crash ends one service | — |
| An untrusted participant or network | Authenticated channels (ADR 0011); upstream's checks decide on contributions | Denial of service by volume |
| A compromised driver with DMA | A bug that does not use DMA stays contained | **Everything else, until an IOMMU is in use and shown to work** (ADR 0002) |
| Corrupted storage | Damage in an image, the boot state or the log is detected | A complete older copy looks right (below) |
| Power loss at any moment | An authorised image boots; each transaction is there or not | A disk that lies about flushing |
| Someone who can write the disk of a machine that is off | With Secure Boot and signed images: they cannot start their own code | They can bring back an old disk, and read anything that is not encrypted |
| Someone who holds the release key | — | Everything. The key is the authority |

## The trust root

**Decided by the maintainer on 2026-12-24:** an offline root key signs releases directly.
There is no second key in between, and no key exists yet. Here it is called the
**release key**.

**Proposed:** it signs a **manifest** that has the image's version, the floor it asks
for ("Downgrades"), and the length and SHA-256 of the kernel, the initramfs and the
command line, which can change what the kernel does. The loaders have the public key
built in. They check the signature over the manifest's bytes first, then the digests,
and only then parse any of the files. Without a manifest, or with a file that is not in
it, nothing boots.

- **Two public keys** are built in: the one in use, and a next one whose private half
  is kept somewhere else and has signed nothing. If the first is lost or stolen, a
  release signed by the second brings a loader with a new pair. **A stolen key stays good
  for every loader that has it built in,** also for an old loader that someone puts back,
  unless Secure Boot revokes that loader.
- **Test keys are visibly test keys.** Their private halves are in the repository. A
  loader accepts them only if it was built for tests, and then says so in its first
  line. A release build with a test key fails.
- **The same signature scheme as upstream:** Ed25519, strict verification. This adds
  a signature library to the loaders, which are in the TCB for everything. It is a
  new cryptographic dependency and needs its own review (R1).
- **Signing is by a person,** never by CI: CI has no release key.

Packages and models are signed with other keys. A release key signs system images and
nothing else, and no other key can sign one.

## Updates: two slots

The disk gets four partitions after the two of ADR 0004: the **boot state**, **slot
A**, **slot B** and **data**. A slot holds a manifest, its signature, a kernel and an
initramfs.

**The boot state** is two copies of one sector: which slot is known to work, whether
the other is on trial and for how many more attempts, the image in each, and the
floor. Writing always replaces the older copy.

| Step | By | A power cut leaves |
|---|---|---|
| 1. Empty the slot that is not in use, in the boot state. Flush | Update service | The old image boots |
| 2. Write the new image there. Flush, read it back, check it | Update service | The old image boots |
| 3. Put it on trial: three attempts. Flush | Update service | Either image boots |
| 4. Use up one attempt. Flush. Start it | Loader | Either image boots |
| 5. Confirm it, and raise the floor. Flush | The new system | Either image boots; the new one while it has attempts |

If the attempts run out, the loader goes back to the old image and forgets the new one.
If neither image is good, it says so and stops. A recovery medium is needed then.

`crates/fzkml-update` has these rules without any input or output. Its tests cut the
power at every step of an update, of the boot after it and of the one after that, on a
model of a disk that loses, keeps or tears each block that was not flushed. **That is a
result on the host, about the rules.** Neither the loaders nor a service use them yet.

**When does the new system confirm?** When every service in `etc/services` runs and has
answered once, and the persistence service has opened its store and checked it. Not when
a round has succeeded: an idle machine would never confirm. The manifest has no word yet
for a service that may be missing; KOS-703 adds one if it needs it.

**The loaders are not updated this way.** They are outside the slots, and neither
FAT nor the BIOS boot partition can be switched atomically. Replacing a loader is a
separate step for an operator with a recovery medium at hand (R2).

## Downgrades

**The floor is the oldest version that may boot.** It is raised when an image that asks
for it is confirmed, and never lowered. An image below it is neither installed nor
started. A release that closes a hole raises the floor to itself. Others leave it, so
that the version before stays a way back.

A loader also has a floor built in, and the higher of the two holds. If the stored one
cannot be read from either copy, nothing boots.

**Decided by the maintainer on 2026-12-25 and confirmed on 2026-12-28 (R7): a manifest
has two numbers, a version and a floor.** With one number, a release that writes a new
format of the data would take away the way back to the release before it, which can read
that format. The rules that follow from two:

- **Both are signed.** A manifest with version 0, or with a floor of 0 or above its own
  version, is refused as malformed. Otherwise a confirmed image could lock itself out.
- **The loader compares the image's version with the floor in force:** the built-in or
  the stored one, whichever is higher. It takes nothing from the floor the image asks
  for. Only the confirmed system raises the stored floor to that.
- **The version goes up with every release,** not only for security fixes. Otherwise
  "the release before" has no name.
- **A build fails if the loader's built-in floor is above the version of the image** that
  is shipped with it.

Raising it at confirmation and not before matters: if the new image does not work, the
old one must still be allowed.

**Where it is kept.** Issue #99 expects it in the persistence service. The loader needs
it before any service runs, so it is in the boot state, and the persistence service
keeps a second copy in its log. If the log has a higher floor than the boot state,
someone put an old boot state back. The system then reports it and does not start the
ledger.

**What it is worth.** The boot state is not signed: the machine has no key that whoever
holds the disk cannot use as well. So nothing about authority is read from it, and each
image's signature is checked every time. An old copy of the *whole* disk brings the old
floor back. Preventing that takes a counter outside the disk, such as a TPM's (KOS-705).
Until then the claim is: *downgrades are refused, unless someone can write the disk.*

## What survives

| Thing | Update | Fallback to the old image | Reinstallation |
|---|---|---|---|
| Ledger, privacy budgets, disclosure slots, tombstones | Kept | Kept | Kept, unless the operator creates a new store in a separate step |
| Keys and their epochs | Kept | Kept | Kept |
| Floor | Raised or kept | Kept | Kept |
| Packages | Kept | Kept | Kept |
| The log of the kernel | Lost | Lost | Lost |

**A new image must not change the format of the data before it is confirmed.** Otherwise
the way back leads to a system that cannot open its ledger. A change of format is
therefore two releases: one that reads both and writes the old format, and one that
writes the new one and raises the floor to the first.

**No fallback and no restored backup gives a privacy budget back.** A system that opens
a store checks it against the newest signed checkpoint the operator has
(upstream's `stale-ledger` and `missing-release`). Without a checkpoint from outside,
the machine cannot know, and says so.

## Diagnostics

**Two kinds, and each field is one of them where it is defined:**

- **Public:** versions, digests of images, counters, states, rejection codes, times.
- **Private:** everything else. That includes serials of credentials, sizes that depend
  on a participant's data, and any error text from outside.

What leaves the machine or goes into an evidence record is public. A field without a
label is private.

**No crash dumps.** A dump of a service that holds keys or shares is a copy of them. A
crash is reported with the reason, the registers that hold addresses, the call chain
and the image's digest: enough to find the place with `tools/symbolize`. General
registers can hold parts of a key, so they are private and go to the serial line of a
test build only (R3).

## Operators

There is no administrator. An operator talks to the shell (KOS-707), and the shell
has the capabilities it was given. It can ask for a status, stop a service or start an
update. It cannot read a key, lower the floor, write to the ledger, or make a check
pass that failed.

Whoever stands in front of the machine can always replace its disk.

## Keys: backup and a lost machine

- **A node's identity key is not backed up.** A lost machine is revoked upstream, and
  the new one enrols with a new key. A second copy would be a second machine that can
  sign as the first.
- **The authority's key** is needed to continue a ledger. It is backed up by the
  operator, encrypted, away from the ledger's backup. How is part of KOS-409.
- **A recipient's key for a round** is not backed up. The threshold covers its loss.
- **The release key** has no copy on any machine that runs this system.

A lost disk that was not encrypted has disclosed what was on it. Encryption at rest is
not decided here (KOS-409), and until it exists no document may claim that a lost
machine keeps its secrets.

## Alternatives not chosen

| Alternative | Why not |
|---|---|
| One slot and an installer that writes over it | A power cut in the middle leaves nothing to boot |
| Switching by GPT attributes, as others do | The partition table has two copies of 16 KiB. A sector of our own is simpler to cut and to test |
| A signature for each file | It allows an old kernel with a new initramfs |
| The floor always equal to the version | No way back after a release that turns out bad |
| Signing the boot state with a key on the disk | Whoever can write the disk has the key too |

## Open questions

| ID | Question | Recommended default | Owner | Needed by |
|---|---|---|---|---|
| R1 | Which library verifies Ed25519 in the loaders? | `ed25519-dalek`, at the version the portable verifier pins, so that there is one implementation to review. Only its `serial` backend builds for the loaders (PR 214) | Maintainer, upstream | KOS-702 |
| R2 | Are the loaders ever updated on a running system? | Not in this milestone | Maintainer | KOS-703 |
| R3 | May a release build show general registers? | No | Maintainer | KOS-706 |
| R4 | Who holds the release key and the next one? | Two people, or one person and two places. U1 of ADR 0001 applies: with one maintainer it is one person | Maintainer | First signed release |
| R5 | How many attempts does an image get? | Three | Session C | KOS-703 |
| R6 | Is a post-quantum signature needed beside Ed25519? | Not now. The manifest names its scheme, so another can be added with a new loader | Maintainer | First signed release |
| R7 | Does a manifest have one number against downgrades, or a version and a floor? | **Decided:** a version and a floor ("Downgrades") | Maintainer | — |

## Consequences

- KOS-702 needs a decision on R1 before any code in a loader.
- KOS-703 needs a writable boot-state sector in both loaders: UEFI `BlockIo` and BIOS
  `INT 13h` writes, of which today neither loader has any. Until they do, no trial
  can be counted.
- KOS-408 stores the second copy of the floor, and answers whether its store opened.
- KOS-008's allow-list does not change through this ADR.

## What this ADR does not decide

- The bytes of the manifest (KOS-702), or of a package (KOS-708).
- Key custody and encryption at rest (KOS-409).
- TPM use (KOS-705), or reproducible builds (KOS-704).
