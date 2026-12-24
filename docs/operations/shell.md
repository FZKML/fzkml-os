# The operator's shell: specification

For KOS-707 ([#103](https://github.com/FZKML/fzkml-os/issues/103)). **A proposal, and
nothing is implemented.** It needs KOS-510
([#85](https://github.com/FZKML/fzkml-os/issues/85)) first. The commands follow upstream's
runbook `docs/RUNBOOK-PILOT-A1.md` as it is at `a45808f`.

## What it may do

The shell is a service. It has the grants `etc/services` gives it and no others: a serial
device, and `send` on the endpoints of the services below, each with the shell's badge.
**There is no administrator and no way to become one.** A command the shell has no
capability for does not exist in it.

Each service decides what the shell's badge may ask for. The shell checks nothing on
anyone's behalf: a shell that was taken over can do what an operator can do, and no more.

**Whoever has the serial line is the operator.** There is no login in v1. That is a fact
about the machine's room, and it is said in the first line the shell prints (O1).

## Never, by any command

- Show, copy or export a private key, a share, or a private field of a record.
- Change the ledger other than by upstream's operations.
- Lower the floor of ADR 0014, or start an image or a package whose signature is not good.
- Repeat an operation that was refused with a check left out. There is no `--force`.

## Input

One line of at most 256 bytes of printable ASCII, words separated by single spaces. No
variables, no quoting, no pipes, no scripts. Anything else is answered with `usage` and
nothing is done. The parser takes bytes from outside, so it gets a fuzz target.

## Output

Each answer is lines of `key=value`, then one last line:

| Last line | Means | Upstream's exit status |
|---|---|---|
| `ok` | Done, and durable where that applies | 0 |
| `refused code=CODE` | A service refused, with upstream's code where the rule is upstream's | 3 |
| `usage` | Not a command | 2 |
| `unknown` | The service ended before it answered. The operation may have happened: look, then repeat it | — |

**The last one matters.** After a lost answer nobody knows what happened, and the shell
says so. Most of upstream's operations can be repeated safely. **`rotate` cannot:**
repeated, it rotates again. So here it names the key it replaces, as `rotate EPOCH`, and
the authority refuses it if that key is not the current one any more.

A command that cannot be undone asks for the first eight digits of the ID it is about:
`cancel`, `revoke`, `forget` and `package remove`.

## Commands and the runbook

| Command | Asks | Runbook |
|---|---|---|
| `services` | `init`: each service, its run, restarts left | — |
| `log [CURSOR]` | `diag`: public records | 10 |
| `identity` | The identity service: public keys and epochs | 9 |
| `status [RUN]` | The authority | 3 |
| `events RUN` | The authority. The chain is checked before anything is printed | 3 |
| `start` | The authority, with the manifest the image or a package brought | 2 |
| `cancel RUN` | The authority | 7 |
| `resume RUN` | The authority | 6 |
| `forget ROUND` | Each recipient | 7 |
| `revoke SERIAL` | The authority | 9 |
| `revocations` | The authority. Printed, as `export-revocations` writes it | 9 |
| `rotate EPOCH` | The authority | 9 |
| `checkpoint` | The authority. Printed, so that it can be kept elsewhere | 8 |
| `receipt RELEASE` | The authority: the receipt, as numbered lines of hex with its SHA-256 | 11 |
| `update status`, `update start` | The update service | — |
| `package list`, `package remove NAME` | The package manager | — |

**Not in v1, and why:**

- `backup` and `restore`: the store is not SQLite here (ADR 0010), and there is no format
  in common yet. A ledger does not fit through a serial line either.
- `setup` and `enroll`: they make keys for several roles in one place. On this system
  each role's keys are made where they are used.
- Withdrawing an export bundle (section 13): the bundles are made elsewhere, from the
  receipt.
- Starting and stopping roles by hand: `init` does it.

So **an operator cannot complete all of the runbook here.** The acceptance test of #103
speaks of "the steps that apply to a node". This table is the proposal for which those are
(O2).

## Tests

1. A transcript under QEMU, from the first line to a receipt, compared with a committed one.
2. For each command, one refusal with its code.
3. The service killed after the request and before the answer: `unknown`, then the same
   command again gives the first result.
4. A shell without the grant for a service: its commands are refused, and nothing else changes.
5. A canary in every private field: it is in no transcript.

## Open questions

| ID | Question | Recommended default | Owner |
|---|---|---|---|
| O1 | Is a login needed on the serial line? | Not in v1. Whoever is there can also take the disk | Maintainer |
| O2 | Which steps of the runbook apply to a node? | The table above | Maintainer, upstream runtime owner |
| O3 | Is `rotate` left to one operator? | Yes, as upstream | Maintainer |
