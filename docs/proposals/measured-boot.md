# Proposal: measured boot with TPM 2.0 (KOS-705)

Status: **proposal, not accepted, not implemented.** Issue:
[#101](https://github.com/FZKML/fzkml-os/issues/101). It waits for
[#98](https://github.com/FZKML/fzkml-os/issues/98) and
[#71](https://github.com/FZKML/fzkml-os/issues/71). ADR 0014 decides.

## Measured is not verified

| | Verified boot (#98) | Measured boot (#101) |
|---|---|---|
| Question | May this image run? | What did run? |
| On a bad image | Stops | **Continues**, and records it |
| Evidence | The loader refused, or did not | PCR values and an event log |
| Who judges | The loader, during boot | Someone else, later |
| Needs | A public key | A TPM, and a verifier that knows the good values |

Neither replaces the other. **Attestation** is a third claim: a remote party
checks a quote signed by a TPM key it trusts. A PCR value the machine reports
about itself is not attestation.

## Summary

- **UEFI only.** The loader records five things in PCRs 8 and 9 through
  `EFI_TCG2_PROTOCOL`: its policy, the manifest, the kernel, the initramfs and
  the command line.
- **BIOS is reported as not measured.** The usual BIOS call does not work with
  a TPM 2.0 on our pinned SeaBIOS, and nothing would measure stage 2 (below).
- A machine without a TPM still boots, unless a later policy requires one.
- The event log reaches user space through a new BootInfo version.

## What was tried

On 2026-12-24, with the pinned QEMU 8.2.2, OVMF 2024.02 and SeaBIOS 1.16.3,
and swtpm 0.7.3. Scratch programs, not FZKML loaders.

**OVMF works,** with both `tpm-tis` and `tpm-crb`. A test program extended
PCRs 8 and 9, read the log and read the PCRs. Replaying the log gives the
TPM's values for PCRs 0 to 9. With no TPM the protocol is absent. The
`tpm-tis` log is kept in `tools/ci/testdata/tpm`.

**SeaBIOS's measuring call does not work with a TPM 2.0.** A boot sector
called `TCG_HashLogExtendEvent` (`INT 1Ah`, `AX=BB01h`). It returned error
`0x1A` and PCR 8 stayed zero. SeaBIOS's source shows why: it sends a TPM
1.2-style SHA-1 digest to the 2.0 device. Two things did work: raw commands
(`AX=BB02h`), and SeaBIOS's own measurement of the boot sector into PCR 4.

## Why not BIOS

A chain is only as good as its first gap. The firmware measures stage 1. Stage
1 is at most 440 bytes and would have to hash and measure stage 2, with no
usable firmware call to do it. Measuring only the later files would let a
changed stage 2 report whatever it likes.

So the BIOS loader measures nothing, and says so. Revisit only if a real BIOS
machine becomes a product target.

## PCR policy

SHA-256 bank. The loader refuses to call a boot measured if that bank is not
active.

| PCR | Extended by | Contents |
|---|---|---|
| 0–7 | Firmware | Firmware, its settings, the loader file (PCR 4), Secure Boot state (PCR 7) |
| **8** | FZKML loader | Policy, manifest, kernel, initramfs |
| **9** | FZKML loader | Command line |
| 10–15 | Not used by the loader | Free for the OS later |

The command line has its own PCR so that a change to it is visible as such.
PCRs 8 and 9 follow the usual convention that 8 to 15 belong to the operating
system, so firmware does not use them.

**PCR 1 is not stable.** In the two runs above it differed between `tpm-tis`
and `tpm-crb`, because it records the machine's setup. A policy should not
require fixed values for it without measuring the actual machine.

### What the loader records

Always these five, in this order. "Policy" is the list of key IDs, the profile
and the rollback floor the loader was built with.

| Kind | Item | PCR |
|---|---|---|
| 1 | Policy | 8 |
| 2 | Manifest | 8 |
| 3 | Kernel | 8 |
| 4 | Initramfs | 8 |
| 5 | Command line | 9 |

Then one `EV_SEPARATOR` (four zero bytes) in each of PCRs 8 and 9, to mark the
end of the loader's part. Whatever is added later cannot be mistaken for it.

**Order:** each file is measured after it is read and before the decision in
#98, so a refused image is recorded too. All of it happens before
`ExitBootServices`.

## Event log

The firmware's own format: the TCG crypto-agile log, one `TCG_PCR_EVENT`
header and then `TCG_PCR_EVENT2` records. FZKML's events have type `EV_IPL`
(0xD) and this 56-byte data:

| Offset | Size | Field |
|---|---|---|
| 0 | 8 | `FZKMEAS1` |
| 8 | 4 | Kind, from the table above |
| 12 | 4 | Flags: bit 0 = the file is absent |
| 16 | 8 | Size in bytes |
| 24 | 32 | SHA-256 of the item |

**The PCR is extended with the hash of this record**, not of the file. The
loader has the file's SHA-256 already, so nothing large is hashed twice, and
the log can be checked without the files. An absent file and an empty one give
different values.

**Handing it over.** `GetEventLog` is called just before `ExitBootServices`.
Events the firmware adds after that call, such as those for `ExitBootServices`
itself, are in the *final events table*, which the loader must locate too.
BootInfo v1 has no field for either and freezes at gate G1, so this needs
BootInfo v2: address and size of both, in memory the kernel keeps.

**The log is not trusted.** It is ordinary memory. A reader replays it and
compares with the PCRs before believing any of it.

## When something fails

| Situation | Loader does |
|---|---|
| No TPM or no protocol | Boots; prints `measured-boot: no tpm` |
| SHA-256 bank not active | Boots; prints `measured-boot: no sha256 bank` |
| An extend fails | Boots; prints `measured-boot: failed at <item>`, and tries to extend PCRs 8 and 9 with an error separator so they match no good value |
| The log is truncated | Boots; reports it |

It continues because measuring is a record, not a gate. A gap in it can never
look like a good boot: the PCRs do not match. If a product needs "no TPM, no
boot", that is a verified-boot policy and belongs in #98.

## Sealing identity keys

Optional, and only with #71. A key sealed to PCRs 7, 8 and 9 can be used only
after the same boot.

- Every update changes PCR 8, so the key must be sealed again **before** the
  reboot, for the new values, or be sealed to a policy the root key can
  update. Without a tested recovery path an update locks the user out.
- Sealing protects the key when the disk is read elsewhere. It does not
  protect it from a bug in the running system.
- On machines with a separate TPM chip the bus can be read by someone with the
  case open. Commands that return secrets need encrypted sessions.

## Test plan with swtpm

`tools/ci/tpm_eventlog.py` exists: it parses a log, replays it and compares
PCRs. Its tests use the real OVMF log. The rest is needed with the
implementation.

| Case | Expected |
|---|---|
| Boot with `tpm-tis`, and with `tpm-crb` | Replay matches the TPM; PCRs 8 and 9 equal values computed from the files alone |
| The same image twice, fresh TPM state | PCRs 8 and 9 identical |
| One byte changed in each measured item | Only the PCR for that item changes |
| No initramfs, and an empty one | Different PCR 8 |
| No TPM | Boots, says so, no log in BootInfo |
| SHA-256 bank off | Boots, says so |
| swtpm killed during boot | Boots, does not claim to be measured |
| Log changed in memory before the check | Replay does not match |
| A quote over PCRs 0, 4, 7, 8, 9 with a nonce | Verifies; a replayed old quote does not |
| BIOS boot with a TPM | Says not measured |

The harness has to start one swtpm per run with empty state, and pin its
version like QEMU. swtpm shows that the protocol use is right. It shows
nothing about real TPM timing, firmware or physical security.

## Hardware checklist

For each machine, in its hardware record. The reference board may have no TPM;
that is a result to record too.

- [ ] TPM present and version 2.0; vendor and firmware version
- [ ] Separate chip, or part of the CPU firmware
- [ ] SHA-256 bank active; other active banks
- [ ] `EFI_TCG2_PROTOCOL` present; log format; log not truncated
- [ ] Final events table present and read
- [ ] Replay matches for PCRs 0 to 9, after a cold boot and after a warm one
- [ ] PCRs 8 and 9 equal the values from the emulator for the same image
- [ ] Two cold boots: which of PCRs 0 to 7 changed
- [ ] A changed command line moves PCR 9 only
- [ ] Time added to the boot
- [ ] TPM disabled in firmware: the machine boots and says so
- [ ] A quote verifies on another machine; whether an endorsement certificate
      is present
- [ ] The event log and quote are attached to the evidence record

## Decisions for the maintainer

| # | Question | Proposed answer |
|---|---|---|
| M1 | Is measured boot UEFI only? | Yes |
| M2 | PCRs 8 and 9 as above? | Yes |
| M3 | Boot without a TPM? | Yes; it is reported, not refused |
| M4 | BootInfo v2 for the log, or wait and combine it with other v2 fields? | Combine |
| M5 | Sealing in the first version? | No; after recovery is designed in ADR 0014 |
