# ADR 0001: Scope, independence and claims

Status: accepted (KOS-002, [#3](https://github.com/FZKML/fzkml-os/issues/3)).
Decision owner: maintainer. Approval: given by the maintainer merging the pull
request that set this line.

Review: maintainer approval. **No independent reviewer has been appointed,
either in this repository or upstream in FZKML/fzkml.** Until one is, every
ADR, gate and evidence record here has been reviewed only by its author and
the maintainer, and says so. Appointing one is open decision U1 below.

Every later ADR, and every gate issue (G0–G6), links to this record. It
states what they are allowed to claim.

## Question

What does it mean for FZKML OS to be independent? What may this repository
depend on, and which repository owns which part? What may any document,
release note or result here claim?

## Decision

**Decision:** FZKML OS is a research operating system, developed in this
repository (FZKML/fzkml-os), separately from FZKML/fzkml. It is built to show
three outcomes, each evidenced separately:

1. a machine that boots;
2. a native node that verifies;
3. a distributed system that recovers correctly.

"Independent" means **runtime independence**, as defined in D1. Development
tools are not dependencies of the result. Firmware and other code on the boot
path are dependencies, and are recorded. Nothing here claims production
security, formal verification or hardware compatibility without retained
evidence. A QEMU result is never reported as a hardware result.

The parts of the decision follow.

### D1. Runtime independence

A result is **independent** when, on a named machine:

1. the machine powers on with its documented firmware;
2. the firmware loads an FZKML image (UEFI or the FZKML BIOS loader; ADR 0004);
3. the loader transfers control to the FZKML kernel;
4. the acceptance workload runs on the FZKML kernel's own memory management,
   scheduling, IPC and device services (ADR 0002); and
5. **the build machine is disconnected before the run starts:** no network
   link to it, no debugger, no shared storage.

Independence is shown only by **physical evidence**: a record of kind
`physical` (ADR 0005) from a machine described in `docs/hardware/`, with the
operator and the procedure. A QEMU run can show that the software behaves as
designed under QEMU. It cannot show independence, because QEMU runs on a host
operating system.

Independence does not mean that no third party is trusted. CPU microcode,
platform firmware, management controllers and device firmware stay on the
boot and workload paths. ADR 0002 inventories them, and the dependency ledger
records them (`compliance/dependencies.toml`, KOS-009).

### D2. Development tools versus recorded dependencies

| Category | Examples | Status |
|---|---|---|
| **Development tools**, permitted on the build host | Linux build host or CI runner; rustc, cargo and LLVM; QEMU, OVMF and SeaBIOS; the Python reference oracles from FZKML/fzkml; cargo-deny; image-building scripts | Pinned and recorded in the ledger, because they shape what is built. They are **not** present when an independent result runs. A Linux or Python dependency of the build is not a runtime dependency of the result. |
| **Recorded runtime dependencies**, present on the target machine | CPU microcode; UEFI or BIOS firmware, including SMM and option ROMs; management controllers (ME/CSME, PSP, BMC); NIC and storage-controller firmware; later, model assets | Recorded with vendor, version or revision, and hash where one can be taken, for every physical result. They are part of the trusted computing base (ADR 0002). |
| **Not permitted at runtime** | A host operating system (Linux, Windows, macOS) underneath or beside the kernel; a hypervisor that the result depends on; calls back to the build host; UEFI runtime services, unless an ADR permits them | A result that needs any of these is not independent, and is not reported as such. |

**Self-hosting is not part of this definition.** Building Rust, Python or the
OS on FZKML OS itself is a later product decision (D5).

### D3. Repository boundary

| FZKML/fzkml owns | This repository (FZKML/fzkml-os) owns |
|---|---|
| Protocol specifications and the numeric contract | Loaders (UEFI and BIOS) and the boot protocol (BootInfo, ADR 0003) |
| The independent Python reference implementations (FZKML/fzkml ADR-001) | The kernel |
| Test vectors and fixtures, including pilot-a1 | Drivers and the hardware abstraction |
| The hosted federated runtime on Linux, macOS and Windows: FZKML/fzkml ADR-003, and the OS-01…OS-36 issues under OS-26 (FZKML/fzkml#214) | User-space services (init, storage, network, crypto, verifier, model runtime) |
| Its own toolchain pin (Rust 1.85.1) and lockfile | Bootable images, OS evidence records, its own toolchain pin (ADR 0005, docs/TOOLCHAIN.md), workspace and lockfile |

**Dependencies run one way.** This repository consumes portable code and
fixtures from FZKML/fzkml at a **pinned commit**, verified by digest
(KOS-012, [#13](https://github.com/FZKML/fzkml-os/issues/13)).
FZKML/fzkml never depends on this repository, and nothing here changes its
lockfile, lint policy or CI. When this repository needs a change upstream,
such as extracting the verifier into a portable `no_std` crate (KOS-313,
KOS-314), the change is proposed and reviewed in FZKML/fzkml under that
repository's own rules. This repository then moves its pin.

The Python oracles stay in FZKML/fzkml. They remain independent of the Rust
code they check, and native results are compared against their vectors.

**IDs.** Issues here use the `KOS-` prefix, so they never collide with
FZKML/fzkml's `OS-` plan. KOS-014
([#15](https://github.com/FZKML/fzkml-os/issues/15)) keeps the registry. The
statements above about FZKML/fzkml describe its `main` branch at commit
`780e723eda17f0198998748f124d0825c4a1d0cd`, which is when it was audited.
KOS-012 re-checks them when the pin is set.

### D4. Claims charter

The research-only status of FZKML/fzkml carries over to this repository.

**Every claim is classified** as one of:

| Class | Meaning | Allowed wording |
|---|---|---|
| **Proposed** | Designed or planned; no code | "is planned", "is designed to" |
| **Observed in source** | Code exists and was read; not run to show this | "is implemented", never "works" |
| **Executed with evidence** | A run produced an evidence record retained under ADR 0005 | "was shown on <machine or QEMU version>, record <id>" |
| **Unknown** | Not checked | "unknown"; never omitted |

**Claims that need specific evidence:**

| Claim | Needs | Never shown by |
|---|---|---|
| "Boots on <machine>" | A physical record from that machine, with its firmware revision | A QEMU run; a different board of the same family |
| "Runs independently" | D1 in full, including the disconnected build host | Any emulator run |
| "Isolated" | The G2 tests, naming the TCB, including DMA-capable drivers until IOMMU isolation is evidenced (ADR 0002) | Rust's memory safety; the design; seL4's proofs |
| "Verifies the pilot-a1 manifest" | G3: the existing manifest, accepted and mutation-rejected by the native verifier, compared with the reference outcome | Unit tests of verifier functions |
| "Durable", "recovers" | G4 and G6 records under the named fault model | A clean shutdown |
| "Secure", "secure boot", "measured boot", "attested" | Each is a separate claim with its own verifier and evidence (ADR 0014) | Each other; memory safety |
| "Formally verified" | A machine-checked proof of the named property of this code | Anything in this repository today |
| "Supports <hardware>" | A support-tier entry backed by records (KOS-015, [#16](https://github.com/FZKML/fzkml-os/issues/16)) | Driver code compiling; one successful boot |

A **QEMU result is never reported as a hardware result,** and an emulator
record and a physical record are never merged into one claim (ADR 0005).
A **test stub result is never reported as a kernel result.**

Every release note, README section and PR description follows this charter.
A reviewer who finds a claim without its evidence asks for the claim to be
removed or reworded. Producing the evidence afterwards does not fix the
claim as written.

### D5. Deferred product decisions

These are **out of scope** until an explicit product decision, recorded in
its own issue, brings them in. Until then, no work in this repository is
planned around them, and no claim mentions them as coming:

| Area | Decided in |
|---|---|
| Self-hosting: building Rust, Python or the OS on FZKML OS | KOS-714 ([#110](https://github.com/FZKML/fzkml-os/issues/110)) |
| POSIX compatibility layer | KOS-714 |
| Accelerators (GPU, NPU) | KOS-714 |
| Wi-Fi | KOS-714 |
| USB | KOS-714 |
| Framebuffer terminal beyond the boot console, compositor, desktop, FZKML Studio | KOS-713 ([#109](https://github.com/FZKML/fzkml-os/issues/109)) |

The first physical target is **single-core, headless and CPU-only** until the
boot (G1) and verifier (G3) gates pass. ARM64 and RISC-V ports (KOS-711,
KOS-712) are planned, but only for QEMU.

### D6. What closes the scope gate

G0 (KOS-001, [#2](https://github.com/FZKML/fzkml-os/issues/2)) closes when:

- this ADR is approved;
- ADRs 0002–0004 are approved;
- the workspace builds in CI on the pinned toolchain (KOS-004, KOS-010);
- pilot-a1 fixtures are imported and verified by digest (KOS-012); and
- the reference machine, its owner and its capture method are named
  (KOS-003).

FZKML/fzkml must be unchanged by all of it.

## Unresolved decisions

Each has a recommended default that applies until the owner decides
otherwise.

| # | Decision | Recommended default | Owner | Evidence needed | Needed by |
|---|---|---|---|---|---|
| U1 | Who is the independent reviewer? | None appointed. Every record says "reviewed by author and maintainer only". Unsafe-code changes need a second person (docs/UNSAFE-POLICY.md), so U1 is needed for the first unsafe change after KOS-008 lands | Maintainer | A named person who has not written the code under review | First change to the unsafe inventory; at the latest G2 |
| U2 | Which reference x86-64 machine? | A board with serial output, inspectable firmware settings, documented storage and Ethernet controllers, and a repeatable power-cut fixture | Maintainer, KOS-003 ([#4](https://github.com/FZKML/fzkml-os/issues/4)) | Board record with PCI IDs and firmware revision | G1 on hardware (KOS-111) |
| U3 | Physical BIOS boot if the reference board has no CSM | Track it separately on a second, older board; G1 on QEMU/SeaBIOS is not delayed by it | Maintainer | Board record for the second machine | KOS-112 |
| U4 | Which device firmware may be redistributed in images? | None, until each blob's licence is checked and recorded in the ledger | Maintainer | Licence per blob in `compliance/dependencies.toml` | First driver that needs a blob |
| U5 | Pinned FZKML/fzkml revision | The audited commit `780e723e…`, moved only by a reviewed PR | Maintainer, KOS-012 | Fixture digests that match | G0 |
| U6 | Upstream verifier extraction | Proposed upstream as a `no_std` + `alloc` crate under FZKML/fzkml's rules; this repository does not fork it | FZKML/fzkml maintainer, KOS-313 ([#56](https://github.com/FZKML/fzkml-os/issues/56)) | Agreed plan on an upstream issue | Before KOS-314; G3 |
| U7 | Support tiers | Tier 1: reference board and QEMU/OVMF and SeaBIOS at pinned versions. Everything else is unsupported | Maintainer, KOS-015 ([#16](https://github.com/FZKML/fzkml-os/issues/16)) | Test matrix | G1 |
| U8 | Licence of this repository | Apache-2.0, matching FZKML/fzkml (already in `LICENSE`) | Maintainer | — | G0 |
| U9 | Are images or binaries published as releases? | No releases before G6. CI artifacts are labelled untrusted and kept for 14 days | Maintainer | Signed-release process (KOS-702) | G6 |
| U10 | Calendar commitments | None. Estimates in issues are unvalidated person-day ranges, not dates, until reviewer capacity and board access are known | Maintainer | Measured effort from G0–G1 | After G1 |

## Alternatives considered

| Alternative | Why not |
|---|---|
| **A nested workspace inside FZKML/fzkml** | It would put a `no_std` kernel, unsafe code, a different toolchain pin (1.100.1 versus 1.85.1) and QEMU CI into a repository whose workspace forbids unsafe code and whose CI is tuned to the hosted runtime. It would also invite one-way dependencies to turn into two-way ones. A separate repository keeps both lockfiles and lint policies intact. |
| **"Independent" meaning no third-party code at all** | Not achievable on x86-64. Microcode, firmware and management controllers cannot be removed. The honest definition is one that records them (D1, D2). |
| **Counting QEMU runs as independence** | QEMU depends on a host OS, and its devices are models. It is kept as the main development and CI vehicle, but its results are labelled as emulator results. |
| **Requiring self-hosting for independence** | It adds a compiler, Python and a build system to the target long before the verifier runs. Deferred to KOS-714. |

## Failure path

If the maintainer rejects the separate-repository boundary (D3), work from
KOS-004 onward stops. The plan is redone as a nested workspace in
FZKML/fzkml, as KOS-002 specifies. What has already merged here would move:

- the workspace skeleton (KOS-004);
- build CI (KOS-010);
- the QEMU harness (KOS-011);
- the unsafe policy (KOS-008) and the dependency ledger (KOS-009), once
  merged.

Approval of this ADR therefore also accepts that existing work.

## Consequences

- Every ADR and gate issue links here. A claim in any of them is read against
  D4.
- `docs/hardware/` (KOS-003) and the dependency ledger (KOS-009) become
  required inputs to any physical result.
- Changes needed in FZKML/fzkml are slower, because they go through that
  repository's review. The pin makes that delay explicit, not hidden.
- Out-of-scope requests (D5) are answered by pointing to KOS-713 or KOS-714,
  not by starting work.
