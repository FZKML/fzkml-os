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
  Unknown paths, conflicts and changes to CI itself run every lane. The
  maintenance scripts (`governance.sh`, `os-fixtures.sh`, `test-matrix.sh`)
  and their offline negative cases (`governance-negative.sh`,
  `dco-negative.sh`, `fixtures-negative.sh`, `baseline-negative.sh`) report
  results by the contract in `LANES.md`, which also lists the scheduled jobs
  and what the default branch must hold for them to run.
- `fixtures/`: import, verification and hosted baseline for the pilot-a1
  fixtures (KOS-012); see `fixtures/pilot-a1/README.md`.
  `compare_baseline.py` compares a fresh hosted baseline with the stored one
  by meaning (timing ignored; result, counts, tests, commit and toolchain
  must match).
- `porting/`: `verifier-matrix.sh` regenerates the command outputs behind
  `docs/porting/verifier-matrix.md` (KOS-013), and `verifier-probe/` is the
  no_std dependency probe it builds. The probe is its own workspace, not a
  member of this one.

Planned: image builder (KOS-105).
