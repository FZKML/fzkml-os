# Physical power cuts during commits

Procedure for KOS-411 ([#73](https://github.com/FZKML/fzkml-os/issues/73)) on
`ref-x86_64-01`: cut the power many times while the storage service commits, and
check after each start that every acknowledged transaction is there, whole, once
and in order.

**Nothing on this page has been done, and it cannot be yet.** It needs the
storage service (#70), a physical disk driver (#67), the simulated cuts (#72), a
measured board (#4) and a test program that does not exist. The tool and its
judge exist and are tested with an invented board.

**This erases a disk and switches mains power.** It needs the maintainer's
authorization for the campaign, in a comment on #73. An agent or a CI job never
runs it.

## 1. What it shows, and what it does not

- It tests this disk, at this firmware revision and cache setting, with this
  power supply. Another disk may lie about flushes.
- It cannot choose the exact moment at the disk. The supply holds up for some
  milliseconds after the outlet opens, and longer when the load is small. The
  tool records how long the board still sent (`silent_ms`).
- No violation in 300 cuts means, with 95 % confidence, that fewer than 1 % of
  such cuts cause one. It does not mean that none does.
- The simulated cuts of #72 cover states that are rare on a real disk. The two
  results are reported apart and never added up.

## 2. Equipment and safety

- [ ] **A switched outlet made for mains loads:** a rack PDU or a metered,
      remotely switched outlet with a certification mark for the country of use,
      rated for at least twice the board's supply current. No bare relay board, no
      opened power supply, no home-made mains wiring.
- [ ] It is on a circuit with a residual-current device and a breaker. Only the
      board's supply is plugged into the switched outlet.
- [ ] The capture host is on another outlet and stays on.
- [ ] **The power supply's own switch and cables are not touched** during a
      campaign. To reach the board, stop the campaign, pull the plug, and wait a
      minute.
- [ ] The outlet, the supply and the board stand open to the air, on a surface that
      does not burn, away from paper. A smoke detector works in the room.
- [ ] Someone who knows where to cut the circuit is in the building for the whole
      campaign, and at the bench for the first 20 cuts.
- [ ] The off time is that of the machine record. Supplies draw a large current
      when they start; a short off time wears them and the outlet.
- [ ] **One disk only,** the one labelled `FZKML TEST: WILL BE ERASED`. No other
      disk is connected, not even unpowered.

**Stop at once** for smell, smoke, noise, heat, a tripped breaker, a start that
does not become ready, or a disk whose health report gets worse. The tool stops by
itself when a start does not become ready. A stopped campaign is kept and reported.

## 3. Before the first cut

- [ ] The machine record qualifies (`records.py check --qualify`), and ten cold
      boots passed on this firmware path.
- [ ] The disk's write cache setting is in the machine record. **Test with the
      setting the service will run with.** If that is `write back`, a result with
      `write through` says nothing about it.
- [ ] The disk's health report, read from a Linux live USB
      (`smartctl -x`, or `nvme smart-log`), serial number removed: `before.txt`.
- [ ] Two images from `main`, each digest from `os-repro`: the **control**, whose
      store acknowledges before it flushes, and the image under test.
- [ ] Two plans. The number of cuts and every moment are fixed now:

```bash
python3 tools/hardware/power_cuts.py plan --cycles 50 --seed "control 1" --out control-plan.json
```

```bash
python3 tools/hardware/power_cuts.py plan --cycles 300 --seed "store 1" --out store-plan.json
```

- [ ] Both SHA-256 lines are in a comment on #73, with the disk, the cache setting
      and the images. The maintainer answers with the authorization.

A campaign is not extended, shortened or repeated until it passes. A second one is
a new plan and a new comment, and the first one is reported with it.

## 4. The two campaigns

The control comes first. If the cuts do not catch a bug that is known to be there,
a clean result later says nothing.

```bash
python3 tools/hardware/power_cuts.py run --plan control-plan.json --port /dev/ttyUSB0 --out control --off-seconds N --on "COMMAND" --off "COMMAND" --authorized-by NAME --erases DISK
```

The two commands switch the outlet and return when it has switched. Try them first
with a lamp. The tool asks for the disk's name before it starts, then runs alone:
off, wait, on, wait for `ready`, cut at the planned moment. After the last cut it
starts the machine once more to read the disk.

At 300 cuts and about two minutes each, the second campaign takes about ten hours.
It may run over several days only if the tool keeps running; it does not resume.

- [ ] Health report again: `after.txt`, serial number removed.

## 5. What the test program prints

This is a proposal to KOS-408, to be settled there. One line each, on the serial
port:

| Line | Meaning |
|---|---|
| `cut-test: prefix COUNT SHA256` | The oldest COUNT transactions, as the SHA-256 of `KEY SHA256\n` for each. Keeps a start short when there are thousands |
| `cut-test: found KEY SHA256` | Each later transaction in the store, oldest first, with the digest of what it holds |
| `cut-test: ready` | Recovery is over and the list is complete |
| `cut-test: begin KEY SHA256` | Before each commit. **The program waits until this line has left the port before it writes** |
| `cut-test: point NAME` | A fault point passed, K1 to K6 (ADR 0010) |
| `cut-test: ack KEY` | The commit returned success |

Keys are never used twice. An acknowledgement that the power cut off on the wire
does not count, so the check can miss a loss there but never invents one.

## 6. Judging

```bash
python3 tools/hardware/power_cuts.py record store --machine machine.json --digests digests.txt --purpose store --firmware uefi --disk DISK
```

Fill in what is empty, the same for `control`, and check both:

```bash
python3 tools/hardware/power_cuts.py check store/power-cut.json --machine machine.json --control control/power-cut.json --qualify
```

The check judges every log again. It refuses a record that says anything else
([`lab-power-cut-v1.json`](../../schemas/lab-power-cut-v1.json)). It qualifies only
with every planned cut present and on time, at least 300 cuts, at least half of them
during a commit, no violation, and a control that caught its bug.

- [ ] Every violation is analysed in `statement`: which transaction, which fault
      point, what the disk held. The disk is not written again before a copy is made.
- [ ] The number of cuts, violations and stops goes into a comment on #73, also when
      it is not zero.
- [ ] The folder is reviewed for serial numbers, then committed under
      `evidence/lab/ref-x86_64-01/r<revision>/`, one folder for each campaign. CI
      judges them again.
