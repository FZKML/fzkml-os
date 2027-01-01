# ADR 0005: Testing and evidence

Status: proposed (KOS-011). Decision owner: maintainer.

Scope and claims: [ADR 0001](0001-scope-and-independence.md). This ADR
says how evidence is kept; ADR 0001 D4 says which claims need which evidence.

## Question

When does work in this repository count as done, and what has to be kept to
show it?

## Decision

**A gate closes on a reproducible execution test with retained evidence on
`main`.** Documentation, a green compile or a passing host unit test does not
close a gate. A gate issue closes when:

1. the run that shows the claimed behaviour produced an evidence record;
2. the record and its logs are on `main` or attached to a CI run on `main`;
3. the record validates against `schemas/evidence-v1.json`; and
4. a second person can repeat the run from the instructions in the gate issue.

**Emulator results and physical results are separate claims.** A QEMU run
shows behaviour on that QEMU version, machine type and firmware build, and on
nothing else. It is never reported as hardware support. The two kinds of
record share one schema but are stored apart:

| Kind | Where retained evidence lives | Required identity |
|---|---|---|
| `emulator` | `evidence/emulator/<gate>/` or a CI artifact | QEMU version, machine type, CPUs, memory, accelerator, exact command line |
| `physical` | `evidence/physical/<gate>/` | machine ID from `docs/hardware/`, vendor, model, firmware revision, operator, procedure |

**A test stub is not a kernel result.** Every record says whether its payload
was the kernel or a test stub. Stub records only show that the harness
works.

## The evidence record

`schemas/evidence-v1.json` defines one JSON record per run. It holds:

- **Inputs:** the source revision, whether the working tree was clean, and
  every input by role and SHA-256 (kernel, loader with version, disk image,
  EFI application, initramfs).
- **Firmware:** its identity, with the SHA-256 of each file and whether the
  emulator and firmware matched the pin file.
- **Machine:** the emulated machine configuration and command line, or the
  physical machine's identity and procedure.
- **Observations:** the serial log's path, size and SHA-256; the exit
  (debug-exit value, process exit code, timeout, duration); the test results
  and panic status parsed from serial; and the host environment.
- **Screenshots** (schema 1.1.0, optional): display captures the harness
  took, each with its path, format, SHA-256 and the serial line after which
  it was taken (`fzkml-qemu run --display std-vga --screenshot-on LINE`). A
  run asked for a screenshot that ends without one is recorded as `error`.
- **Entropy** (schema 1.2.0, optional): the state of the kernel's entropy and
  its sources, from the kernel's last `fzkml-entropy:` line. In the test
  configuration of KOS-311 the state is `TestDeterministic`.
- **Outcomes:** the outcome and the expected outcome, each one of `pass`,
  `fail`, `timeout` or `error`.

The schema rejects a `pass` record that also reports a panic or a timeout. It
rejects a `physical` record without machine identity or with an emulator
command line.

The harness writes the serial log, the firmware debug log (port 0x402) and
QEMU's own output next to each record. Logs from emulator runs of public test
images are public. Physical-run logs are reviewed before they are committed.

## Conventions a payload follows

| Channel | Convention |
|---|---|
| Result | Write one byte to `isa-debug-exit` at I/O port 0xf4: **0x10 pass**, **0x11 fail**. QEMU exits with `(value << 1) \| 1`, so 33 or 35. Value 0 is never used, because exit code 1 is also QEMU's own error code. Only values below 0x80 can be decoded. |
| Test result | A serial line `fzkml-test: <name> pass` or `fzkml-test: <name> fail`. Names are lowercase `[a-z0-9._-]`. |
| Panic | A serial line `fzkml-panic: <message>`. Any panic turns a run into `fail`. |
| Serial | COM1 (0x3f8). Firmware writes to the same port; markers may appear anywhere in a line. |

The outcome is computed, not reported by the payload:

| Observation | Outcome |
|---|---|
| Timeout reached | `timeout` |
| Exit 0x10, no panic, no failing test | `pass` |
| Exit 0x10 with a panic or failing test, or exit 0x11 | `fail` |
| Any other exit | `error` |

`fzkml-qemu run` exits 0 only when the outcome equals the expected outcome,
so negative tests (expected `fail` or `timeout`) are first-class.

## Pinned emulator and firmware

`tools/qemu/pins.json` names the QEMU package and version line, and the OVMF
and SeaBIOS packages with the SHA-256 of each firmware file. CI installs those
exact package versions. The harness refuses to run when the emulator or a
firmware file differs, unless `--allow-unpinned` is passed, and the record then
says `pinned: false`.

Ubuntu removes superseded package versions from its archive when it ships
updates. When that happens the CI install step fails. This is deliberate: the
pin is updated by a PR that regenerates the file with
`cargo run -p fzkml-qemu -- print-pins` on the CI image and states what
changed. Evidence for a gate is never produced on an unpinned emulator.

## Consequences

- Every later gate (G1–G6) names its evidence records in its issue.
- CI uploads records as untrusted artifacts. A record becomes retained
  evidence when it is committed under `evidence/` with the gate's PR, or when
  it comes from a CI run on `main`.
- The harness, the schema and this ADR are versioned together. A change of
  meaning needs a new schema version, and old records stay interpretable
  under the version they name.
- **Amendment (KOS-108):** schema 1.1.0 adds the optional `screenshots`
  array and nothing else. The harness writes 1.1.0; 1.0.0 records stay
  valid, because they have no `screenshots`.
- **Amendment (KOS-311):** schema 1.2.0 adds the optional `entropy` object
  and nothing else. The harness writes 1.2.0; older records stay valid.
