# ADR 0011: Networking and the channel between nodes

Status: proposed (KOS-501, [#76](https://github.com/FZKML/fzkml-os/issues/76)).
Decision owner: maintainer. Approval: pending, except for the kind of channel:
the maintainer chose a Noise handshake over the nodes' own keys on 2026-12-23.

Required review: the maintainer, and a cryptographic reviewer for "The channel"
if one is appointed. None has been
([ADR 0001](0001-scope-and-independence.md), U1), so until then the channel is
**unreviewed research code** and is described that way.

Related records: the trusted computing base, [ADR 0002](0002-microkernel-and-tcb.md);
capabilities, [ADR 0007](0007-capabilities.md); IPC and entropy,
[ADR 0008](0008-process-and-ipc-abi.md); the network driver's interface,
[ADR 0009](0009-drivers-and-hal.md).

This ADR is the test oracle for `netd`, KOS-504
([#79](https://github.com/FZKML/fzkml-os/issues/79)), and for the transport,
KOS-505 ([#80](https://github.com/FZKML/fzkml-os/issues/80)).

## Question

Which process handles packets, and what can it damage if an attacker takes it
over? How do two machines know that they talk to each other, and what does that
say about the roles running on them? What still works without a network?

## Decision

1. **`netd` is an ordinary service.** It runs the IP stack (`smoltcp`) in ring 3
   and holds a driver's endpoint, its clients' endpoints and nothing else. It is
   trusted for delivery only: it can drop, delay, repeat or change traffic, as
   the network can.
2. **A socket is a capability.** Without one, a process has no network. There
   are no ambient addresses or ports.
3. **A separate service, `linkd`, runs the secure channel.** Plain text never
   reaches `netd`, and `linkd` never holds the node's private key.
4. **The channel is `Noise_IK_25519_ChaChaPoly_SHA256`,** between nodes that
   were given each other's public keys beforehand.
5. **The channel proves which node, never which role.** The receiver has a list
   of the roles each node may speak for, and checks it.
6. **There is no resumption.** After any failure the nodes make a new session,
   and the application repeats its request.
7. **The machine boots and does all local work without a network.**

## Who holds what

```mermaid
flowchart LR
    D["network driver"] <-->|"frames"| N["netd"]
    N <-->|"TCP bytes, all encrypted"| L["linkd"]
    L <-->|"Diffie-Hellman with the node key"| I["identity"]
    L <-->|"messages, with the peer's node"| R["roles"]
```

| Process | Holds | If it is taken over |
|---|---|---|
| Network driver | Its device (ADR 0009) | Sees and changes frames, as the network can. **Without an IOMMU it can also write anywhere in memory** (ADR 0009) |
| `netd` | The driver's endpoint, one endpoint it serves | Sees addresses, sizes and times. Can stop all traffic. Cannot read or forge messages between nodes |
| `linkd` | Sockets for the listed peers only, a handle for the node key, the peer list | Can read, forge and misattribute all messages between nodes while it runs. Cannot copy the node key |
| `identity` (KOS-409) | The node's private key | Everything the node key stands for |
| A role | An endpoint of `linkd` for the peers it may reach | What that role may do (ADR 0012) |

`linkd` is in the TCB of every statement about messages between nodes. `netd`
and the driver are not, subject to the IOMMU sentence above.

## Sockets as capabilities

- `netd` creates an endpoint, and its supervisor hands out badged copies. The
  badge selects an entry in `netd`'s policy: which protocol, which remote
  addresses and ports, which local port, and how many sockets.
- **The default is deny,** in both directions. A client may listen only on a port
  its entry names. Packets for any other port are dropped.
- Opening a socket returns a capability for that socket. Closing it, or the end of
  the client, frees it.
- Bytes move through a shared memory region for each socket, with notifications.
  One message holds at most 512 bytes of data (ADR 0008), which is too little
  for a stream.
- **Everything is bounded:** sockets for each client, sockets in total, bytes in
  each direction, half-open connections. A full buffer makes the sender wait.
  One client cannot use up another's share.

The first policy entries: `linkd` may listen on one TCP port and connect to the
listed peers. No other service has a socket in G5.

## Two separate identities

| | Who a local process is | Who a remote node is |
|---|---|---|
| Shown by | The capability it holds: the kernel delivers its badge | A session made with the node's key |
| Decided by | The service manifest (KOS-310) | The peer list |
| Says | "This is the recipient process on this machine" | "This is node B" |
| Does not say | Anything about another machine | Which process on node B sent a message |

**From node to role.** Upstream's roles already sign a `hello` with their own
keys. It was made for sockets in a private directory on one machine, and its
module says that several hosts are out of scope. Its signature covers the
profile, relation, keys, epoch, run, role and operation. It holds **nothing
fresh and does not name the receiver**. Between machines, a node that receives a
role's `hello` could therefore send the same bytes to another node and pass that
check.

So the receiver checks both:

1. The peer list names the roles that each node may speak for. `linkd` gives the
   receiving role the node's name with every message, and a `hello` for a role
   the node may not speak for is refused.
2. The role's own signature, unchanged, as upstream does.

This stops one node from using another's `hello`, and needs no upstream change.
It does not protect two roles on the **same** node from each other; the kernel
does that, by capability. Signing a value that belongs to the session into the
`hello` would be stronger. That changes an upstream protocol, so it is proposed
there and not decided here (N2).

## The channel

### Why Noise and not TLS

| | Noise, fixed pattern | TLS 1.3, both sides authenticated |
|---|---|---|
| Identity | A bare public key in a list | A certificate, or raw public keys where the library supports them |
| Parsing before the peer is known | A fixed-size first message | Handshake messages, extensions, usually X.509 |
| Clock | Not needed | Needed to check certificate validity |
| Choices to negotiate | None: one suite, one version | Versions, suites, groups |
| Outside review and tools | **Much less.** No standard packet analysis, few implementations | **Much more** |
| Changing the suite | A new protocol name on both nodes | Built in |

The weak side of Noise here is review. That is recorded, not argued away.

### Pattern

`IK`: the side that opens the connection knows the other's public key and sends
its own, encrypted, in the first message.

```text
<- s
...
-> e, es, s, ss
<- e, ee, se
```

| Pattern | Why, or why not |
|---|---|
| **`IK`** | Two messages. The accepting node learns who is calling from the first one, and refuses strangers without answering |
| `KK` | Also two messages, but the accepting node must know who is calling before it can read the first message. That takes a hint in plain text |
| `XX` | Three messages. Hides the caller's identity better, but the accepting node must answer strangers before it learns who they are |

What follows from `IK`, and the rule for each:

- **The first message can be replayed,** and someone who has stolen the accepting
  node's key can forge it. Handshake messages therefore carry **no data**, and the
  accepting node passes nothing on until it has received one valid record in the new
  session. A replayer cannot make one.
- **If the accepting node's key is stolen later,** recorded first messages show who
  called. They do not reveal what was said. The peers are a fixed list whose
  addresses are visible anyway, so this is accepted.
- **A stolen node key** lets the thief be that node until the others remove it.
  Earlier sessions stay secret, because each one also used keys that were erased.

**Suite:** X25519, ChaCha20-Poly1305 and SHA-256. Upstream's packet encryption
already uses the first two and SHA-256, so nothing new has to be trusted. None of
them needs AES instructions or vector registers, which services do not have
(ADR 0008).

**Prologue:** `fzkml-node-v1`, then the public key of the accepting node. Both sides
must have the same bytes. A change to anything in this section changes the name.

### Records

A TCP stream carries records: a two-byte big-endian length, then one Noise message
of at most 65,535 bytes. The first byte of the plain text is the kind:

| Kind | Meaning |
|---|---|
| 0 | Part of a message, more follows |
| 1 | Last or only part of a message |
| 2 | Close: the sender will send nothing more |

- **An upstream frame can be 65,536 bytes, more than one record holds** (65,518
  bytes after the 16-byte tag and the kind). Splitting is therefore part of the
  format from the start. A message is at most 65,536 bytes and is refused as soon
  as its parts exceed that.
- The length is checked before memory is used, and every session has one buffer
  of fixed size.
- An unknown kind, an empty record, a length of zero or a failed check ends the
  session.

### Replay, order and truncation

Each direction counts its records, and the count is the cipher's nonce. It is not
sent. A repeated, missing, changed or reordered record fails its check, and **the
session ends at the first failure**. There is no window of accepted numbers: TCP
already delivers in order, so a gap is an attack or a defect.

TCP's own end of stream is not authenticated. A session that ends without a record
of kind 2 was **cut off**, and the receiver is told so. An unfinished message is
discarded.

### Limits

| Limit | Default | Why |
|---|---|---|
| Life of a session | 1 hour or 1 GiB in one direction, then a new handshake | Bounds what one stolen session key reveals |
| Handshake must finish within | 10 s | Frees what an attacker holds |
| Unfinished handshakes | 4 in total | Each costs memory and key operations |
| Sessions with one peer | 1; a new, confirmed one replaces the old | A node that restarts must not be locked out by its old session |
| Silence | A session without traffic for 120 s is closed | Upstream's own timeout for a connection |

The numbers are starting points, to be measured in KOS-505. That limits exist and
are enforced is part of the decision.

### Failure and reconnection

- **A new connection is a new session.** Nothing carries over, there is no ticket
  and no early data.
- **Delivery is unknown after a break,** as after a driver restart (ADR 0009). The
  sender repeats the request. For reserving, finishing and delivering a packet,
  upstream returns the stored result when the same request comes again, and refuses
  different content. ADR 0012 has to check every other operation before it is
  repeated.
- `linkd` waits longer after each failed attempt, up to 30 s, and never gives up.
- Which of two nodes connects is written in the peer list, so they never do it at
  the same time.

### Keys and trust

- **One key, one purpose.** The node key is an X25519 key used only for this
  handshake. It is not a role's signing key and not a recipient's packet key.
- It is generated on the node by `identity`, once entropy is `Ready` (ADR 0008),
  and never leaves it. `linkd` asks for Diffie-Hellman with a peer's public key.
  Without entropy, no key and no session: `linkd` reports it and waits.
- **The peer list** has for each peer: a name, the public key, address and port,
  which side connects, and the roles it may speak for. It is installed with the
  system's configuration. An operator compares key fingerprints over another path;
  nothing is trusted on first use.
- **Removing a peer** from the list ends its session and refuses new ones. There is
  no central revocation: every node's list has to change.
- **Replacing a node key:** the list may hold two keys for a peer, so that the others
  can learn the new one before the old one is removed.
- Finding peers automatically is out of scope.

## Without a network

- No service needs `netd` in order to start. `init` starts it like any other.
- No network card, no link and no address are normal states that `netd` reports.
  They are not failures and do not use up a restart budget.
- A role that needs another node gets "unavailable" and tries again. Verification,
  storage and rounds with all roles on one machine go on.

## Libraries

Built for `x86_64-unknown-none` with Rust 1.100.1 on 2026-12-23, to see what is
possible. Nothing was run on this system, and this ADR admits no dependency: KOS-504 and KOS-505
do that under `docs/DEPENDENCY-POLICY.md`.

| Crate | Builds | To note |
|---|---|---|
| `smoltcp` 0.14.0 | Yes, 8 crates | Forbids unsafe code by default (`deny`). **Its licence, 0BSD, is not on the allow-list** in `deny.toml` |
| `snow` 0.10.3 | Yes, with its three primitives only | States that it has had no formal audit. Uses `curve25519-dalek` 5 and `sha2` 0.11, while the verifier uses 4 and 0.10; two versions need a reviewed exception |
| `clatter` 2.3.0 | Yes, with its three primitives only | States that it has had no formal audit. Uses the same major versions as the verifier |

**`curve25519-dalek` and `subtle` are under BSD-3-Clause, which is not on the
allow-list either.** The verifier needs them too, so that decision comes with
KOS-315 at the latest.

`snow` was also run on a Linux host with this pattern and suite, to check what this
ADR says about them. The handshake messages are 96 and 48 bytes long. A replayed
first message **is accepted** and names the original caller; records of the old
session are refused in the new one. A repeated, skipped or changed record, a wrong
prologue and a wrong accepting node are refused. A record takes 65,519 bytes and no
more, the kind included. This is no evidence about our own code.

Writing the handshake ourselves over the primitives is possible, since the pattern
is fixed. It would replace little-reviewed code with code nobody else has reviewed.

## Tests this decides

KOS-505 has to show, between two machines in QEMU:

1. Listed peers connect; an unlisted key, a wrong key and a wrong prologue do not.
2. A replayed first message creates nothing that a role can see.
3. Records that are repeated, dropped, swapped, changed in any byte or cut off end
   the session, and nothing after the fault is delivered.
4. A `hello` for a role that the node may not speak for is refused, although its
   signature is valid.
5. A message of 65,536 bytes arrives; one of 65,537 is refused.
6. After either side restarts, a new session forms within the limits above.
7. The handshake matches published Noise test vectors for this pattern and suite.
8. Handshake and record parsers are fuzzed.

KOS-504 has to show that `netd` refuses a client without a policy entry, that a
client over its limits does not slow another one down to a stop, and that every
local service runs without a network card.

## What may be claimed

**Afterwards:** "Messages between listed nodes are encrypted and authenticated by
node, in research code without independent review."

**Never from this alone:** that a node runs the software it should (that takes
measured boot, KOS-705); that roles on one machine are independent parties; that
the time, size or existence of traffic is hidden; or that service continues when an
attacker controls the network.

## Alternatives not chosen

| Alternative | Why not |
|---|---|
| TLS 1.3 with certificates | See the table above. It would need a certificate parser, an issuer and a clock for a handful of fixed peers |
| The channel inside `netd` | The process that parses hostile packets would also hold the plain text |
| The channel as a library in each role | Every role would need sockets and a node key handle, and each would have to get the peer list right |
| Own datagrams over UDP | Loss, order and congestion would become our problem, and the replay window with them |
| WireGuard | Protects IP packets, not messages from a node, and adds a second IP layer |
| Encrypting only the payload, as upstream does for packets | Hides the content but not who sends what kind of message, and authenticates no node |

## Open questions

Each has a recommended default, which applies unless the named owner decides
otherwise.

| # | Question | Recommended default | Owner | Needed before |
|---|---|---|---|---|
| N1 | Is `IK` the right pattern, with the rules above? | Yes. `XX` if a reviewer finds the caller's identity worth hiding | Cryptographic reviewer if appointed, else the maintainer | KOS-505 |
| N2 | Should upstream's `hello` be bound to the session? | Propose it upstream for the first protocol version that spans hosts. Until then, the list of roles for each node | Upstream runtime owner, maintainer | G5 |
| N3 | `snow` or `clatter`? | `clatter` if it passes review of its source, because it shares the verifier's versions; otherwise `snow` | Session C, maintainer approves | KOS-505 |
| N4 | Allow the 0BSD and BSD-3-Clause licences? | Yes, both are permissive | Maintainer | KOS-315 (BSD-3-Clause), KOS-504 (0BSD) |
| N5 | An added secret key for each pair of peers, against a future quantum computer? | Not in v1. It changes the protocol name, so it can come later | Maintainer | — |

## Consequences

- KOS-409 has to offer Diffie-Hellman with a stored key, not only signatures.
- KOS-504 needs shared memory (KOS-307) as well as endpoints.
- KOS-310's manifest cannot yet give a service a capability that another service
  created. `netd`'s clients need that, or `init` has to create the endpoint, as it
  does for shared objects today.
- ADR 0012 (KOS-506) decides how roles use `linkd` and which of their operations are
  safe to repeat.

## What this ADR does not decide

- How roles map to processes, and the messages between them (ADR 0012).
- Where the peer list is stored and who signs it (KOS-409, ADR 0014).
- Routing, firewalling for others, IPv6 privacy addresses, or a public service.
