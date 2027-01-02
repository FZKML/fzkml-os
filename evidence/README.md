# Evidence records

Retained evidence for gates (ADR 0005). One folder per run, holding the
record (`record.json`, `schemas/evidence-v1.json`) and the logs it names:

| Path | Records |
|---|---|
| `emulator/<gate-or-row>/<run>/` | QEMU runs (`record_kind: emulator`) |
| `physical/<gate-or-row>/<run>/` | Runs on a machine listed in `docs/hardware/` (`record_kind: physical`) |
| `lab/<machine>/r<revision>/machine/` | What was read from a lab machine (`schemas/lab-machine-v1.json`), with its raw files |
| `lab/<machine>/r<revision>/<series>/` | One series of runs on it (`schemas/lab-session-v1.json`), with every log. Checked by `tools/hardware/records.py check-all`; fills no matrix cell |

`tools/matrix/test_matrix.py` reads every record under `emulator/` and `physical/` to generate
`docs/hardware/test-matrix.md`. A record is refused if it sits in the wrong
folder for its kind, or if its serial log is missing or does not match the
size and SHA-256 the record names. A record fills a matrix cell only if its
payload is the kernel and its `name` is the row ID (or starts with the row ID
and a hyphen, for reruns).

Cold boots on a lab machine are kept **once as evidence**: as a session under
`lab/`. Gate checklists read it there through `tools/hardware/gate_records.py`,
which judges every log again. A `record.json` under `physical/` fills a cell of
the test matrix and nothing else; it is no evidence for a gate by itself.

Conventions for physical records: `firmware.name` is `uefi` or
`legacy-bios` (the boot path used), and `firmware.version` is the board's
firmware revision. Physical logs are reviewed before they are committed.

Kept so far:

- [`emulator/g1/`](emulator/g1/README.md): gate G1, dual boot under QEMU
  (KOS-113). Prepared, not signed.

There is no physical record yet. Stub runs are harness evidence, not gate
evidence.
