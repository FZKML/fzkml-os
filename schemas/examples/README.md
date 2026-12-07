# Evidence record samples

Real records, kept as schema examples. `cargo test -p fzkml-qemu` validates
every `*.json` here against `../evidence-v1.json`.

| File | What it is |
|---|---|
| `emulator-ovmf-efi-stub-pass.json` | `tools/ci/os-qemu.sh` case `ovmf-efi-stub-pass`, run locally on Ubuntu 24.04 at commit c16ce61 with a clean tree. Payload: the EFI test stub, not a kernel. |
| `emulator-ovmf-efi-stub-pass.serial.log` | The serial log that record's `serial.sha256` names. It includes OVMF's own console output before the stub's lines. |

These samples show what a record looks like. They are not gate evidence:
gate evidence lives under `evidence/` (docs/adr/0005-testing-and-evidence.md).
Paths in `command` are those of the machine that produced the run.
