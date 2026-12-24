# A round over several machines

Procedure for KOS-511 ([#86](https://github.com/FZKML/fzkml-os/issues/86)): run
the federated round of KOS-510 over at least three independently booted nodes,
with faults in the network, and compare it with the round on one machine.

**No node runs a round yet.** That needs the network service, the secure channel,
the roles and the single-node round (#79, #80, #85). What exists is the machinery
around it: booting the nodes, the faults, one timeline, and the check of the
record. It is tested with small programs in place of nodes, and QEMU machines boot
in it.

## What the nodes are

| | QEMU, first | With the reference board, later |
|---|---|---|
| A node | One QEMU process with its own disk, card, MAC address, UUID and serial port | The board, in addition to at least two QEMU nodes |
| Boots | From a CI image on `main`; every run starts from the same bytes | As in the [lab checklist](hardware/lab-checklist.md), from a cold start |
| Network | The switch in `tools/multinode/cluster.py`, a Unix socket for each node. No way to the host or the internet | Needs the board's driver (#78), and a port of the switch on a network card of its own. **Not written:** it waits for the measured board |

Three QEMU nodes on one computer are three machines to the software in them. They
are **not** three independent parties: whoever runs that computer sees all of them.
The record names the host of each node, so nobody can overlook this.

## Identity

- A node's identity is its **node key**: made on the node, never copied, and known
  to the others from their peer lists (ADR 0011, proposed). The MAC address and UUID
  only tell machines apart in the logs.
- Each role, each private key and each private input belongs to exactly one node.
  The record lists them **by name; never write a key or an input into it.**
- The switch drops a frame that carries another node's address, and notes it.

## Running it

1. Take `tools/multinode/nodes.example.json`. Give each node its `disk`, an image
   built from `main` whose digest is that of the `os-repro` run. Spread the roles.
   Use both boot paths.
2. Run every scenario, each in a new folder, with a seed written down beforehand:

```bash
python3 tools/multinode/cluster.py run nodes.json --scenario loss --seed "round 1" --out round/loss
```

| Scenario | What happens | What is expected |
|---|---|---|
| `baseline` | Nothing | The outcome of the single-node round |
| `loss` | 1 frame in 10 is lost | The same outcome |
| `duplicates` | 1 frame in 5 arrives twice | The same outcome, nothing counted twice |
| `reordering` | 1 frame in 5 comes 40 ms late | The same outcome |
| `dropped-recipient` | The recipient's link is down for some seconds | The same outcome once it is back |
| `authority-restart` | The authority's power is cut after a chosen line and it starts again | The same outcome; what it had released stays released once |
| `stale-epoch` | A node speaks for an old epoch. **The image has to do this;** the network cannot, since the channel is encrypted | Refused with the upstream code |

The faults depend only on the seed, the sender and the frame's number. The traffic
does not repeat exactly, so neither do the frames that are hit. The captures and the
timeline say what happened.

## One clock

The nodes' own clocks are not compared and not trusted. `cluster.py` writes every
serial line, fault, start and stop of all nodes to `timeline.jsonl` with the time of
one clock, its own. Two lines from different nodes can be up to a few milliseconds
out of order, because each comes through its own serial port. Order that matters must
be shown by the messages, not by these times.

With a board in the round, its serial port goes to the same computer that runs the
switch, so there is still one clock.

## What the nodes print

A proposal to KOS-510, one line each:

| Line | Meaning |
|---|---|
| `round: node NAME key HEX` | The node's public key, at every start |
| `round: outcome SHA256` | The digest of the canonical outcome |
| `round: rejected MUTATION CODE` | For each of the five mutations of KOS-510 |
| a line with a role, its time and its peak memory | Copied whole into `measurements` |
| `round: done` | This node has finished |

## Verifying the receipts

Each scenario exports a receipt. It is verified on a computer that ran no node and
built no image, and that got only the receipt files:

1. On that computer, build `fzkml-verify` from the upstream commit pinned in
   `fixtures/pilot-a1/PIN`, with upstream's locked dependencies.
2. Copy the receipts there. Compare each SHA-256 with the round's folder.
3. Disconnect it from the network, then for each receipt:

```bash
python3 tools/multinode/rounds.py verify receipt.json --verifier ./fzkml-verify --out loss.verified
```

4. It prints the digests and the exit code for the record. Exit code 0 is the only
   success.
5. **Check that the verifier can say no:** change one byte in a copy of a receipt, and
   verify that. It must fail. Keep that output too.

## The record

[`multi-node-round-v1.json`](../schemas/multi-node-round-v1.json) holds the nodes,
who held which role, key and input, the baseline, every file of every scenario, the
receipt results and the measurements. Then:

```bash
python3 tools/multinode/rounds.py check round/round.json --qualify
```

It refuses a record that its files do not support. It qualifies only if

- there are at least three nodes with different keys, and every role is on one of them;
- all scenarios are there and their faults really happened;
- outcomes and rejections equal the baseline's in every one;
- every receipt was verified on a host that ran no node;
- there are measurements for every role.

It cannot see whether two QEMU nodes shared a secret behind its back, or whether the
independent host was really independent. The operator's name on the record answers for
that.
