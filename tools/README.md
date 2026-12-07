# tools

Host-side tools.

- `qemu/`: `fzkml-qemu`, the QEMU harness (KOS-011). It boots an image under
  pinned QEMU and firmware, captures serial and writes an evidence record
  (`schemas/evidence-v1.json`, `docs/adr/0005-testing-and-evidence.md`).
  `pins.json` holds the pinned QEMU, OVMF and SeaBIOS versions and firmware
  digests.
- `ci/`: the scripts the CI workflows run: `os-build.sh` (KOS-010) and
  `os-qemu.sh` (KOS-011). Both run the same way locally.

Planned: image builder (KOS-105).
