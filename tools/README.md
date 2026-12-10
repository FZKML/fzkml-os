# tools

Host-side tools.

- `qemu/`: `fzkml-qemu`, the QEMU harness (KOS-011). It boots an image under
  pinned QEMU and firmware, captures serial and writes an evidence record
  (`schemas/evidence-v1.json`, `docs/adr/0005-testing-and-evidence.md`).
  `pins.json` holds the pinned QEMU, OVMF and SeaBIOS versions and firmware
  digests.
- `unsafe-audit/`: `fzkml-unsafe-audit` (KOS-008). It checks the unsafe-code
  policy and writes `unsafe-inventory.txt` (`docs/UNSAFE-POLICY.md`).
- `mkimage/`: `fzkml-mkimage` (KOS-105). It writes the GPT disk image with
  the FAT32 ESP and BIOS boot partition that both boot paths use
  (ADR 0004), deterministically, with a manifest.
- `deps-ledger/`: `fzkml-deps-ledger` (KOS-009). It writes and checks the
  dependency ledger in `compliance/` (`docs/DEPENDENCY-POLICY.md`).
- `ci/`: the scripts the CI workflows run, among them `os-build.sh`
  (KOS-010), `os-qemu.sh` (KOS-011), `unsafe-negative.sh`,
  `unsafe-review-gate.sh` and `unsafe-review-test.sh` (KOS-008), `os-deps.sh`
  and `deps-negative.sh` (KOS-009), `os-fuzz.sh` (KOS-102) and `os-image.sh`
  (KOS-105). All but the review gate run the same way locally. `classify.py`
  picks the lanes a pull request needs from the paths merging it changes;
  `.github/workflows/ci.yml` runs them and reports one `ci-summary` check.
  Unknown paths, conflicts and changes to CI itself run every lane.
- `fixtures/`: `boot_info_vectors.py` writes and checks the BootInfo v1
  golden fixtures in `crates/fzkml-boot-info/tests/vectors/` (KOS-101), by
  hand from ADR 0003's offsets. `elf_corpus.py` does the same for the
  `fzkml-elf` corpus in `crates/fzkml-elf/tests/corpus/` (KOS-102).
- `fixtures/pilot-a1/`: import, verification and hosted baseline for the
  pilot-a1 fixtures (KOS-012); see `fixtures/pilot-a1/README.md`.
- `porting/`: `verifier-matrix.sh` regenerates the command outputs behind
  `docs/porting/verifier-matrix.md` (KOS-013), and `verifier-probe/` is the
  no_std dependency probe it builds. The probe is its own workspace, not a
  member of this one.

