# Proposal: signed images and verified boot (KOS-702)

Status: **proposal, not implemented.** The maintainer has decided V1, V3 and V7
below; the rest is open. Issue:
[#98](https://github.com/FZKML/fzkml-os/issues/98). The policy belongs to ADR
0014 ([#97](https://github.com/FZKML/fzkml-os/issues/97)), which is not
written. This is input to it. No production key exists, and nothing here
changes what the loaders do.

## Summary

- `mkimage` adds one file, `\FZKML\MANIFEST.BIN`, that lists the SHA-256 and
  size of the kernel, the initramfs and the command line. It is signed with
  Ed25519.
- Both loaders check it with the same code, before they parse the kernel.
  Anything wrong stops the boot. There is no setting that turns this off.
- The public keys are compiled into the loader. The production private key
  stays offline and signs each release directly.
- Development builds use published keys that a production loader does not
  contain.

`tools/ci/boot_manifest.py` is a working model of the format and the checks,
with tests. It is not used by any build.

## What this would and would not show

| Situation | Can the check be bypassed? |
|---|---|
| A file is damaged, stale, or from another image | No |
| Someone changes the kernel, initramfs or command line but not the loader | No |
| Someone changes the loader too; UEFI with Secure Boot enforcing our key | No: the firmware refuses the changed loader |
| Someone changes the loader too; UEFI without Secure Boot | **Yes** |
| Someone changes the loader too; BIOS | **Yes, always.** Nothing checks stage 1 |

So the claim depends on the machine. "Verified boot" may only be claimed for
UEFI with Secure Boot enforcing. On BIOS, and on UEFI without it, the claim
is "the loader refuses files its key did not sign". Neither is measured boot
([measured-boot.md](measured-boot.md)), and neither shows that signed code is
free of bugs.

Out of scope: DMA attacks during boot, malicious firmware, physical access to
flash, and confidentiality of the image.

## Today

- The BIOS loader compares each file with a SHA-256 in the boot map. The boot
  map is not signed, so this finds stale files only (ADR 0004).
- The UEFI loader compares nothing. It prints the kernel's SHA-256 and starts
  it.

## Manifest format, version 1

Little-endian, fixed layout, no optional fields. With *n* entries it is
exactly 64 + 48*n* + 100 bytes, so at most 312.

**Header, 64 bytes**

| Offset | Size | Field | Rule |
|---|---|---|---|
| 0 | 8 | Magic | `FZKMANIF` |
| 8 | 4 | Format version | 1 |
| 12 | 4 | Size of header and entries | 64 + 48*n* |
| 16 | 4 | Entry count *n* | 1 to 3 |
| 20 | 4 | Machine | The ELF `e_machine` value; 62 for x86-64 |
| 24 | 4 | Profile | 1 production, 2 development |
| 28 | 4 | Reserved | 0 |
| 32 | 8 | Image version | At least 1 |
| 40 | 8 | Floor the image asks for | 1 to the image version; see "Rollback" |
| 48 | 16 | Reserved | 0 |

**Entry, 48 bytes,** in strictly increasing kind order

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | Kind: 1 kernel (required), 2 initramfs, 3 command line |
| 4 | 4 | Reserved, 0 |
| 8 | 8 | File size in bytes |
| 16 | 32 | SHA-256 of the file |

**Trailer, 100 bytes**

| Size | Field |
|---|---|
| 4 | Algorithm: 1 = Ed25519 |
| 32 | Key ID |
| 64 | Signature |

The signature covers a 32-byte constant (`FZKML boot manifest v1`, padded with
zeros) and then **every byte before the signature**, algorithm and key ID
included. The constant stops a signature made for another purpose from being
valid here.

The key ID is SHA-256 over `FZKML boot key v1` (padded to 32 bytes), the
algorithm number and the public key. It only selects a key the loader already
holds.

**The command line is covered** because it can change what the kernel does.

**A new version** gets a new number. A loader refuses versions it does not
know; it never guesses.

## Verification

The model checks in this order and reports the first failure as
`MANIFEST-REJECT <code> <name>`:

1. **Framing:** length, magic, version, entry count, size.
2. **Authenticity:** algorithm, key ID, signature.
3. **Contents, now authenticated:** reserved fields, machine, profile,
   image version and floor, entry kinds and order.
4. **Rollback:** the image version is not below the floor in force.
5. **Files:** size and SHA-256 of each one. A listed file must exist. A file
   on disk that is not listed is refused too.

Rules for the loaders:

- **No manifest means no boot.** So do a read error and a loader built with
  no keys.
- **Check the bytes that are used.** Each file is read into memory once,
  hashed there and used from there. It is never read again.
- **Check before parsing.** `fzkml-elf` sees the kernel only after step 5.
  The verifier returns a type only it can create, and the ELF loader accepts
  nothing else, so skipping the check does not compile.
- **One error name.** ADR 0004 gains `untrusted-image`; its detail is the
  `MANIFEST-REJECT` line. After it the loader halts like any other error.
- **Strict Ed25519.** Non-canonical signatures and small-order points are
  refused.

**BIOS path.** The boot map needs a fourth record, for `MANIFEST.BIN`. There
is room at offset 160, and its version becomes 2. The boot map stays unsigned.
It says only where bytes are, and those bytes are checked. Verification runs
in the 64-bit Rust part, with the same crate as the UEFI loader.

## Keys

### Root of trust

The maintainer has chosen an own offline root key. This proposal uses it in
the simplest way: **the root key signs release manifests directly.** Releases
are rare, so an online signing key would add a second format, more loader code
and a key worth stealing, to save little work.

| Alternative | Why not in version 1 |
|---|---|
| Root signs a key list, a second key signs releases | Worth it once releases are frequent. It needs its own rollback protection: an old key list brings back a revoked key |
| X.509 and PKCS#7, as Secure Boot uses | A much larger parser of hostile input in the loader |
| RSA or ECDSA P-256 | Larger keys, or signatures that fail badly with poor randomness. Prefer them only if the signing device cannot do Ed25519 |
| Post-quantum signatures | Kilobytes per signature, and no reviewed `no_std` crate chosen. The algorithm field leaves room |

### Rotation

A loader holds up to four public keys. Production starts with two, made
offline at the same time and stored in different places: the **current** and
the **next** key.

- **Planned rotation, or a lost key:** sign with the next key. Every loader in
  use already accepts it. The next loader release drops the old key and adds a
  new next key.
- **Stolen key:** the same, at once. Until a machine has the new loader, it
  still accepts the stolen key. An attacker who can put the old loader back
  can keep using it, unless Secure Boot revokes that loader. This limit is
  real and must be stated with any claim.

### Development and production

| | Development | Production |
|---|---|---|
| Private key | Published, derived from a fixed text | Offline, held by the maintainer |
| In the loader | Only with the build feature `dev-keys` | Only with `production-keys` |
| Profile in the manifest | 2 | 1 |
| Loader output | Prints `DEVELOPMENT KEYS` on every boot | Prints the key ID |

- Each key is tied to one profile, so a development key cannot sign a
  production image even if it ends up in the wrong loader.
- Both features together, or a production build with no key, fail to compile.
- CI only ever has development keys. The signing tool has no option to read a
  production private key: it writes the bytes to sign and takes a signature
  back.

## Rollback

A signed old image is still signed, so the loader refuses images below a
**floor**. The manifest has two numbers, both signed:

- The **image version** goes up with every release.
- The **floor it asks for** is the oldest version that may still boot once this
  release is confirmed. Most releases leave it alone. One that closes a
  security hole sets it to its own version.

Two numbers are needed when a release writes a new data format. It asks for the
release before it, which can read that format, and so keeps a way back. With a
single number, confirming the new release would shut the older one out.

| Release | Data format | Version | Asks for |
|---|---|---|---|
| Reads old and new | Writes old | 2 | 1 |
| Reads old and new | Writes new | 3 | 2: version 1 could not read the data |

A floor above the image's own version is refused as malformed, because
confirming such an image would lock it out.

```rust
pub trait RollbackFloor {
    /// The lowest image version that may boot. An error refuses the boot.
    fn floor(&mut self) -> Result<u64, FloorError>;
}
```

- The loader only reads the stored floor, and ignores the one the image asks
  for. Raising the stored floor to it is the updater's job (KOS-703,
  [#99](https://github.com/FZKML/fzkml-os/issues/99)), after the new slot has
  booted and been confirmed. It is never lowered.
- The floor in force is the larger of a constant built into the loader and the
  stored value. A stored value that cannot be read refuses the boot.
- **A floor stored on the disk does not stop an attacker who can write the
  disk.** Real protection needs a TPM NV counter or similar hardware. Until
  then only the built-in constant can be relied on, and only as far as the
  loader itself is protected.
- A build whose loader has a built-in floor above the version of the image
  shipped with it must fail.

## Code size and dependency

Measured on 2026-12-24 with the pinned toolchain, outside the repository:

- `ed25519-dalek` 2.2.0 without default features **does not build** for either
  loader target. Its default SIMD backend crashes the compiler, because these
  targets have no SSE.
- With `--cfg curve25519_dalek_backend="serial"` it builds for both. A
  verifier linked for `x86_64-unknown-none` is about 41 KB of code and
  contains no SSE instruction.
- The release build of stage 2 is 48 KB today, of 384 KB allowed.
- The model's signatures verify with OpenSSL 3.0.13 and with
  `ed25519-dalek`.

It would add five `guest` crates (`ed25519-dalek`, `ed25519`,
`curve25519-dalek`, `signature`, `subtle`) and three build-time ones. The
`cfg` must be set for every build of the loaders. Adding them needs the review
in [DEPENDENCY-POLICY.md](../DEPENDENCY-POLICY.md), including their unsafe
code.

## Tests

**Exist now, for the model** (`tools/ci/test_boot_manifest.py`): RFC 8032
vectors; every single-bit change and every truncation of a manifest;
malformed but correctly signed manifests; changed, missing, added and swapped
files; wrong, retired and missing keys; mixed profiles; rollback, a change
of data format, and a floor an image could lock itself out with.

**Needed with the implementation:**

- The Rust parser against manifests written by the model, a fuzz target, and
  a seeded bug (docs/FUZZING.md).
- Under QEMU, on **both** firmwares, each ending in `untrusted-image` with no
  kernel output: one changed byte in each file, each file missing, an added
  initramfs, no manifest, a damaged manifest, an unknown key, a production
  loader with a development image, a version below the floor.
- An intact development image boots on both. That is #98's acceptance test
  with the cases above.
- Secure Boot under OVMF with test keys enrolled: our loader starts, a changed
  one does not. The pinned OVMF files do not enforce Secure Boot, so this
  needs another firmware file added to `pins.json`.

## UEFI Secure Boot

A separate step with its own evidence. The loader is signed with a Secure Boot
key (RSA and X.509, not the manifest key), and the owner enrols it in the
firmware. The project does not ask to be signed by Microsoft, and the
instructions must not tell anyone to turn Secure Boot off permanently.

## Work order

Each step is a separate pull request, after ADR 0014 is accepted.

1. The Rust manifest crate: `no_std`, no unsafe code, signature check behind a
   trait. Fuzzing.
2. Dependency review and the Ed25519 implementation of that trait.
3. `mkimage` writes the manifest and boot map version 2.
4. The UEFI loader verifies, then the BIOS loader, with the QEMU cases. The
   BIOS step touches unsafe code and needs the signed review.
5. Secure Boot instructions and test.
6. Production keys: created by the maintainer, offline. No session does this.

## Decisions for the maintainer

| # | Question | Answer |
|---|---|---|
| V1 | Can ADR 0014 be written before gate G4? | **Decided 2026-12-24:** yes, for boot signing only. The rest waits for G4 |
| V2 | Ed25519? | Proposed: Yes, if the offline signing device supports it |
| V3 | Root signs releases directly? | **Decided 2026-12-24:** yes |
| V4 | Is the BIOS path allowed in a production profile, given that nothing checks its loader? | Proposed: Yes, but never described as verified boot |
| V5 | Admit `ed25519-dalek` with the serial backend? | Proposed: Decide in the dependency review |
| V6 | Who keeps the two production keys, and where? | Proposed: Two places, not both reachable by one person |
| V7 | One number against downgrades, or a version and a floor? | **Decided 2026-12-25:** a version and a separate floor. ADR 0014 lists it as R7 |
