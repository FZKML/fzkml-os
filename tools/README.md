# tools

Host-side tools.

- `qemu/`: `fzkml-qemu`, the QEMU harness (KOS-011). It boots an image under
  pinned QEMU and firmware, captures serial and writes an evidence record
  (`schemas/evidence-v1.json`, `docs/adr/0005-testing-and-evidence.md`).
  `pins.json` holds the pinned QEMU, OVMF and SeaBIOS versions and firmware
  digests.
- `ci/`: the scripts the CI workflows run: `os-build.sh` (KOS-010) and
  `os-qemu.sh` (KOS-011). Both run the same way locally. `classify.py`
  picks the lanes a pull request needs from the paths merging it changes;
  `.github/workflows/ci.yml` runs them and reports one `ci-summary` check.
  Unknown paths, conflicts and changes to CI itself run every lane. Its lane
  contract says how this branch runs each lane (called, planned or
  separate); `--check-contract` holds it to the workflow files, and
  `ci-summary` fails a selected called lane that is missing, failed,
  cancelled or skipped, and names every selected planned lane as a gap.
- `fixtures/`: import, verification and hosted baseline for the pilot-a1
  fixtures (KOS-012); see `fixtures/pilot-a1/README.md`.
  `compare_baseline.py` compares a fresh hosted baseline with the stored one
  by meaning (timing ignored; result, counts, tests, commit and toolchain
  must match).
- `porting/`: `verifier-matrix.sh` regenerates the command outputs behind
  `docs/porting/verifier-matrix.md` (KOS-013), and `verifier-probe/` is the
  no_std dependency probe it builds. The probe is its own workspace, not a
  member of this one.

- CI maintenance: `governance.sh`, `os-fixtures.sh`, and
  `test-matrix.sh`, with the offline checks `governance-negative.sh`,
  `dco-negative.sh`, `fixtures-negative.sh`, and `baseline-negative.sh`.
  `ci/LANES.md` describes the result contract, the scheduled jobs, and
  the default-branch requirements.

Planned: image builder (KOS-105).
