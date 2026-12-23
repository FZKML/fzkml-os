# ADR 0007: Capability security model

Status: accepted (KOS-301, [#44](https://github.com/FZKML/fzkml-os/issues/44)).
Decision owner: maintainer. Approval: given by the maintainer merging the pull
request that set this line.

Review: maintainer approval. No independent reviewer has been appointed
([ADR 0001](0001-scope-and-independence.md), U1). This ADR has been reviewed
only by its author and the maintainer.

Related records:

- scope and claims: [ADR 0001](0001-scope-and-independence.md). An
  isolation claim built on this model is read against ADR 0001 D4;
- the kernel/user split and the TCB: [ADR 0002](0002-microkernel-and-tcb.md).
  ADR 0002 puts capabilities in the kernel ("per-process capability tables,
  transfer, derivation with reduced rights, revocation") and leaves their
  model to this ADR. It also leaves one of its open questions here: who
  allocates memory for kernel objects (answered under "Resource accounting");
- memory management: ADR 0006 (KOS-201, [#32](https://github.com/FZKML/fzkml-os/issues/32)),
  for frames, the kernel heap, W^X and the user address range;
- the syscall numbers, register convention, error-code values and message
  layout that carry this model: ADR 0008 (KOS-302,
  [#45](https://github.com/FZKML/fzkml-os/issues/45));
- device authority in detail (which MMIO, ports and IRQs, DMA and the IOMMU):
  ADR 0009 (KOS-401, [#63](https://github.com/FZKML/fzkml-os/issues/63)).

**This ADR is the test oracle for:**

- capability tables and kernel objects, KOS-305 ([#48](https://github.com/FZKML/fzkml-os/issues/48)).
  Its property tests and Kani proofs check the invariants listed under
  "Invariants";
- capability transfer in IPC, KOS-306 ([#49](https://github.com/FZKML/fzkml-os/issues/49));
- shared-memory revocation, KOS-307 ([#50](https://github.com/FZKML/fzkml-os/issues/50));
- authority distribution by `init`, KOS-310 ([#53](https://github.com/FZKML/fzkml-os/issues/53));
- the "unauthorised endpoint" and "kernel page" cases of gate G2, KOS-312
  ([#55](https://github.com/FZKML/fzkml-os/issues/55)).

Where an implementation and this document disagree, the implementation is
wrong, or this document is amended first.

## Question

What can a user-space process name, and what may it do with what it names?
Which objects does the kernel protect, how is authority over them passed on,
narrowed and taken back, and exactly what does "taken back" promise? Which
checks belong to the kernel, and which to the services built on top of it?

## Decision

**Decision:** all authority over kernel objects is held as **capabilities**
in **per-process capability tables**, and nothing else confers authority.

- A process names an object only by the index of a **slot** in its own
  capability table. There are no global object IDs, process IDs or names in
  the kernel ABI.
- A capability is an object reference plus a **rights mask**, plus a
  **badge** (endpoints and notifications) or a **window** (range objects).
  Rights, badges and windows can only be narrowed or fixed, never widened.
- Capabilities are passed on by **copy**, **mint** and **move**, inside one
  table, into a child's table by its creator, or inside an IPC message.
  Every copy and mint records the new capability as a child of its source in
  a **derivation tree**.
- **Revoke** deletes every descendant of a capability, in every table, and
  undoes every mapping, binding and enabled port range made through them,
  **before the call returns**. "Revocation guarantees" states the exact
  promise and its limits.
- **No ambient authority.** A new process holds exactly the capabilities its
  creator placed in its table. The few operations that need no capability
  are listed, and none of them touches another process or object.
- **The kernel enforces access, not policy.** It checks that a slot holds a
  capability of the right type with the right rights, within quota. What a
  client may ask a service to do is that service's policy, keyed on the
  badge the kernel delivers.

The parts follow.

## Context

- ADR 0002 requires a kernel that mediates all authority, so that a
  compromised service "can use the capabilities it holds and nothing else".
  This ADR makes "the capabilities it holds" precise.
- Gate G2 (KOS-312) must show that IPC to an endpoint without a capability
  fails, and that a faulting program is restarted while its peer survives.
  KOS-307 must show that after revocation every mapping of a shared region
  faults. Both need a revocation that is complete and synchronous.
- ADR 0002 keeps physical-memory allocation in the kernel, with quotas,
  instead of seL4's user-managed untyped memory. Object creation therefore
  needs an authority of its own (the `CREATE` right on a process), not a
  retype of untyped memory.
- The model is borrowed in shape from seL4: endpoints, notifications,
  badges, derivation trees and revocation (ADR 0002, "seL4 as a reference").
  **None of seL4's assurance transfers.** In particular, seL4's proofs of
  authority confinement say nothing about this kernel.
- Single core first (ADR 0002). Every guarantee below is stated so that it
  still holds on SMP (KOS-211). Where SMP needs extra work to keep it, the
  work is named.

## Terms

| Term | Meaning |
|---|---|
| **Object** | Something the kernel implements and protects: one of the types in "Kernel objects" |
| **Capability** | An unforgeable reference to one object, with a rights mask and a badge or window. It exists only inside a capability table, which only the kernel writes |
| **Slot** | One entry of a capability table: empty, or holding one capability. Named by a `u32` index |
| **Original** | The capability created together with its object. Every other capability to that object descends from it |
| **Derivation tree** | The parent/child relation between capabilities, created by copy and mint. Move keeps a capability's place in it |
| **Descendant** | A child, a child's child and so on. A capability is not its own descendant |
| **Charged process** | The process whose quota pays for an object. Fixed at creation; never changes |
| **Holder** | The process whose table contains the slot |

## Kernel objects

KOS-301 lists eight object types. This ADR adds two, **Process** and
**KernelLog**, because the model cannot be stated without them: a process
is what owns a capability table and a quota, and KOS-309 requires logging
"over a console capability, not ambient output". Accepting the additions is
open question C1.

| Code | Type | What it is | Created by | Badge or window | Destroyed when |
|---|---|---|---|---|---|
| 1 | `Process` | A capability table, a quota, one address space, its threads and the endpoint its faults are reported to | A holder of `CREATE` on another process, or the kernel for `init` | — | Its original is deleted, or its charged process (its creator) is destroyed. Exit or kill tears it down earlier and leaves it dead, holding only its exit status (ADR 0008) |
| 2 | `AddressSpace` | One set of user page tables (ADR 0006 sets the user range). In v0, exactly one per process, created with it | Created with its process | — | With its process |
| 3 | `Thread` | A schedulable thread of one process, with its registers, kernel stack, priority and IPC buffer | A holder of `CREATE` on the process the thread will belong to | — | Its original is deleted, or its process is destroyed |
| 4 | `Endpoint` | A rendezvous point for synchronous call, send, receive and reply. It holds no messages, only queues of blocked threads | A holder of `CREATE` on a process | Badge | Its original is deleted, or its charged process is destroyed |
| 5 | `Notification` | A 64-bit word of pending signals, for asynchronous events and device interrupts | A holder of `CREATE` on a process | Badge | As for `Endpoint` |
| 6 | `MemoryRegion` | A fixed number of zeroed frames of ordinary memory, mappable into one or more address spaces. A DMA buffer is a `MemoryRegion` with the `dma` attribute (ADR 0009) | A holder of `CREATE` on a process | Window (pages) | As for `Endpoint` |
| 7 | `Irq` | One device interrupt line (a GSI or an MSI vector, ADR 0009) | The kernel, at boot | — | Never during a boot |
| 8 | `IoPortRange` | A contiguous range of x86 I/O ports | The kernel, at boot | Window (ports) | Never during a boot |
| 9 | `MmioRegion` | A page-aligned range of device registers, never ordinary memory | The kernel, at boot | Window (pages) | Never during a boot |
| 10 | `KernelLog` | The kernel's log ring buffer, mirrored to the serial port (ADR 0008 answers ADR 0002's console question) | The kernel, at boot | — | Never during a boot |

Code 0 is "no object" (an empty slot). Codes are never reused with a
different meaning (ADR 0008, compatibility).

**Boot objects.** `Irq`, `IoPortRange`, `MmioRegion` and `KernelLog` objects
are created by the kernel at boot. Their originals stay in a kernel-held
table that no process can name, so they are never destroyed. `init`
receives a child of each (see "Initial authority at boot") and passes
narrower children on.

**Not objects.** Frames, page-table pages, kernel stacks and capability
table storage are kernel memory. They are charged to a process's quota, but
no capability names them. Physical addresses are never named by a
capability, except through the `dma` attribute that ADR 0009 defines.

## The capability table

- **Per process, fixed size.** Each process has one table, with a slot count
  fixed at creation by its creator and charged to the new process's quota
  (default and maximum: open question C3). The table does not grow in v0.
- **Slot 0 is always empty.** An operation that names slot 0 as a source
  fails with `EmptySlot`. As a destination, it fails with `InvalidSlot`. This
  gives user space a "no capability" value that is never valid.
- **Only the kernel writes tables.** User space never sees a table's memory,
  an object address or a derivation link. It sees slot indices, and the
  type, rights, badge or window of capabilities in its own slots
  (`identify`).
- **A process can name only its own slots.** The one exception is
  placement: a holder of `CONTROL` on a process may copy, mint or move a
  capability *into* that process's table ("Placement into another table").
  No operation reads or removes a capability from another process's table.
- **One capability per slot; many slots per object.** Two slots may hold
  capabilities to the same object, with different rights.

## Rights mask

A `u32`. Bits not listed are undefined and must be zero.

| Bit | Name | Meaning |
|---|---|---|
| 0 | `READ` | Map readable (`MemoryRegion`, `MmioRegion`); read the log (`KernelLog`) |
| 1 | `WRITE` | Map writable (`MemoryRegion`, `MmioRegion`); write the log (`KernelLog`) |
| 2 | `EXECUTE` | Map executable (`MemoryRegion` only) |
| 3 | `SEND` | Send and call (`Endpoint`); signal, and be the target of an IRQ binding (`Notification`) |
| 4 | `RECEIVE` | Receive and reply (`Endpoint`); wait and poll (`Notification`) |
| 5 | `GRANT` | Transfer capabilities in messages sent or replied through this capability (`Endpoint`) |
| 6 | `COPY` | Be the source of copy, mint or copy-mode transfer (every type) |
| 7 | `CONTROL` | Manage the object: map and unmap (`AddressSpace`); configure, start, suspend, resume and set priority (`Thread`); kill, place capabilities, read status (`Process`); bind and acknowledge (`Irq`); enable for the calling process (`IoPortRange`) |
| 8 | `CREATE` | Create objects charged to this process, including child processes (`Process` only) |

**Which rights mean something for which type.** A capability may carry only
the rights marked for its type. Asking for any other bit fails with
`UndefinedRights`. The original of an object carries every right marked for
its type.

| Type | `READ` | `WRITE` | `EXECUTE` | `SEND` | `RECEIVE` | `GRANT` | `COPY` | `CONTROL` | `CREATE` |
|---|---|---|---|---|---|---|---|---|---|
| `Process` | | | | | | | ✓ | ✓ | ✓ |
| `AddressSpace` | | | | | | | ✓ | ✓ | |
| `Thread` | | | | | | | ✓ | ✓ | |
| `Endpoint` | | | | ✓ | ✓ | ✓ | ✓ | | |
| `Notification` | | | | ✓ | ✓ | | ✓ | | |
| `MemoryRegion` | ✓ | ✓ | ✓ | | | | ✓ | | |
| `Irq` | | | | | | | ✓ | ✓ | |
| `IoPortRange` | | | | | | | ✓ | ✓ | |
| `MmioRegion` | ✓ | ✓ | | | | | ✓ | | |
| `KernelLog` | ✓ | ✓ | | | | | ✓ | | |

`IoPortRange` has no `READ`/`WRITE` split because the TSS I/O permission
bitmap grants `in` and `out` together. `MmioRegion` never carries `EXECUTE`.

**Rules.**

1. Rights never increase. Copy, mint and transfer produce a capability
   whose rights are a subset of the source's. A request for more fails with
   `RightsNotSubset`; it is not silently masked.
2. Move does not change rights.
3. A capability without `COPY` can still be moved, deleted, revoked and
   used. It cannot be the source of a copy or mint, so its holder cannot
   share it while keeping it.
4. Rights are checked on every use, against the capability named in that
   call. A mapping or binding made through a capability is undone when that
   capability is deleted ("Revocation guarantees").

## Badges and windows

- **Badge** (`Endpoint`, `Notification`): a `u64`. The original has badge
  0, "unbadged". Mint may set a non-zero badge on an unbadged capability,
  once. A badged capability can be copied (same badge) but never re-badged
  (`BadgeAlreadySet`). The kernel delivers the badge of the sender's
  capability with every message, and ORs it into the word on a signal. It
  never interprets it. A server tells clients apart by badge (see "Kernel
  enforcement versus service policy").
- **Window** (`MemoryRegion`, `MmioRegion`: pages; `IoPortRange`: ports): an
  (offset, length) inside the object. The original covers the whole object.
  Mint may narrow the window to any non-empty sub-range of the source's
  window, and may do so again on a child. Access outside the window is
  refused, so a narrowed child names only part of the object.
- Neither is a right. Neither can be changed by copy, move or transfer.

## Derivation and object lifetime

- The **original** is the root of its object's derivation tree.
- **Copy, mint** and **copy-mode transfer** add the new capability as a
  child of its source.
- **Move** and **move-mode transfer** change a capability's table and slot,
  but not its parent, its children or its rights.
- **Delete cascades.** Deleting a capability first deletes all its
  descendants, then empties its slot. A capability therefore never outlives
  its parent (open question C2 records the alternative).
- **An object lives exactly as long as its original**, and never longer
  than its charged process. Deleting the original destroys the object. So
  does destroying the charged process, wherever the original is held at
  the time.
- **Destroying an object** first deletes every capability to it (which is
  every descendant of the original), with the effects in "Revocation
  guarantees". Then it releases the object's kernel memory and frames, and
  refunds the charged process's quota. Frames are zeroed before they return
  to the free pool (ADR 0006, KOS-303).
- **Tearing down a process** (exit, kill, or destruction of the `Process`
  object) stops its threads, deletes every slot of its table, and destroys
  every object charged to it, including its child processes. A torn-down
  process that still has its original stays as a dead `Process` object that
  holds only its exit status, until the original is deleted. ADR 0008 orders
  the steps and defines the exit report.

## Operations

These are the operations on capabilities themselves. The object operations
that *use* capabilities (map, send, signal and so on) are summarised in
"Object operations" and specified in ADR 0008.

**General rules for every operation.**

- **Caller.** Any thread of the holding process. The kernel does not
  distinguish between threads of one process.
- **Atomic.** An operation succeeds completely or fails with no change to
  any table, object or quota.
- **First failure wins.** The checks run in the order listed, and the
  first one that fails is reported. KOS-305 tests one case per row.
- **Failures are returned, not raised.** A failed operation returns its
  error code to the caller (values in ADR 0008). It never faults, kills or
  blocks the caller, and never affects another process.
- **Errors describe only the caller's own slots,** and the target table
  named through a `CONTROL` capability. No error reveals anything about
  objects or tables the caller cannot name.

Error names used below:

| Error | Meaning |
|---|---|
| `InvalidSlot` | Slot index out of range for the table it names, or slot 0 as a destination |
| `EmptySlot` | The named slot holds no capability |
| `WrongType` | The capability is not of a type this operation accepts |
| `InsufficientRights` | The capability lacks a right this operation requires |
| `UndefinedRights` | A requested right is not defined for this type |
| `RightsNotSubset` | A requested right is not held by the source |
| `BadgeAlreadySet` | Mint asked for a badge on an already badged capability |
| `WindowNotSubset` | A requested window is empty or not inside the source's window |
| `InvalidArgument` | Any other malformed argument: a badge on a type without badges, a zero badge, a window on a type without windows, an unknown type code |
| `SlotOccupied` | The destination slot is not empty |
| `QuotaExceeded` | The charged process's quota cannot cover the operation |
| `Busy` | A device resource is already mapped, enabled or bound elsewhere ("Kernel-wide rules") |
| `TransferRefused` | The receiver of a message offered too few empty slots for the capabilities sent |
| `Revoked` | A blocked operation was cancelled because a capability it was using was deleted |
| `ObjectDestroyed` | A blocked operation was cancelled because its object was destroyed |

### Create

| | |
|---|---|
| Caller | A thread of process P |
| Authority required | A `Process` capability in P's table with `CREATE`, naming process Q (often P itself). The new object is charged to Q |
| Arguments | Type (`Thread`, `Endpoint`, `Notification`, `MemoryRegion`, or `Process`); destination slot in P's table; size in pages (`MemoryRegion`); for `Process`, see below |
| Effect | Creates the object, charged to Q, and puts its original, with every right for its type, in the destination slot. A `Thread` belongs to Q and runs in Q's address space. A `MemoryRegion`'s frames are zeroed before it is returned |
| Creatable here | `Thread`, `Endpoint`, `Notification`, `MemoryRegion`, `Process`. Boot objects cannot be created. An `AddressSpace` is created only with its process |

Creating a **`Process`** takes three more arguments: the child's quota
(moved out of Q's unused quota into the child), its table size, and a slot
in P's table holding an `Endpoint` capability with `SEND` and `COPY`, to
which the child's faults and exit are reported (ADR 0008). The kernel keeps
a copy of that capability inside the new `Process` object, as a child of
P's capability with `SEND` only. No process can name it, and revoking P's
capability takes it away, which silences the reports. It fills two destination
slots in P's table: the child's `Process` original and its `AddressSpace`
original. The child's table starts empty.

| Order | Error | When |
|---|---|---|
| 1 | `InvalidSlot` / `EmptySlot` | The process slot is out of range or empty |
| 2 | `WrongType` | It is not a `Process` capability |
| 3 | `InsufficientRights` | It lacks `CREATE` |
| 4 | `InvalidArgument` | Unknown or non-creatable type; zero size; for `Process`, a table size of zero or above the maximum (C3) |
| 5 | `InvalidSlot` / `EmptySlot` / `WrongType` / `InsufficientRights` | `Process` only: the fault endpoint slot is invalid, empty, not an `Endpoint`, or lacks `SEND` or `COPY` |
| 6 | `InvalidSlot` / `SlotOccupied` | A destination slot is out of range, slot 0, or occupied |
| 7 | `QuotaExceeded` | Q cannot pay for the object, or, for `Process`, cannot give up the requested quota |

### Copy

| | |
|---|---|
| Caller | A thread of process P |
| Authority required | A source capability in P's table with `COPY`. A destination slot in P's table, or in the table of a process named by a `Process` capability with `CONTROL` ("Placement into another table") |
| Arguments | Source slot; destination (optional target-process slot, destination slot); rights |
| Effect | A new capability to the same object, with the requested rights and the source's badge or window, as a child of the source |

| Order | Error | When |
|---|---|---|
| 1 | `InvalidSlot` / `EmptySlot` | The source slot is out of range or empty |
| 2 | `InsufficientRights` | The source lacks `COPY` |
| 3 | `UndefinedRights` | A requested right is not defined for the type |
| 4 | `RightsNotSubset` | A requested right is not held by the source |
| 5 | (placement checks) | See "Placement into another table" |
| 6 | `InvalidSlot` / `SlotOccupied` | The destination slot is out of range, slot 0, or occupied |

Copy never needs quota: the derivation links live in the slot, which was
charged when the table was created.

### Mint

Copy, plus a badge or a narrower window.

| | |
|---|---|
| Caller | A thread of process P |
| Authority required | As for copy |
| Arguments | As for copy, plus either a non-zero badge (`Endpoint`, `Notification`) or a window (`MemoryRegion`, `MmioRegion`, `IoPortRange`) |
| Effect | As for copy, with the badge set or the window narrowed |

| Order | Error | When |
|---|---|---|
| 1–4 | As for copy | |
| 5 | `InvalidArgument` | A badge on a type without badges, or a zero badge; a window on a type without windows |
| 6 | `BadgeAlreadySet` | The source already has a non-zero badge |
| 7 | `WindowNotSubset` | The window is empty or outside the source's window |
| 8–9 | As for copy, rows 5–6 | |

### Move

| | |
|---|---|
| Caller | A thread of process P |
| Authority required | Holding the source slot. No right is needed: moving does not add a holder. A destination as for copy |
| Effect | The capability leaves the source slot and occupies the destination, with its rights, badge or window, parent and children unchanged. Moving an original moves control of the object's lifetime, but not its charge |

| Order | Error | When |
|---|---|---|
| 1 | `InvalidSlot` / `EmptySlot` | The source slot is out of range or empty |
| 2 | (placement checks) | See "Placement into another table" |
| 3 | `InvalidSlot` / `SlotOccupied` | The destination is out of range, slot 0, or occupied. Moving a slot onto itself is `SlotOccupied` |

### Delete

| | |
|---|---|
| Caller | A thread of process P |
| Authority required | Holding the slot. No right is needed |
| Effect | Revokes the capability (below), then empties the slot. If it was the original, the object is destroyed |

| Order | Error | When |
|---|---|---|
| 1 | `InvalidSlot` / `EmptySlot` | The slot is out of range or empty |

Delete cannot otherwise fail. Deleting a `Process` original destroys that
process and every object charged to it. A process may delete its own
`Process` capability; if it is the original, the process destroys itself
(ADR 0008 reports it as exit cause 3).

### Revoke

| | |
|---|---|
| Caller | A thread of process P |
| Authority required | Holding the slot. No right is needed: a holder may always take back what was derived from its own capability, and nothing else |
| Effect | Deletes every descendant of the capability, in every table, with the effects in "Revocation guarantees". The capability itself stays |

| Order | Error | When |
|---|---|---|
| 1 | `InvalidSlot` / `EmptySlot` | The slot is out of range or empty |

Revoke cannot otherwise fail. A capability with no descendants is revoked
successfully, with no effect. Revoking an original takes away every other
capability to the object, but keeps the object.

### Identify

| | |
|---|---|
| Caller | A thread of process P |
| Authority required | Holding the slot |
| Effect | Returns the object type, rights, badge or window, and whether the capability is the original. Nothing else: no object address, no holder, no count of descendants |

| Order | Error | When |
|---|---|---|
| 1 | `InvalidSlot` / `EmptySlot` | The slot is out of range or empty |

### Placement into another table

Copy, mint and move may name a destination in another process's table.
This is how a creator gives a child its initial capabilities, and how a
supervisor gives a restarted service the same ones.

| | |
|---|---|
| Caller | A thread of process P |
| Authority required | A `Process` capability in P's table with `CONTROL`, naming process Q, plus the authority the underlying copy, mint or move needs |
| Effect | The capability is placed in Q's table. For copy and mint, it is a child of P's source capability, so P can later revoke it |
| Not provided | Reading, deleting or taking a capability from Q's table. P takes back what it gave by revoking or deleting its own source capability |

| Order | Error | When |
|---|---|---|
| 1 | `InvalidSlot` / `EmptySlot` | The target-process slot is out of range or empty |
| 2 | `WrongType` | It is not a `Process` capability |
| 3 | `InsufficientRights` | It lacks `CONTROL` |
| 4 | `InvalidArgument` | Q is being destroyed |

### Transfer in an IPC message

The message format and the call, send and reply operations are in ADR 0008.
The authority rules are here.

| | |
|---|---|
| Caller | The sending thread (send, call, or reply) |
| Authority required | **Sender:** the `Endpoint` capability the message goes through has `SEND` (or, for a reply, the server's receiving capability had `RECEIVE`), and **`GRANT`**. For each capability sent: copy mode needs `COPY` on it; move mode needs only holding it. **Receiver:** offers enough empty slots in its own table to take every capability sent. No right is needed to receive |
| Effect | All or nothing. Every capability is placed in the receiver's offered slots, in order: copy mode as a child of the sender's capability with the same rights, move mode by moving it. The receiver learns the type, rights and badge or window of each, as with identify |

| Order | Error | Returned to | When |
|---|---|---|---|
| 1 | `InsufficientRights` | Sender, before blocking | The endpoint capability lacks `GRANT` |
| 2 | `InvalidSlot` / `EmptySlot` | Sender, before blocking | A capability slot named in the message is out of range or empty, or one slot is named twice |
| 3 | `InsufficientRights` | Sender, before blocking | A copy-mode capability lacks `COPY` |
| 4 | `TransferRefused` | Sender, at rendezvous | The receiver offered fewer valid, empty slots than capabilities sent. Nothing is delivered. The receiver stays blocked and is not told |

There are no capabilities "in flight". Endpoints are rendezvous points and
hold no messages, so a capability is always in exactly one table, before
the transfer or after it.

## Object operations

The operations that use capabilities, and the rights they require. ADR 0008
gives the syscall for each, its arguments and its full error list. Every one
fails with `EmptySlot`, `WrongType` or `InsufficientRights` when its
capabilities are missing, of the wrong type, or lack the rights below.

| Object | Operation | Rights required |
|---|---|---|
| `Process` | Create objects or child processes charged to it | `CREATE` |
| `Process` | Kill; place capabilities into its table; read its status | `CONTROL` |
| `AddressSpace` | Map a region into it | `CONTROL` on the address space, and on the region capability every right the mapping asks for (`READ`, `WRITE`, `EXECUTE`) |
| `AddressSpace` | Unmap | `CONTROL` |
| `Thread` | Configure, start, suspend, resume, set priority | `CONTROL`. Priority can be set at most to the caller's own priority (C8) |
| `Endpoint` | Send, call | `SEND` |
| `Endpoint` | Receive, reply, reply-and-receive | `RECEIVE` |
| `Endpoint` | Send capabilities with a message or reply | `GRANT`, plus the transfer rules above |
| `Notification` | Signal | `SEND` |
| `Notification` | Wait, poll | `RECEIVE` |
| `MemoryRegion` | Map (through an `AddressSpace`) | The rights the mapping asks for, within the window |
| `MmioRegion` | Map, uncached (through an `AddressSpace`) | `READ` and/or `WRITE`, within the window |
| `Irq` | Bind to a notification; acknowledge | `CONTROL` on the `Irq`; for bind, `SEND` on the `Notification` |
| `IoPortRange` | Enable for the calling process | `CONTROL`, within the window |
| `KernelLog` | Write; read | `WRITE`; `READ` |

**Kernel-wide rules that no right overrides:**

- **W^X.** A mapping that is both writable and executable is refused
  (`InvalidArgument`), whatever the rights (ADR 0006).
- **Device memory is exclusive** (ADR 0002). A page of an `MmioRegion` is
  mapped into at most one address space at a time, and an I/O port is
  enabled for at most one process at a time. A second attempt fails with
  `Busy` until the first mapping or enabling is undone. An `Irq`
  is bound to at most one notification at a time. Exclusivity is enforced
  when the capability is used, not by forbidding copies (C11).
- **Device memory is never ordinary memory.** An `MmioRegion` is always
  mapped uncached or write-combining (ADR 0009), never write-back, and is
  never in the physmap.

## Revocation guarantees

"Revocation" here covers revoke, delete (which revokes first), destroying
an object, and destroying a process.

**When.** All of the following hold **before the revoking call returns**
to its caller, on every CPU. On a single core this is immediate, because
nothing else runs during the call. On SMP (KOS-211), it requires a TLB
shootdown, and a wait for any CPU that is in the middle of using one of the
capabilities, before the call returns. KOS-211 may not weaken this.

| What was done through a deleted capability | Guaranteed state when revocation returns |
|---|---|
| Held in a slot, in any table | The slot is empty. Any later use of that slot fails with `EmptySlot` |
| Further derivations (copies, mints, transfers) | All deleted too, recursively, wherever they were placed |
| A mapping of a `MemoryRegion` or `MmioRegion` into any address space | Unmapped, and stale TLB entries invalidated on every CPU. The next access by any thread faults, and the fault goes to that process's supervisor (ADR 0008) |
| An `IoPortRange` enabled for a process | Cleared from that process's I/O permission bitmap. The next `in` or `out` raises a general-protection fault |
| An `Irq` bound to a notification, through a deleted `Irq` or `Notification` capability | Unbound, and the line masked. No later interrupt from it reaches that notification |
| A thread blocked in send, call (before the server has received), receive or wait, using the deleted capability | Woken. Its call returns `Revoked` |
| A message already delivered | **Not recalled.** Its data and the capabilities in it belong to the receiver. Copy-mode capabilities in it were children of the sender's, so they were deleted by this revocation if the sender's was |
| A call whose message the server has already received | **Not cancelled.** The client is waiting for the reply, not using its capability. The reply is still delivered. If the server's thread is destroyed first, the client's call returns `ObjectDestroyed` |
| `Thread` or `Process` capabilities with `CONTROL` | Control is gone. **The thread or process keeps running.** Only destroying the object stops it |
| Objects created through a `Process` capability with `CREATE` | **Not destroyed.** They are charged to the process, not derived from the capability. They are destroyed with the process, or by deleting their originals |

When an **object is destroyed**, in addition: every thread blocked on it
(queued on an endpoint, waiting on a notification) is woken with
`ObjectDestroyed`. Its frames are zeroed before they can be reused. A client
waiting for a reply from a destroyed thread or process returns
`ObjectDestroyed`; this is how KOS-306 "unblocks the client with an error".

**What revocation does not guarantee.**

- **Data already read stays read.** Anything the holder copied out of a
  region, received in a message, or wrote down (a badge, an address) before
  revocation is unaffected.
- **Devices are not stopped.** Without an IOMMU, a device that was given a
  physical address keeps using it after the driver's capabilities are
  revoked (ADR 0002). Therefore the frames of a `MemoryRegion` with the
  `dma` attribute are **not returned to the free pool** when it is destroyed.
  They are quarantined for the rest of the boot, unless ADR 0009 defines a
  device reset that makes reuse safe (C7).
- **Timing and cache side channels** are not addressed. Revocation does not
  flush caches or hide that it happened.
- **Bounded latency is not promised in v0.** Revocation runs to completion,
  and its cost grows with the number of descendants and mappings (C4).
- **Revocation is not delegation-proof against a holder that kept a copy
  elsewhere.** It reaches every descendant, but a capability obtained
  independently (for example, a second capability to the same endpoint that
  `init` gave the same client) is not a descendant and is not revoked. To
  take away all access to an object, revoke its original or destroy it.

## No ambient authority

**A new process holds exactly what its creator put in its table.** At
creation the table is empty. The creator places capabilities into it
(placement, above), then starts a thread. The kernel adds nothing: not a
capability to the process itself, its address space or its thread, not a
log, not a clock. ADR 0008 records the slot layout `fzkml-runtime` expects,
but that layout is a convention between creator and child.

**Operations that need no capability.** These are the complete list. None
of them reads or changes any object other than the calling thread or
process:

| Operation | Why it needs no capability |
|---|---|
| Exit the calling process | Affects only the caller. Its supervisor is told (ADR 0008) |
| Yield the processor | Affects only the caller's place in the run queue |
| Read the monotonic clock | Reveals time, which `RDTSC` reveals anyway (C5) |
| Read entropy and entropy readiness | `RDRAND` and `RDSEED` are unprivileged instructions, so a capability would not gate them (C5) |
| Copy, mint, move, delete, revoke and identify **own** capabilities | Authority comes from holding the slot, as stated per operation |

**Unprivileged instructions the kernel does not gate.** Honesty requires
listing them, since they are authority of a kind: `CPUID`, `RDTSC` and
`RDTSCP` (unless the kernel sets `CR4.TSD`, C5), `RDRAND`, `RDSEED`,
`RDPID`, and any other instruction the CPU allows in ring 3. They reveal
information about the machine. They give no access to objects.

**No global names.** The kernel ABI has no process IDs, thread IDs, object
IDs, paths or service names. A server identifies a client only by the
badge on the capability the client used. A name service, if one is wanted,
is a user-space service (`init`, KOS-310) that hands out capabilities.

## Initial authority at boot

The kernel creates exactly one process, `init` (KOS-308, KOS-310). ADR 0008
gives the slot numbers and how `init` finds them. `init` receives:

- a `Process` capability to itself with `CREATE` and `COPY`. Its original
  stays with the kernel, so `init` cannot be killed (its fault halts the
  system, ADR 0008), and its quota is all memory left after the kernel's
  own reservation (ADR 0006);
- its `AddressSpace` and initial `Thread`, with `CONTROL` and `COPY`;
- the initramfs, as a `MemoryRegion` with `READ` and `COPY` (frames of
  kind `Initramfs`, ADR 0003);
- the `KernelLog`, with `READ`, `WRITE` and `COPY`;
- device authority: `Irq`, `IoPortRange` and `MmioRegion` capabilities, with
  every right for their type, for every device resource the kernel does not
  keep for itself. The kernel keeps the local APIC, the I/O APICs, its timer
  (HPET or PIT), the legacy PIC ports and COM1 (which backs the
  `KernelLog`). The exact list is ADR 0009's (C6).

This is the whole of `init`'s authority, and so the whole of the system's.
`init` is in the TCB for authority distribution (ADR 0002). It passes
narrowed children on, according to its static manifest (KOS-310).

## Resource accounting

ADR 0002 leaves "who allocates memory for kernel objects?" to this ADR.
**Answer:** the kernel allocates them from its heap and frame allocator
(ADR 0006), and charges each allocation to one process's **quota**.

- **A quota** is an amount of memory, counted in bytes (C10). It covers:
  the kernel memory of every object charged to the process; the frames of
  its `MemoryRegion`s; its capability table; the page-table pages of its
  address space; the kernel stacks of its threads; and the quota it has
  given to child processes.
- **Charged at creation, refunded at destruction.** A charge never moves,
  even when the original is moved to another process. This stops a process
  from shedding its costs onto another by handing it an original.
- **Child quota comes out of the parent's.** It cannot be created. When the
  child is destroyed, its whole quota returns to the parent.
- **Exhaustion fails the operation** with `QuotaExceeded`. It never takes
  memory from another process, and never panics the kernel. This is ADR
  0002's evidence requirement, "one process cannot starve another", which
  G2 tests.
- **Mapping can fail on quota**, because new page-table pages are charged
  to the process that owns the address space.

## Kernel enforcement versus service policy

| The kernel enforces | Services enforce, on top |
|---|---|
| That a slot holds a capability of the expected type | Which requests a client may make: "this badge may read these files" |
| That the capability has the rights the operation needs | Mapping badges to clients, roles or sessions |
| That rights, badges and windows are never widened | Names: a directory of services, held by `init` |
| That a badge on a received message is the sender's capability's badge, and that kernel-origin flags cannot be forged (ADR 0008) | Restart policy and restart budgets (KOS-310) |
| Windows on regions and port ranges | Per-client limits beyond the kernel quota (request rates, sizes) |
| Quotas on kernel memory and frames | File permissions, key-use policy (`cryptod`), verification policy (`verifyd`) |
| W^X; exclusive device mappings; no device memory as ordinary memory | What a service does with data it is sent |
| Revocation, completely and synchronously | When to revoke, and from whom |

**The kernel does not:**

- interpret message contents, labels or badges;
- know users, roles, names or paths;
- limit how often a holder uses a capability it holds, beyond scheduling;
- **prevent a confused deputy.** A service that holds more authority than
  its client, and acts on a client's request, must check the request
  against the client's badge. The kernel cannot know that the request
  should have been refused.

**Guidance for services (not enforced).** Give each client its own badge,
minted by whoever introduces the client (usually `init`). Grant the least
rights that work: a client endpoint capability needs `SEND`, and `GRANT`
only if the protocol transfers capabilities. Hand out memory as narrowed
windows. Keep originals in the process that should be able to revoke.

## Invariants

KOS-305 turns each of these into a host property test, and into a Kani proof
where the bounded model is tractable (rights monotonicity, I1–I3, first).

| # | Invariant |
|---|---|
| I1 | For every capability other than an original, its rights are a subset of its parent's. No operation increases the rights of a capability in a slot |
| I2 | A non-zero badge never changes, and a badged capability's descendants all carry the same badge |
| I3 | Every capability's window is inside its parent's window |
| I4 | After revocation of capability c returns, no descendant of c exists in any table, and no mapping, port enabling or IRQ binding made through c's descendants remains |
| I5 | A process can change only its own table, plus placements into tables named by a `Process` capability with `CONTROL` it holds |
| I6 | Every operation that fails leaves every table, object and quota unchanged |
| I7 | An object exists if and only if its original exists and its charged process exists |
| I8 | For every process, the charges against its quota never exceed its quota, and a process's operations never change another process's free quota |
| I9 | A newly created process's table holds exactly the capabilities placed into it by holders of `CONTROL` on it |
| I10 | Every capability is in exactly one place: one slot of one process's table, the kernel-held table of boot objects, or the fault-endpoint field of one `Process` object |

## Alternatives considered

| Alternative | Why not |
|---|---|
| **seL4's model in full**: CNodes as objects, guarded capability addressing, untyped memory retyped by user space | ADR 0002 keeps memory allocation in the kernel. Without untyped memory, CNode trees and retype add ABI surface with nothing to gain for v0. Flat tables are simpler to fuzz and to prove properties of. |
| **Handles without a derivation tree**, as in Zircon: duplicate with fewer rights, move through channels, no revoke | No revocation. KOS-307 and the G2 restart scenario need "take it back everywhere, now". Closing every handle one by one needs the cooperation of every holder. |
| **Kernel access-control lists**: user IDs on processes, permissions on objects | Ambient authority by definition: every process with a given ID can name every object that ID may use. It invites confused deputies and needs a kernel notion of users that ADR 0002 keeps out. |
| **Sparse capabilities**: unguessable random tokens, checked on use | Forgeable by guessing, and copyable as ordinary data, so they leak through logs and messages, and revocation means rotating secrets. |
| **Revocation by epoch**: a counter on each object, bumped to invalidate every capability at once | Cheap, but it revokes all capabilities to an object or none, not a subtree. It may still be used inside the kernel to implement destroy, if KOS-305 finds it faster. The semantics above do not change. |
| **Delete re-parents children** instead of cascading | Lets a middle holder drop its copy without hurting its delegates. But then a holder cannot be sure that dropping a capability takes back what it gave, and lifetimes become harder to reason about. Recorded as C2. |
| **Lazy revocation**: invalidate on next use, unmap later | Breaks "revocation is complete when the call returns", which KOS-307's test depends on, and leaves frames mapped after they could be reused. |

## Open questions

Each has a recommended default, which applies unless the named owner
decides otherwise.

| # | Question | Recommended default | Owner | Evidence needed | Needed before |
|---|---|---|---|---|---|
| C1 | Accept `Process` and `KernelLog` as object types in addition to the eight KOS-301 lists | Yes. Without `Process`, creation and placement need ambient authority. Without `KernelLog`, KOS-309's console capability has no object | Maintainer | — | This ADR's approval |
| C2 | Does delete cascade to descendants, or re-parent them? | Cascade | Maintainer | KOS-310's restart scenario works with it | KOS-305 |
| C3 | Capability table size | Fixed at creation. Maximum 4096 slots in v0; `fzkml-runtime` asks for 256 by default. No growth | Session B | Slot use measured in G2 | KOS-305 |
| C4 | Revocation latency | Runs to completion, non-preemptible, in v0. Bounded in practice by table sizes and quotas. If G2 measures a worst case that delays the timer interrupt beyond the scheduler's tick, make revoke preemptible and restartable | Session B | Worst-case revoke time in G2 (KOS-312) | G2 |
| C5 | Time and entropy without a capability; `CR4.TSD` | Both ambient; `CR4.TSD` clear, so `RDTSC` works in ring 3. Gating them would hide nothing while `RDTSC` and `RDRAND` are unprivileged. Revisit if a timing-sensitive service (KOS-506) needs to deny a client a clock | Maintainer | — | ADR 0008 |
| C6 | Which device resources the kernel keeps, and how `init` learns the rest | The list above; ADR 0008's start-up information lists each device capability with its type and range | Maintainer, ADR 0009 (KOS-401) | Boot on the reference board with no device conflict | KOS-402 |
| C7 | Frames of destroyed DMA buffers | Quarantined for the rest of the boot. ADR 0009 may define a device reset that allows reuse | Maintainer, ADR 0009 | Negative DMA test (ADR 0002) | First DMA-capable driver |
| C8 | Thread priority as authority | `CONTROL` on a thread allows setting its priority at most to the calling thread's own priority | Session B, with the scheduler (KOS-209) | — | KOS-209 |
| C9 | Who may create a `MemoryRegion` with the `dma` attribute, and who learns its physical addresses | Only through a capability ADR 0009 defines; never through `CREATE` alone | Maintainer, ADR 0009 | — | KOS-402 |
| C10 | Quota unit and what is charged | Bytes, using the kernel allocator's size classes (ADR 0006) for objects and table slots (a slot includes its derivation links), and 4 KiB per frame and page-table page | Session B, with ADR 0006 | Quota exhaustion test in G2 | KOS-305 |
| C11 | Device exclusivity: at use time or by uncopyable capabilities | At use time (`Busy`), as above. Copies of device capabilities remain useful for revocation and handover | Session B | — | KOS-402 |
| C12 | SMP revocation mechanism | IPI-based TLB shootdown, waiting for acknowledgement before return; the guarantee above does not change | Session B, KOS-211 | SMP revocation test | KOS-211 |

## Consequences

- KOS-305 implements flat per-process tables, the derivation tree, the
  rights matrix and the operations above, with one test per failure row and
  property tests for I1–I10.
- KOS-306 implements transfer as all-or-nothing, with the sender-side checks
  before blocking.
- KOS-307 records, for every mapping, the capability it was made through,
  so revocation can find and remove it.
- KOS-310's `init` is the only holder of complete authority. Its manifest is
  a list of capabilities per service, each a narrowed child of what `init`
  holds, so `init` can revoke any of them.
- Revocation is synchronous and can be slow. G2 measures it (C4).
- Isolation claims (ADR 0001 D4) can now name the authority a service holds:
  its manifest entry. A compromised service has exactly that authority, plus
  the ambient operations listed above, plus anything a DMA-capable driver
  can reach until the IOMMU is evidenced (ADR 0002).

## What this ADR does not decide

- Syscall numbers, registers, error-code values, the message layout and the
  process lifecycle (ADR 0008).
- Frame allocation, the kernel heap, the user address range and W^X details
  (ADR 0006).
- The device capabilities' details, the `dma` attribute and the IOMMU
  (ADR 0009).
- `init`'s manifest format and restart policy (KOS-310).
- Any claim that this model is correct. Nothing here is verified. KOS-305's
  property tests and Kani proofs check named invariants of named code; they
  are reported as such (ADR 0001 D4).
