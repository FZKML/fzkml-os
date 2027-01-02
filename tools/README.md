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
  `unsafe-review-gate.sh` and `unsafe-review-test.sh` (KOS-008), `os-deps.sh`,
  `deps-negative.sh` and `deps-tool-negative.sh` (KOS-009), `os-fuzz.sh`
  and `fuzz-negative.sh` (KOS-102) and `os-image.sh` (KOS-105). All but the
  review gate run the same way locally. `unsafe-signoff.sh PR [BASE_BRANCH]` (or `main [PATH...]`, for unsafe code already on main) is the maintainer's signed
  sign-off of a PR's unsafe change (`docs/UNSAFE-POLICY.md`). `classify.py`
  picks the lanes a pull request needs from the paths merging it changes;
  `.github/workflows/ci.yml` runs them and reports one `ci-summary` check.
  Unknown paths, conflicts and changes to CI itself run every lane. Its lane
  contract says how this branch runs each lane (called, planned or separate);
  `--check-contract` holds it to the workflow files, and `ci-summary` fails a
  selected called lane that is missing, failed, cancelled or skipped, and
  names every selected planned lane as a gap. Every lane is `called` today, so
  `ci-summary` judges all of them, `os-kernel` included; `os-deps` and
  `os-unsafe` run on every change. `bootinfo_diff.py` compares
  the BootInfo of the two boot paths and fails on a difference ADR 0003 does
  not expect (KOS-110). It also checks each path's memory map, with no
  tolerance, against the map the firmware reported.
- `fixtures/`: `boot_info_vectors.py` writes and checks the BootInfo v1
  golden fixtures in `crates/fzkml-boot-info/tests/vectors/` (KOS-101), by
  hand from ADR 0003's offsets. `elf_corpus.py` does the same for the
  `fzkml-elf` corpus in `crates/fzkml-elf/tests/corpus/` (KOS-102).
  `pci_snapshot.py` records PCI configuration space and QEMU's own device
  list for the `fzkml-pci` tests (KOS-403).
- `qtest/`: host tests that drive QEMU's device models through its qtest
  socket, with a CPU that only halts and no kernel (KOS-403). They run in
  `os-qemu`; locally, `cargo test -p fzkml-qtest -- --ignored`.
- `crashdisk/`: a disk for QEMU, over NBD, that logs every write and flush and
  builds what a power cut could leave behind at any point (KOS-410). The
  model and its limits are in `src/lib.rs`. `src/ledger.rs` judges a
  transactional store on those disks, whatever its format: lost, incomplete,
  corrupt, repeated or invented transactions, and failed recovery, also when
  the power goes again during recovery. `src/standin.rs` is a small store
  with switchable bugs that tests the judge; it is not the OS's store.
- `hardware/`: `collect-machine-record.sh` reads a machine's identity and
  devices from a Linux live USB (KOS-003). `cold_boots.py` captures a series
  of cold boots from a serial port and passes it only if every boot reached
  the end with the right kernel digest (KOS-111, KOS-112;
  `docs/hardware/lab-checklist.md`). `records.py` writes the machine and
  session records (`schemas/lab-*-v1.json`) and refuses one that its files do
  not support.
- `fixtures/pilot-a1/`: import, verification and hosted baseline for the
  pilot-a1 fixtures (KOS-012); see `fixtures/pilot-a1/README.md`.
  `compare_baseline.py` compares a fresh hosted baseline with the stored one
  by meaning (timing ignored; result, counts, tests, commit and toolchain
  must match).
- `ci/damage_image.py`: writes the damaged disk images `os-qemu.sh` expects
  the loaders to refuse (KOS-104, KOS-106). `ci/bios_hook.py` writes images
  whose boot sector answers `INT 15h` for the firmware, so the BIOS loader
  meets memory maps SeaBIOS never reports.
- `ci/fuzz-seeded.sh`, `ci/fuzz-corpus.sh` and `ci/inventory-diff.sh`: the
  daily `os-security` run (KOS-710, `docs/FUZZING.md`).
- `conformance/`: `pilot_gate.py` (KOS-316) says whether a native and a hosted
  verifier may be compared for gate G3, and compares their result lines with each
  other and with upstream's pilot-a1 manifest. `g3-pins.json` holds the approved
  verifier commit. There is none yet, so it refuses every build. It runs no
  verifier; `os-fixtures.sh` runs its tests.
- `porting/`: `verifier-matrix.sh` regenerates the command outputs behind
  `docs/porting/verifier-matrix.md` (KOS-013), and `verifier-probe/` is the
  no_std dependency probe it builds. The probe is its own workspace, not a
  member of this one.
- `ci/os-repro.sh`: builds the kernel, loaders and disk image without host
  paths or times in them, and compares two such builds (KOS-704,
  `docs/REPRODUCIBLE-BUILDS.md`).
- CI maintenance: `governance.sh`, `os-fixtures.sh`, and `test-matrix.sh`,
  with the offline checks `governance-negative.sh`, `dco-negative.sh`,
  `fixtures-negative.sh`, and `baseline-negative.sh`. `ci/LANES.md` describes
  the result contract, the scheduled jobs, and the default-branch
  requirements.
