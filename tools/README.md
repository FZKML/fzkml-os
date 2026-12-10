# tools

Host-side tools.

- `qemu/`: `fzkml-qemu`, the QEMU harness (KOS-011). It boots an image under
  pinned QEMU and firmware, captures serial and writes an evidence record
  (`schemas/evidence-v1.json`, `docs/adr/0005-testing-and-evidence.md`).
  `pins.json` holds the pinned QEMU, OVMF and SeaBIOS versions and firmware
  digests.
- `unsafe-audit/`: `fzkml-unsafe-audit` (KOS-008). It checks the unsafe-code
  policy and writes `unsafe-inventory.txt` (`docs/UNSAFE-POLICY.md`).
- `ci/`: the scripts the CI workflows run: `os-build.sh` (KOS-010),
  `os-qemu.sh` (KOS-011), and `unsafe-negative.sh` and `unsafe-review-gate.sh`
  (KOS-008). All but the review gate run the same way locally. `classify.py`
  picks the lanes a pull request needs from the paths merging it changes;
  `.github/workflows/ci.yml` runs them and reports one `ci-summary` check.
  Unknown paths, conflicts and changes to CI itself run every lane. Its lane
  contract says how this branch runs each lane (called, planned or
  separate); `--check-contract` holds it to the workflow files, and
  `ci-summary` fails a selected called lane that is missing, failed,
  cancelled or skipped, and names every selected planned lane as a gap.
- `fixtures/`: import, verification and hosted baseline for the pilot-a1
  fixtures (KOS-012); see `fixtures/pilot-a1/README.md`. Also
  `boot_info_vectors.py`, which writes and checks the BootInfo v1 golden
  fixtures in `crates/fzkml-boot-info/tests/vectors/` (KOS-101), by hand
  from ADR 0003's offsets.
- `porting/`: `verifier-matrix.sh` regenerates the command outputs behind
  `docs/porting/verifier-matrix.md` (KOS-013), and `verifier-probe/` is the
  no_std dependency probe it builds. The probe is its own workspace, not a
  member of this one.

Planned: image builder (KOS-105).
