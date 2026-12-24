# `verifyd`: where it stands (KOS-315, KOS-316)

The service that checks contribution envelopes, and the comparison of its verdicts
with the hosted verifier's. **Neither work item is complete:** the verifier itself is
not merged upstream and has not had its owner's review, so there is no SHA to pin, and
the service is not part of any image.

## What exists

| Part | Where | State |
|---|---|---|
| Protocol, buffers, client | `crates/fzkml-verifyd` | Host tests, and a boot test with a stub (`tests/README.md`) |
| Lending memory, reading an input file | `crates/fzkml-runtime/src/memory.rs` | Unsafe code: needs the signed review |
| Grants for both | `crates/fzkml-supervise`, `services/init` | Host tests and the same boot test |
| The service with the real verifier | `tools/porting/verifyd-probe` | A probe outside the workspace, built against a checkout |
| Native against hosted | `tools/conformance/verify_vectors.py` | Run by hand, see below. No CI job yet: it needs the pin |

## Who may do what

- The service owns every buffer and takes it back before it reads it (ADR 0008,
  "Sharing memory with a client"). For that the manifest gives it `process create`,
  `space control`, and `grant` on its endpoint. A client needs `space control`.
- It reads the profile, the round and the public keys from a read-only region that
  `init` fills from the initramfs. It holds no secret, and no other service's
  capability.
- At most four clients, one buffer of 17 pages each, paid for by the service.
- A client that writes too late faults. One that dies, or never comes back, keeps the
  service from nothing; its buffer is taken back when its badge asks again.
- **A verdict is not an admission.** The service remembers nothing. Whoever uses a
  verdict must also refuse an expired credential and a serial that was used before.
- One known limit: a service could defeat `take_back` for itself by copying the
  capability in the `own` slot of a loan to another process. Nothing in
  `fzkml-verifyd` does.

## Emulator result, 2026-12-24

    tools/conformance/verify_vectors.py --upstream <FZKML/fzkml at ade445a>

Upstream `ade445a44abdf3fd08cc16236a754270117d0234` is the head of
[FZKML/fzkml#409](https://github.com/FZKML/fzkml/pull/409), **unmerged**. This is not the
OS's pinned baseline, whose results stay in [verifier-matrix.md](verifier-matrix.md).

- 214 envelopes: the eight of upstream's manifest, six around the limits, and 200
  damaged at random (seed 59). They have 15 different outcomes.
- The result, code and SHA-256 of the whole output, is the hosted `fzkml-verify`'s for
  all 214, under OVMF and under SeaBIOS.
- The eight have the codes upstream's manifest expects.
- With one space more in the native output, the comparison fails, as it should.

| Bound | Measured | Available |
|---|---|---|
| Heap, at most | 201,984 bytes | 4 MiB |
| Stack of the first thread, at most | 29,504 bytes | 64 KiB |

QEMU without hardware acceleration; about 55 ms for `positive-001` in emulated time,
which says nothing about a real CPU. **There are no measurements on hardware.** Both
verifiers are the same source built twice, so this shows that the port changes no
verdict. It is no independent verification.

## What the service needs before it can be merged

1. The upstream owner's review of #409, its merge, and the SHA pinned here.
2. An answer on licences: `curve25519-dalek`, `ed25519-dalek` and `subtle` are
   BSD-3-Clause, which `deny.toml` does not allow. That is the maintainer's decision.
3. One version of each dependency in the lockfile. Exact pins on both sides conflict
   for `serde`, `serde_json` and `sha2` ([matrix](verifier-matrix.md)). `serde` 1.0.229
   is yanked: Cargo refuses it unless a lockfile already names it, which is why the
   probe starts from upstream's.
4. `--cfg curve25519_dalek_backend="serial"` for `x86_64-unknown-none`. Without it the
   crate compiles AVX2 code, on which rustc 1.100.1 crashes for this target. The CPU
   would refuse it anyway in a process without vector state. Upstream's
   `docs/PORTABLE-VERIFIER.md` documents the setting.
5. The signed review of the unsafe code in `fzkml-runtime`.

Then `tools/porting/verifyd-probe/src/main.rs` becomes `services/verifyd`, and
`os-conformance.yml` runs the comparison at the pin.
