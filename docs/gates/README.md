# Gate checklists

A gate is a claim that a person signs after someone else has reproduced it.
[`governance/gates.toml`](../../governance/gates.toml) holds what each gate
needs: prerequisites, tools, environments, expected results, negative tests
and evidence files. This prints what is still missing:

```bash
gh api 'repos/FZKML/fzkml-os/issues?state=all&per_page=100' --paginate --slurp > /tmp/issues.json
```

```bash
python3 -I tools/governance/gates.py status --issues /tmp/issues.json
```

Add a gate's name (`status G2`) for one gate. `roots` in place of `status`
prints, for every open issue, what blocks it at the root. All three commands
refuse an export that lacks a registered issue or a prerequisite: what is not
in it would look like something that blocks nothing.

| Gate | Issue | Reproduce with | Today |
|---|---|---|---|
| G1 dual boot | [#30](https://github.com/FZKML/fzkml-os/issues/30) | `tools/ci/g1.sh`; ten cold boots per path on the board | emulator evidence prepared in #170; nothing physical |
| [G2 isolation](G2.md) | [#55](https://github.com/FZKML/fzkml-os/issues/55) | `tools/ci/g2.sh` | script ready; the code it runs is not on `main` |
| G3 native verifier | [#61](https://github.com/FZKML/fzkml-os/issues/61) | `tools/ci/g3.sh`, to be written with #59 | waits for the portable verifier upstream |
| G4 durable node | [#74](https://github.com/FZKML/fzkml-os/issues/74) | `tools/ci/g4.sh`, to be written with #72 | waits for G3 and storage |
| G5 distributed round | [#87](https://github.com/FZKML/fzkml-os/issues/87) | `tools/ci/g5.sh`, to be written with #86 | waits for G4 and the network |
| Native inference | [#95](https://github.com/FZKML/fzkml-os/issues/95) | `tools/ci/ai-gate.sh`, to be written with #93 | the model is chosen after G3 |
| G6 operable release | [#105](https://github.com/FZKML/fzkml-os/issues/105) | `tools/ci/g6.sh`, to be written with #99; `tools/ci/os-repro.sh` | waits for G5 |

## Rules

- **Emulator and physical results are never added together** (ADR 0005). Each
  has its own folder, and a gate that asks for both closes on both.
- **The second person** runs the commands from a clean clone, on a machine of
  their own, and writes what they got into the sign-off table themselves.
- **The independent reviewer** is a named person who has not written the code
  under review (ADR 0001, U1). From G2 on a gate cannot close without one. A
  review by an AI model is not one, and neither is the maintainer's own. The
  independent security review of G6 (#105) is something else: the release can
  go without it, and its notes then say so.
- **An assistant prepares evidence.** It fills in no name and signs nothing.
- **A failed run** is kept and reported on the gate's issue, and the gate
  stays open.

## Evidence folder of a gate

`evidence/emulator/<gate>/`, and `evidence/physical/<gate>/` for the board.
The `README.md` states the limits first, then the commands and the expected
result, and ends with this table, left empty until people fill it in:

```markdown
## Sign-off

| Role | Name | Date | Kernel digest obtained | Result |
|---|---|---|---|---|
| Second person, reproduction | | | | |
| Independent reviewer | | | | |
| Maintainer, gate signature | | | | |
```
