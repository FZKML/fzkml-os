# ADR 0008: Process, syscall and IPC ABI v0

Status: accepted (KOS-302, [#45](https://github.com/FZKML/fzkml-os/issues/45)).
Decision owner: maintainer. Approval: given by the maintainer merging the pull
request that set this line.

Required review: the maintainer, plus the owner of Session C (portability
and FZKML services), whose `fzkml-runtime` (KOS-309) is the first consumer.
The Session C review is recorded in
[#45](https://github.com/FZKML/fzkml-os/issues/45) (2026-12-23). It is an AI
session's review, not a human or independent one.
No independent reviewer has been appointed
([ADR 0001](0001-scope-and-independence.md), U1).

Related records:

- scope and claims: [ADR 0001](0001-scope-and-independence.md);
- kernel scope and TCB: [ADR 0002](0002-microkernel-and-tcb.md). This ADR
  answers its open question "where does the console live after boot?"
  (see "Kernel log and console");
- the handoff conventions this ABI follows: [ADR 0003](0003-boot-protocol.md),
  "Conventions" and "Machine state at entry";
- memory management, the user address range and W^X: ADR 0006 (KOS-201,
  [#32](https://github.com/FZKML/fzkml-os/issues/32));
- the authority model this ABI carries: [ADR 0007](0007-capabilities.md)
  (KOS-301, [#44](https://github.com/FZKML/fzkml-os/issues/44)). Object
  types, rights, operations, their check order and their error names are
  decided there. This ADR gives them numbers and registers.

**This ADR is the test oracle for:**

- user address spaces and user-mode entry, KOS-303 ([#46](https://github.com/FZKML/fzkml-os/issues/46));
- syscall entry and the `fzkml-abi` crate, KOS-304 ([#47](https://github.com/FZKML/fzkml-os/issues/47));
- IPC endpoints and notifications, KOS-306 ([#49](https://github.com/FZKML/fzkml-os/issues/49));
- user ELF loading, KOS-308 ([#51](https://github.com/FZKML/fzkml-os/issues/51));
- `fzkml-runtime`, KOS-309 ([#52](https://github.com/FZKML/fzkml-os/issues/52));
- `init` and the supervisor, KOS-310 ([#53](https://github.com/FZKML/fzkml-os/issues/53));
- the entropy and time services, KOS-311 ([#54](https://github.com/FZKML/fzkml-os/issues/54)).

Where an implementation and this document disagree, the implementation is
wrong, or this document is amended first.

## Question

How does a user-space thread ask the kernel for something, and how does it
learn the answer? How do processes talk to each other, start, fail and end?
What does a new process find when its first instruction runs? How do time
and entropy reach user space, and what happens when there is no entropy?
And how is all of this kept identical between the kernel and user space,
and changed without breaking either?

## Decision

**Decision:** ABI **v0**, defined by the tables in this ADR and in ADR
0007:

- **Syscalls** use the `syscall` instruction. The number is in `RAX`, up to
  six arguments in `RDI`, `RSI`, `RDX`, `R10`, `R8` and `R9`, the status
  comes back in `RAX` and up to four results in `RDI`, `RSI`, `RDX` and
  `R10`. 36 syscalls are defined.
- **Every failure is a status code** from one table. No syscall faults or
  kills its caller for a bad argument.
- **IPC** is synchronous call/reply on endpoints, through a per-thread
  4 KiB **IPC buffer**. A message carries a label, at most 64 data words
  (512 bytes) and at most 4 capabilities. **Notifications** carry
  asynchronous signals and device interrupts.
- **Processes** are created empty by a holder of `CREATE`, filled by their
  creator, and started one thread at a time. A fault stops the whole
  process and is reported to its **supervisor endpoint**. Exit, kill and
  teardown free and **zero** every frame the process owned.
- **A new process** is a static ELF (`ET_EXEC`), entered with SysV
  registers like the kernel (ADR 0003), with `RDI` pointing to a read-only
  **StartInfo** page that lists its initial capabilities.
- **Time** is monotonic nanoseconds only. **Entropy** has an explicit
  readiness state. A request before readiness fails, and never returns weak
  output.
- **`fzkml-abi` is the single source** of every number here, for the kernel
  and for user space, and a test checks it against these tables.
- **v0 is unstable until gate G3** (KOS-318). It is then frozen as v1, and
  versioned from then on.

- **User code has no x87, SSE or AVX unless its process opts in.** By
  default those instructions fault. The kernel saves the state on a switch
  only for processes that opted in (see "Vector state"). v0 has no way to
  opt in yet; KOS-606 adds it.

## Conventions

These follow ADR 0003, "Conventions", where they overlap.

- **Byte order:** little-endian. **Integer types:** `u8` to `u64` unsigned.
- **Word:** 64 bits. Every register argument and result is a `u64`. A
  narrower value is zero-extended, and the unused high bits must be zero
  (`InvalidArgument`).
- **Slots** are `u32` indices into the caller's capability table, passed
  zero-extended. Slot 0 means "none" (ADR 0007).
- **User addresses** are virtual addresses in the caller's address space,
  inside the user range ADR 0006 defines. Names ending in `_virt` are user
  virtual addresses. No user-visible field holds a kernel address or a
  physical address, except device ranges in StartInfo (see "StartInfo").
- **Layouts** (IPC buffer, StartInfo) have every field at its natural
  alignment, explicit `reserved` fields that must be zero, and no implicit
  padding (ADR 0003). `fzkml-abi` implements them with `#[repr(C)]` and
  `zerocopy`, like `fzkml-boot-info`.
- **Page size:** 4 KiB.
- **Time:** nanoseconds, `u64`.

## `fzkml-abi`, the single source

`fzkml-abi` (crates/, KOS-304) defines, and is the only place that defines:

- syscall numbers, argument order and result order;
- error codes;
- object type codes and rights bits (from ADR 0007);
- the IPC buffer layout, message flags and kernel report labels;
- the StartInfo layout and the well-known slots;
- entropy states and process states.

The kernel's dispatch table and `fzkml-runtime`'s syscall wrappers both
import it. Neither may define one of these values itself.

**How the tables are checked.** KOS-302's acceptance test asks for the
constants to be "generated from or checked against the ADR tables". The
default is **checked against** (open question A10). A test in `fzkml-abi`
reads this file and ADR 0007, and compares each table below with the
crate's constants. For that to work, each checked table:

- sits under a heading named in the test;
- has the numeric value in its first column and the name, in backticks, in
  its second;
- is kept in that shape by any amendment.

A mismatch fails CI. Prose in this ADR is not checked; the tables are the
contract.

## Syscall convention

### Registers

| Register | On entry | On return |
|---|---|---|
| `RAX` | Syscall number | Status: `0` (`Ok`) or an error code |
| `RDI` | Argument a0 | Result r0 |
| `RSI` | Argument a1 | Result r1 |
| `RDX` | Argument a2 | Result r2 |
| `R10` | Argument a3 | Result r3 |
| `R8` | Argument a4 | Preserved |
| `R9` | Argument a5 | Preserved |
| `RCX` | — | Clobbered: user `RIP`, by the `syscall` instruction |
| `R11` | — | Clobbered: user `RFLAGS`, by the `syscall` instruction |
| `RBX`, `RBP`, `RSP`, `R12`–`R15` | — | Preserved |
| `RFLAGS` | — | Restored from `R11`, except that `RF` and `TF` are cleared and the arithmetic flags are unspecified |

- **A register named as a result** of the syscall holds that result on
  success, and **zero on failure**. A register in `RDI`–`R10` that the
  syscall does not name as a result is **preserved**. The kernel never
  returns kernel data in a register it was not asked for.
- **An argument register the syscall does not use must be zero.** If not,
  the call fails with `InvalidArgument`. This keeps every unused register
  available for a later version.
- **Relation to ADR 0003 and SysV.** The order is the SysV AMD64 integer
  argument order, with `R10` in place of `RCX`, because `syscall` overwrites
  `RCX`. This is the same substitution Linux makes. `fzkml-runtime` wraps
  each syscall in an `extern "sysv64"` function, so callers see ordinary
  SysV calls. Entry to a new thread is plain SysV ("Machine state at user
  entry").
- **Vector state.** No syscall takes an argument or returns a result in an
  x87, SSE or AVX register. A process that has not opted in cannot use
  those registers at all. For one that has, a syscall and a context switch
  preserve them (see "Vector state").

### Pointers into user memory

Every pointer and length a syscall takes (KOS-304):

- must describe a range inside the user range with no wrap-around, or the
  call fails with `InvalidAddress`;
- must be mapped in the caller's address space with the access the call
  needs (read for input, write for output), or the call fails with
  `InvalidAddress`. The whole range is checked before anything is read or
  written, so a failed call writes no partial output;
- is read **once**. The kernel copies the input into kernel memory and works
  on the copy, so changing the buffer concurrently cannot change what the
  kernel checked.

The kernel accesses user memory only through KOS-303's guarded helpers
(SMAP, ADR 0006).

### Check order

For capability operations, ADR 0007's per-operation order is authoritative.
For every syscall, the overall order is:

1. `InvalidSyscall`: the number is not in the syscall table.
2. `InvalidArgument`: an unused argument register is non-zero, or a used one
   has non-zero high bits beyond its width.
3. Capability checks, in ADR 0007's order: `InvalidSlot`, `EmptySlot`,
   `WrongType`, `InsufficientRights`.
4. Argument checks: `UndefinedRights`, `RightsNotSubset`, `BadgeAlreadySet`,
   `WindowNotSubset`, `InvalidArgument`.
5. User memory: `InvalidAddress`, including the calling thread's IPC buffer
   for IPC syscalls.
6. Destination and state: `SlotOccupied`, `InvalidState`, `AlreadyMapped`,
   `Busy`, `NoReplyPending`, `NotReady`.
7. Resources: `QuotaExceeded`.
8. Outcomes of blocking: `WouldBlock`, `Timeout`, `TransferRefused`,
   `Revoked`, `ObjectDestroyed`, `Cancelled`.

The first failing check is reported, and nothing changes (ADR 0007). The
host fuzz target of KOS-304 drives the dispatcher with arbitrary register
states and checks that every call either succeeds or returns one of these
codes.

## Syscall numbers

Numbers 0–127 are the v0 space. Any number not in this table, including 0,
fails with `InvalidSyscall`. "Rights" names ADR 0007's rights on the
capability in the argument shown. "Blocks" means the call can wait.

| No. | Name | Arguments a0–a5 | Results r0–r3 | Rights (ADR 0007) | Blocks |
|---|---|---|---|---|---|
| 1 | `cap_copy` | a0 source slot; a1 target-process slot or 0 for self; a2 destination slot; a3 rights | — | a0: `COPY`; a1: `CONTROL` | No |
| 2 | `cap_mint` | a0 source slot; a1 target-process slot or 0; a2 destination slot; a3 rights; a4 badge, or window offset; a5 0 for a badge, or window length | — | a0: `COPY`; a1: `CONTROL` | No |
| 3 | `cap_move` | a0 source slot; a1 target-process slot or 0; a2 destination slot | — | a1: `CONTROL` | No |
| 4 | `cap_delete` | a0 slot | — | Holding a0 | No |
| 5 | `cap_revoke` | a0 slot | — | Holding a0 | No |
| 6 | `cap_identify` | a0 slot | r0 type; r1 rights, plus bit 32 set if the original; r2 badge, or window offset; r3 window length | Holding a0 | No |
| 16 | `obj_create` | a0 process slot; a1 type code; a2 destination slot; a3 size in pages (`MemoryRegion`), else 0 | — | a0: `CREATE` | No |
| 17 | `proc_create` | a0 parent process slot; a1 fault endpoint slot; a2 destination slot for the process; a3 destination slot for its address space; a4 quota in bytes; a5 table size in slots | — | a0: `CREATE`; a1: `SEND`, `COPY` | No |
| 18 | `proc_kill` | a0 process slot | — | a0: `CONTROL` | No |
| 19 | `proc_status` | a0 process slot | r0 state; r1 exit cause; r2 exit status | a0: `CONTROL` | No |
| 20 | `proc_exit` | a0 exit status | Does not return | None | — |
| 24 | `thread_configure` | a0 thread slot; a1 entry `RIP`; a2 initial `RSP`; a3 IPC buffer address; a4 value for `RDI` at entry | — | a0: `CONTROL` | No |
| 25 | `thread_start` | a0 thread slot | — | a0: `CONTROL` | No |
| 26 | `thread_suspend` | a0 thread slot | — | a0: `CONTROL` | No |
| 27 | `thread_resume` | a0 thread slot | — | a0: `CONTROL` | No |
| 28 | `thread_set_priority` | a0 thread slot; a1 priority | — | a0: `CONTROL` | No |
| 29 | `thread_yield` | — | — | None | No |
| 32 | `as_map` | a0 address-space slot; a1 region slot; a2 virtual address; a3 page offset in the region's window; a4 page count; a5 access (`READ` 1, `WRITE` 2, `EXECUTE` 4) | — | a0: `CONTROL`; a1: each access asked for | No |
| 33 | `as_unmap` | a0 address-space slot; a1 virtual address; a2 page count | — | a0: `CONTROL` | No |
| 40 | `ep_send` | a0 endpoint slot; a1 timeout | — | a0: `SEND` (and `GRANT` to send capabilities) | Yes |
| 41 | `ep_call` | a0 endpoint slot; a1 timeout | — | a0: `SEND` (and `GRANT`) | Yes |
| 42 | `ep_recv` | a0 endpoint slot; a1 timeout | — | a0: `RECEIVE` | Yes |
| 43 | `ep_reply` | — | — | A pending reply, held because the thread received with `RECEIVE` | No |
| 44 | `ep_reply_recv` | a0 endpoint slot; a1 timeout | — | A pending reply, if any; a0: `RECEIVE` | Yes |
| 48 | `ntfn_signal` | a0 notification slot | — | a0: `SEND` | No |
| 49 | `ntfn_wait` | a0 notification slot; a1 timeout | r0 signal word | a0: `RECEIVE` | Yes |
| 50 | `ntfn_poll` | a0 notification slot | r0 signal word, or 0 | a0: `RECEIVE` | No |
| 56 | `irq_bind` | a0 IRQ slot; a1 notification slot, or 0 to unbind | — | a0: `CONTROL`; a1: `SEND` | No |
| 57 | `irq_ack` | a0 IRQ slot | — | a0: `CONTROL` | No |
| 58 | `ioport_enable` | a0 port-range slot; a1 first port, as an offset in the window; a2 port count | — | a0: `CONTROL` | No |
| 59 | `ioport_disable` | a0 port-range slot | — | a0: `CONTROL` | No |
| 64 | `log_write` | a0 log slot; a1 buffer address; a2 length, at most 256 | — | a0: `WRITE` | No |
| 65 | `log_read` | a0 log slot; a1 buffer address; a2 length; a3 cursor | r0 bytes written; r1 next cursor | a0: `READ` | No |
| 72 | `time_monotonic` | — | r0 nanoseconds | None | No |
| 73 | `entropy_status` | — | r0 entropy state | None | No |
| 74 | `entropy_get` | a0 buffer address; a1 length, at most 256 | — | None | No |

The syscalls marked "None" are exactly ADR 0007's list of operations that
need no capability. Every syscall's capability failures are ADR 0007's.
Further rules per group follow.

**Capabilities (1–6).** Exactly as ADR 0007, "Operations". `cap_mint`
distinguishes a badge from a window by a5: zero means a4 is a badge,
non-zero means (a4, a5) is a window.

**Objects and processes (16–20).** See "Process lifecycle". `obj_create`
accepts type codes 3 (`Thread`), 4 (`Endpoint`), 5 (`Notification`) and 6
(`MemoryRegion`); any other code fails with `InvalidArgument`. Processes are
created only by `proc_create`. A new thread is in state `Created`, has the
calling thread's priority, and belongs to the process named by a0.

**Threads (24–29).**

- `thread_configure` is allowed only while the thread is `Created` or
  `Suspended` (`InvalidState`). The IPC buffer address must be page-aligned
  (`InvalidArgument`). It is checked for mapping on each IPC call, not here.
- `thread_start` is allowed only on a configured, `Created` thread.
- `thread_suspend` on a thread blocked in IPC removes it from the wait. When
  it is resumed, that call returns `Cancelled`. A thread may suspend itself;
  this is how a thread ends in v0.
- `thread_set_priority` takes 0–255, higher runs first. A value above the
  calling thread's own priority fails with `InsufficientRights` (ADR 0007,
  C8).
- There is no `thread_exit` in v0. A thread that is finished suspends
  itself, and its process ends with `proc_exit`.

**Memory (32–33).** `as_map` maps whole pages. The virtual range must be
page-aligned, inside the user range and above the null guard (ADR 0006),
else `InvalidArgument`. If any page in it is already mapped, it fails with
`AlreadyMapped`. Writable together with executable fails with
`InvalidArgument` (W^X). Device-memory exclusivity failures return `Busy`
(ADR 0007). New page-table pages are charged to the process that owns the
address space (`QuotaExceeded`). `as_unmap` removes whatever mappings are in
the range and skips unmapped pages. It cannot fail on content.

**IPC (40–50).** See "IPC".

**Devices (56–59).** `irq_bind` replaces nothing: an IRQ already bound to
another notification fails with `Busy` until it is unbound. A device
interrupt masks its line and signals the bound notification with that
notification capability's badge. `irq_ack` unmasks it (ADR 0002).
`ioport_enable` sets the ports in the calling process's I/O permission
bitmap; `ioport_disable` clears every port enabled through that capability.
The details belong to ADR 0009 (KOS-401).

**Log, time and entropy (64–74).** See "Kernel log and console" and "Time
and entropy".

## Error codes

| Code | Name | Meaning |
|---|---|---|
| 0 | `Ok` | Success |
| 1 | `InvalidSyscall` | Unknown syscall number |
| 2 | `InvalidArgument` | Malformed argument, including a non-zero unused register |
| 3 | `InvalidAddress` | A user pointer or the IPC buffer is outside the user range or not mapped with the access needed |
| 4 | `InvalidSlot` | Slot index out of range, or slot 0 as a destination (ADR 0007) |
| 5 | `EmptySlot` | The slot holds no capability (ADR 0007) |
| 6 | `WrongType` | Wrong object type (ADR 0007) |
| 7 | `InsufficientRights` | A required right is missing (ADR 0007) |
| 8 | `UndefinedRights` | A right not defined for the type was requested (ADR 0007) |
| 9 | `RightsNotSubset` | A right not held by the source was requested (ADR 0007) |
| 10 | `BadgeAlreadySet` | The capability already has a badge (ADR 0007) |
| 11 | `WindowNotSubset` | Window empty or outside the source's window (ADR 0007) |
| 12 | `SlotOccupied` | Destination slot not empty (ADR 0007) |
| 13 | `QuotaExceeded` | The charged process's quota cannot cover it (ADR 0007) |
| 14 | `TransferRefused` | The receiver offered too few empty slots (ADR 0007) |
| 15 | `Revoked` | A blocked call was cancelled because a capability it used was deleted (ADR 0007) |
| 16 | `ObjectDestroyed` | A blocked call was cancelled because its object, or its peer, was destroyed (ADR 0007) |
| 17 | `Busy` | A device resource is in use elsewhere (ADR 0007) |
| 18 | `AlreadyMapped` | Part of the virtual range is already mapped |
| 19 | `Timeout` | The timeout expired |
| 20 | `WouldBlock` | A timeout of 0 was given and the call would have waited |
| 21 | `InvalidState` | The object is in the wrong state for the call |
| 22 | `NoReplyPending` | Nothing to reply to, or the caller has gone or given up |
| 23 | `Cancelled` | A blocked call was cancelled by `thread_suspend` |
| 24 | `NotReady` | Entropy is not ready, or is unavailable |

Codes are never reused with a different meaning, in any version.

## IPC

### Endpoints

An endpoint is a rendezvous point (ADR 0007). It stores no messages, only
queues of waiting threads, so kernel memory used by IPC does not grow with
traffic.

| Call | Behaviour |
|---|---|
| `ep_send` | Waits for a receiver, delivers the message, returns. No reply is expected |
| `ep_call` | Waits for a receiver, delivers the message with the `CALL` flag, then waits for the reply. The reply overwrites the caller's IPC buffer. The receiving thread now holds a **pending reply** for this caller |
| `ep_recv` | Waits for a sender and receives its message. Fails with `InvalidState` if the thread already holds a pending reply, so a server cannot silently drop a client (A4) |
| `ep_reply` | Delivers the reply to the thread holding the pending reply's caller, and clears it. Never blocks. Fails with `NoReplyPending` if there is none, or if the caller has been destroyed or has timed out. If the reply itself is at fault, for example with `TransferRefused`, the reply stays pending, and the server can reply again without capabilities |
| `ep_reply_recv` | `ep_reply` if a reply is pending, then `ep_recv`, as one call. A reply that cannot be delivered is dropped, and the receive goes ahead. It fails only for reasons `ep_recv` would. The caller of a dropped reply does not wait on: its `ep_call` fails with `TransferRefused` if it offered too few slots, and otherwise with `ObjectDestroyed` |

- **Queues** are first in, first out, per endpoint, for senders and for
  receivers (A5).
- **Timeouts** are relative, in nanoseconds. `0` means do not wait: fail
  with `WouldBlock` if no partner is waiting. `u64::MAX` means wait for
  ever. For `ep_call`, the timeout covers both the send and the wait for the
  reply. If it expires after the server has received the message, the call
  returns `Timeout`, and the server's later reply fails with
  `NoReplyPending`.
- **Peer death.** If a server's thread is destroyed while a client waits for
  its reply, or the endpoint is destroyed while threads wait on it, the
  waiting calls return `ObjectDestroyed` (KOS-306's acceptance test). If
  the capability a waiting thread used is revoked, its call returns
  `Revoked` (ADR 0007).
- **After a service restarts,** its clients can go on with the endpoint
  capability they have if `init` owns the endpoint and gives the service a
  capability with `RECEIVE`. A client whose call returned `ObjectDestroyed`
  calls again: if the endpoint is gone too, that call fails with
  `EmptySlot`.
- **Scheduling.** A call may switch directly to the receiver (KOS-306).
  Within that, the scheduling policy is ADR 0002's.
- **To sleep,** a thread waits with a timeout on a notification that
  nobody signals. v0 has no separate sleep call.

### The IPC buffer

Each thread has one IPC buffer: one page in its own address space, named by
`thread_configure`. On each IPC call, the kernel checks that it is mapped
read-write from a `MemoryRegion` (`InvalidAddress` otherwise; never an
`MmioRegion`). If a blocked thread's IPC buffer is unmapped (for example, by
revocation) before delivery, that thread's call fails with `InvalidAddress`,
and its partner keeps waiting.

| Offset | Size | Field | Type | Written by | Meaning |
|---|---|---|---|---|---|
| `0x000` | 8 | `label` | `u64` | Sender; kernel on delivery | Chosen by the sender. The kernel passes it through, except in kernel reports |
| `0x008` | 4 | `word_count` | `u32` | Sender; kernel on delivery | Number of data words, 0–64 |
| `0x00C` | 4 | `cap_count` | `u32` | Sender; kernel on delivery | Number of capabilities, 0–4 |
| `0x010` | 32 | `caps` | 4 × {`slot`: `u32`, `mode`: `u32`} | Sender; kernel on delivery | Sender: the slots to transfer, with mode `1` copy or `2` move. On delivery: the receiver's slots that now hold them, with mode `0` |
| `0x030` | 16 | `recv_slots` | `[u32; 4]` | Receiver | Empty slots offered for incoming capabilities, used in order. `0` offers nothing. Offered slots must be distinct |
| `0x040` | 8 | `badge` | `u64` | Kernel on delivery | The badge of the sender's endpoint capability |
| `0x048` | 4 | `flags` | `u32` | Kernel on delivery | Bit 0 `KERNEL`: a kernel report. Bit 1 `CALL`: the sender waits for a reply. Other bits zero |
| `0x04C` | 4 | `reserved0` | `u32` | Kernel on delivery | Zero |
| `0x050` | 176 | `reserved1` | `[u8; 176]` | — | Not read or written by the kernel in v0 |
| `0x100` | 512 | `data` | `[u64; 64]` | Sender; kernel on delivery | Data words. Only the first `word_count` are copied |
| `0x300` | 3328 | `user` | `[u8; 3328]` | — | Never read or written by the kernel. Free for the thread's own use |

- **Message bounds** (A2). `word_count` above 64 or `cap_count` above 4
  fails with `InvalidArgument`, before the sender waits. A message never
  needs more than one page, and larger data goes through a shared
  `MemoryRegion` (KOS-307).
- **What the kernel writes on delivery:** `label`, `word_count`,
  `cap_count`, `caps`, `badge`, `flags`, `reserved0` and the first
  `word_count` data words. Nothing else. Data words beyond `word_count` keep
  whatever the receiver left there.
- **Capability transfer** follows ADR 0007, "Transfer in an IPC message":
  it needs `GRANT` on the sender's endpoint capability (for a reply, on the
  capability the server received through), and is all or nothing. A reply
  may carry capabilities on the same terms.
- **A sender cannot set `KERNEL`.** `flags` is written only by the kernel,
  so a supervisor can tell a kernel report from a message a child forged.
- **Registers.** v0 passes no message words in registers (A3).

### Sharing memory with a client

**A service must not read or write memory that a less trusted process
owns.** When the owner deletes the region or ends, the region is unmapped
everywhere (ADR 0007), so any client could make the service fault, and a
fault stops the whole process (A6). The owner could also change the bytes
while the service checks them.

For a message that does not fit into the IPC buffer, the service owns the
memory:

1. The service creates the region and sends the client a copy with `READ`
   and `WRITE` in a reply. For that, the capability the service receives
   through needs `GRANT`.
2. The client maps the region, writes to it and calls the service.
3. The service revokes what is derived from its own capability
   (`cap_revoke`), which unmaps the region from the client, and only then
   reads it.

The service pays for the region, so it needs a limit for each client.

### Notifications

A notification holds one 64-bit word.

- `ntfn_signal` ORs the badge of the signalling capability into the word, or
  `1` if the capability is unbadged, and wakes one waiter if there is one.
- `ntfn_wait` returns the word and clears it, waiting first if it is zero.
- `ntfn_poll` returns the word and clears it, or returns 0 without waiting.
- Signals are coalesced: two signals with the same badge before a wait are
  seen once. A notification never runs out of space.
- A device interrupt bound with `irq_bind` signals exactly like
  `ntfn_signal` through the bound notification capability.

## Process lifecycle

```mermaid
stateDiagram-v2
    [*] --> Created: proc_create
    Created --> Running: thread_start (first thread)
    Running --> Faulted: CPU exception in any thread
    Running --> Dead: proc_exit, or proc_kill
    Created --> Dead: proc_kill
    Faulted --> Dead: proc_kill
    Dead --> [*]: original Process capability deleted
```

| Code | State | Meaning |
|---|---|---|
| 0 | `Created` | Created; no thread has started |
| 1 | `Running` | At least one thread has been started. Threads may be runnable, blocked or suspended |
| 2 | `Faulted` | A thread took a CPU exception. Every thread of the process is stopped. A fault report is queued |
| 3 | `Dead` | Torn down. Only the `Process` object remains, holding its exit cause and status |

### Create, fill and start

A creator P with `CREATE` on its own process:

1. calls `proc_create`. This creates the child's `Process` and
   `AddressSpace`, moves the requested quota from P to the child, sizes the
   child's empty table, and records the fault endpoint (ADR 0007, Create);
2. creates `MemoryRegion`s, maps them into its own address space and into
   the child's, and copies the ELF segments, a stack and a StartInfo page
   into them ("Initial user ABI");
3. places the child's initial capabilities into its table with `cap_copy`,
   `cap_mint` or `cap_move` through the child's `Process` capability
   (ADR 0007, placement), and unmaps the child's regions from its own
   address space;
4. creates a thread in the child (`obj_create` on the child's `Process`),
   configures it, and starts it with `thread_start`.

The kernel loads only `init` itself (KOS-308). Every other process is
loaded this way by `init` or by a process `init` gave `CREATE` to.
`fzkml-runtime` provides this sequence as one library call.

### Faults

When a user thread takes a CPU exception (a page fault, general-protection
fault, invalid opcode, divide error, or any other exception vector):

1. the faulting thread and every other thread of its process stop. Blocked
   IPC calls of those threads are cancelled, so their partners see the same
   results as for a destroyed thread (`ObjectDestroyed`);
2. the process enters `Faulted`;
3. a **FAULT report** is queued on the process's fault endpoint ("Reports");
4. nothing else happens until a holder of `CONTROL` calls `proc_kill`.

A supervisor restarts a service by killing it and creating a new process
(KOS-310). Resuming a faulted thread is not in v0 (A6).

Faults never reach the kernel's panic path. KOS-303's acceptance test (a
program that reads a kernel address, writes its own text or executes its
stack is terminated with the right fault report, and the kernel continues)
checks this.

### Exit, kill and teardown

`proc_exit(status)` from any thread, `proc_kill` by a holder of `CONTROL`,
or destruction of the `Process` object (ADR 0007), tears the process down
in this order:

1. The process stops accepting placements, thread starts and new objects.
2. Every thread of the process stops. Blocked calls are cancelled. Clients
   waiting on a reply from one of its threads get `ObjectDestroyed`.
3. Every slot of its table is deleted, each one cascading (ADR 0007).
4. Every object charged to it is destroyed, child processes first, so their
   teardown runs to completion before the parent's continues. Waiters on
   destroyed endpoints and notifications get `ObjectDestroyed`. Regions are
   unmapped from every address space.
5. Its address space is torn down. **Every frame it freed is zeroed before
   it returns to the free pool.** So is every kernel allocation that held
   its data: thread kernel stacks, saved registers, page-table pages and
   capability table storage. DMA frames are quarantined instead (ADR 0007,
   C7).
6. Its remaining quota returns to the parent's.
7. An **EXIT report** is queued on its fault endpoint, if the endpoint still
   exists and the copy the kernel holds was not revoked.
8. The process enters `Dead`. `proc_kill` returns only after steps 1–8 are
   complete; `proc_exit` never returns.

The `Dead` process keeps its exit cause and status for `proc_status` until
its original `Process` capability is deleted (ADR 0007, I7). `proc_kill` on
a process that is already `Dead` succeeds and does nothing.

**Erasure** is done at teardown, not left to the next allocation, so it
holds whether or not the frame is reused, and whatever ADR 0006 decides
about zeroing on allocation (A7). A `MemoryRegion` charged to another
process, and mapped here, is only unmapped. It belongs to that process and
is erased when it is destroyed.

### Reports

The kernel sends two kinds of message to a process's fault endpoint. Each
is delivered like a message from a sender queued on the endpoint, with
`flags.KERNEL` set, `flags.CALL` clear, no capabilities, and the badge of
the endpoint capability given at `proc_create`. A process has at most one
undelivered report: a newer one replaces an older one that has not been
received. If the endpoint is destroyed, or the kernel's copy of the
capability is revoked, reports are dropped.

**Report labels:**

| Label | Name | When |
|---|---|---|
| 1 | `FAULT` | The process entered `Faulted` |
| 2 | `EXIT` | The process entered `Dead` |

**FAULT data words** (`word_count` = 6):

| Word | Meaning |
|---|---|
| 0 | Cause: `1` = CPU exception (the only cause in v0) |
| 1 | Exception vector (for example 13 for #GP, 14 for #PF) |
| 2 | CPU error code, or 0 if the vector has none |
| 3 | `RIP` of the faulting instruction |
| 4 | Faulting address (`CR2`) for #PF, else 0 |
| 5 | Index of the faulting thread in its process: 0 for the first thread created, counting up. It is not a name and no syscall takes it |

**EXIT data words** (`word_count` = 2):

| Word | Meaning |
|---|---|
| 0 | Exit cause, as below |
| 1 | The status passed to `proc_exit`; 0 otherwise |

**Exit causes:**

| Code | Name | When |
|---|---|---|
| 1 | `Exited` | It called `proc_exit` |
| 2 | `Killed` | `proc_kill` |
| 3 | `Destroyed` | Its `Process` object was destroyed |

The same cause and status are returned by `proc_status` as r1 and r2.

### `init`

`init` has no supervisor and cannot be killed (ADR 0007). If any thread of
`init` faults, or `init` exits, the kernel writes
`INIT-EXIT <cause> <vector or status> <rip>` to the kernel log and to COM1,
and halts. The cause is a word, `exception`, `exit` or `killed`, because the
numbers of the FAULT and EXIT causes overlap. `<rip>` is 0 except for an
exception. In the QEMU harness's test configuration it then writes a
failure code to the `isa-debug-exit` port (ADR 0005), as for a BootInfo
rejection (ADR 0003).

## Initial user ABI

### Executable

Every process image is checked by `fzkml-elf` (KOS-102): by the kernel for
`init`, and by the loader in `init` or `fzkml-runtime` for everything else.
v0 accepts only:

- ELF64, little-endian, `EM_X86_64`, type **`ET_EXEC`**, statically linked:
  no `PT_INTERP`, no `PT_DYNAMIC`, no `PT_TLS` (A11);
- `PT_LOAD` segments page-aligned in file offset and virtual address,
  non-overlapping, never both writable and executable, and inside the user
  range above the null guard (ADR 0006);
- `e_entry` inside an executable segment;
- a `PT_GNU_STACK` header, if present, without the execute flag;
- for `init`, a total memory size within the bound `fzkml-elf` enforces.

Static PIE is not accepted, for the reasons ADR 0003 gives for the kernel.
`fzkml-runtime`'s linker script fixes a default base address (A13).

### Machine state at user entry

On the first instruction of a thread, whether it is a process's first
thread or a later one:

| State | Value |
|---|---|
| Privilege | Ring 3, 64-bit mode |
| `RIP` | The entry address: `e_entry` for the first thread, or as given to `thread_configure` |
| `RSP` | The stack address given to `thread_configure`, which the creator sets so that `RSP mod 16 = 8`, with 8 zero bytes at `RSP` (a null return address, as ADR 0003 requires of the kernel's entry) |
| `RDI` | First thread: the user virtual address of StartInfo. Other threads: the value given to `thread_configure` |
| Other general-purpose registers | Zero |
| `RFLAGS` | `IF` = 1, `DF` = 0, `TF` = 0, `AC` = 0, `IOPL` = 0; other defined bits clear |
| `FS` and `GS` bases | Zero (A11) |
| x87, SSE, AVX state, `MXCSR` | Off: using it faults (see "Vector state"). In a process that opted in, the initial state given there |
| Calling convention | The entry point is `extern "sysv64" fn(start: *const StartInfo) -> !`. It must not return |
| Mapped | The ELF segments with their permissions, the stack, the StartInfo page (read-only) and the IPC buffer (read-write). Nothing else is mapped by the kernel. For `init`, the kernel also leaves a 4 KiB unmapped guard page below the 64 KiB stack |

Zeroing the other registers means a child starts with no value from its
creator or the kernel.

### Vector state

The maintainer decided open question A1 on 2026-12-23: **opt-in, per
process.** "Vector state" is the x87, MMX, SSE and AVX registers with their
control and status registers, `MXCSR` included.

**Without opt-in,** the default and in v0 the only case:

- User code is built soft-float, like the kernel, for a target without SSE.
  A dependency that uses SSE on x86-64 must be built with that turned off,
  or it cannot be used.
- The kernel keeps x87, SSE and AVX disabled in `CR0` and `CR4` (KOS-303).
  An instruction that uses them raises `#UD` or `#NM` and is handled like
  any other fault in user code. The kernel's own code does not use them.
- Nothing is saved on a switch, because there is nothing to save.

**With opt-in,** which KOS-606 implements:

- The creator chooses it before the process's first thread starts. It holds
  for all its threads and cannot be changed afterwards. How it is asked for
  (a call, a right or a field) is an amendment to this ADR in the PR that
  implements it.
- Every thread starts with x87 control word `0x037F`, `MXCSR` `0x1F80` and
  all data registers zero, so it sees nothing of its creator or of another
  process.
- The kernel saves and restores the state eagerly, on every switch away
  from and to such a thread, with `XSAVE` and `XRSTOR` or their variants.
  It does not wait for the first use to fault: that leaves one process's
  registers in the CPU while another runs, where speculation can read them
  (CVE-2018-3665).
- Before a thread without opt-in runs, the instructions are disabled again.
  The registers must hold no other process's values by then.
- The memory for the state is charged to the process and erased at
  teardown, like the rest of its memory (A7).
- On a CPU without `XSAVE`, opting in fails. It never gives a process
  registers that the kernel does not save.

### StartInfo

A read-only area at the address in `RDI`, at most 64 KiB, built by the
creator (by the kernel for `init`). The kernel does not check a creator's
StartInfo: it is a contract between creator and child, and `fzkml-runtime`
validates it on entry.

**Header (64 bytes):**

| Offset | Size | Field | Type | Meaning |
|---|---|---|---|---|
| `0x00` | 8 | `magic` | `[u8; 8]` | ASCII `FZKSTART` |
| `0x08` | 4 | `abi_version` | `u32` | `0` in v0 |
| `0x0C` | 4 | `total_size` | `u32` | Header, entries and arguments; ≤ 65536 |
| `0x10` | 4 | `flags` | `u32` | Bit 0 `INIT`: this process is `init`. Bit 1 `ENTROPY_TEST`: the kernel runs the deterministic entropy test configuration. Other bits zero |
| `0x14` | 4 | `table_slots` | `u32` | Size of this process's capability table |
| `0x18` | 8 | `ipc_buffer_virt` | `u64` | The first thread's IPC buffer |
| `0x20` | 8 | `stack_virt` | `u64` | Lowest address of the first thread's stack |
| `0x28` | 8 | `stack_size` | `u64` | Its size in bytes |
| `0x30` | 4 | `caps_off` | `u32` | Offset of the capability entries; 8-aligned |
| `0x34` | 4 | `caps_count` | `u32` | Number of entries |
| `0x38` | 4 | `args_off` | `u32` | Offset of the argument bytes |
| `0x3C` | 4 | `args_len` | `u32` | Their length, ≤ 4096 |

**Capability entry (32 bytes)**, one for every non-empty slot at start, in
ascending order of the slots:

| Offset | Size | Field | Type | Meaning |
|---|---|---|---|---|
| `0x00` | 4 | `slot` | `u32` | Slot index |
| `0x04` | 4 | `type` | `u32` | Object type code (ADR 0007) |
| `0x08` | 4 | `rights` | `u32` | Rights at start |
| `0x0C` | 4 | `role` | `u32` | A creator-chosen tag, for example a manifest index. `0` for none. The kernel never reads it |
| `0x10` | 8 | `base` | `u64` | Device capabilities only: the physical address (`MmioRegion`), first port (`IoPortRange`) or GSI (`Irq`). Otherwise 0 |
| `0x18` | 8 | `length` | `u64` | Device capabilities only: bytes, ports, or 1. Otherwise 0 |

Offsets are from the start of StartInfo, so it contains no pointers
(ADR 0003). The argument bytes are opaque; `init`'s are the kernel command
line from BootInfo (ADR 0003).

**Well-known slots.** A convention between creators and `fzkml-runtime`,
not enforced by the kernel. ADR 0007 forbids the kernel from adding
anything to a new table.

| Slot | Contents | Typical rights |
|---|---|---|
| 0 | Always empty | — |
| 1 | The process's own `Process` | `CREATE` |
| 2 | Its own `AddressSpace` | `CONTROL` |
| 3 | Its first `Thread` | `CONTROL` |
| 4 | `KernelLog` | `WRITE` |
| 5 | An endpoint to its supervisor, for the service protocol of KOS-310 | `SEND` |
| 6–15 | Reserved for later conventions; empty | — |
| 16 onwards | Everything else, described by StartInfo entries | As granted |

A process without slot 1 cannot allocate memory. A process without slot 4
cannot log. That is a choice its creator made.

**What `init` receives from the kernel** (the authority ADR 0007 lists):
slots 1–4 with `COPY` added and, for slot 4, `READ` too; slot 5 empty; the
initramfs `MemoryRegion` (`READ`, `COPY`) at slot 16; and the device
capabilities from slot 17 onwards, one StartInfo entry each, with `base`
and `length` filled in.

## Time and entropy

### Time

- `time_monotonic` returns nanoseconds since the kernel started its clock
  (KOS-206). It never decreases, and does not wrap within 584 years.
- Resolution and accuracy are not promised by the ABI. KOS-206 records
  them for each machine.
- **There is no wall-clock syscall.** If wall-clock time is ever needed, it
  will be a user-space service that states where its time comes from. No
  verifier path may depend on it (KOS-311).
- Timeouts in IPC calls use the same clock.

### Entropy

**Entropy states** (`entropy_status`, r0):

| Code | State | `entropy_get` | How it is reached |
|---|---|---|---|
| 0 | `NotReady` | Fails with `NotReady` | Initial state when a source exists but has not yet met the readiness criterion (A8) |
| 1 | `Ready` | Returns output from the kernel's generator | From `NotReady`, once the criterion is met. Never goes back |
| 2 | `Unavailable` | Fails with `NotReady` | At boot, when the CPU reports neither `RDSEED` nor `RDRAND` and BootInfo has no firmware seed (ADR 0003, `entropy_flags`). Permanent for that boot |
| 3 | `TestDeterministic` | Returns deterministic output from a fixed, published seed | Only in the test configuration KOS-311 defines. Fixed for the whole boot, shown in the boot banner, in StartInfo (`ENTROPY_TEST`) and in the evidence record |

- **No weak output, ever.** Outside `TestDeterministic`, `entropy_get` either
  fills the whole buffer from a generator that met the readiness criterion,
  or fails and writes nothing.
- **Never blocks.** A caller that needs entropy and gets `NotReady` decides
  for itself whether to retry (with a timed wait) or give up. `Unavailable`
  tells it that retrying is pointless.
- **When entropy is unavailable, the system still runs.** Verification of
  pilot-a1 needs no entropy (KOS-311). Key generation and proving
  (KOS-409, KOS-508) fail with an explicit error, and an evidence record
  shows the state.
- At most 256 bytes per call (`InvalidArgument` above that).
- The generator, the mixing of sources and the readiness criterion are
  KOS-311's, within open question A8. The ABI fixes only the states and
  their behaviour.
- `entropy_get` and `entropy_status` need no capability (ADR 0007, C5).
  `RDRAND` and `RDSEED` remain available to ring 3 directly; nothing here
  vouches for what a process does with them.

## Kernel log and console

This answers ADR 0002's open question "Where does the console live after
boot?", with ADR 0002's recommended default.

- **The kernel keeps a log ring buffer** (64 KiB by default, A14) and
  mirrors it to COM1. COM1 stays kernel-owned and is never granted as an
  `IoPortRange` while the kernel logs to it (ADR 0007, C6).
- `log_write` appends one record of up to 256 bytes, through a `KernelLog`
  capability with `WRITE` (KOS-309: "logging over a console capability,
  not ambient output").
- **User records cannot pass for kernel records.** On the serial mirror,
  each user record is prefixed `user: `, and its control bytes are escaped,
  so it cannot forge a kernel diagnostic (`BOOTINFO-REJECT`, `INIT-EXIT`),
  a harness marker (ADR 0005) or a terminal escape sequence.
- **Records do not say which process wrote them.** The kernel has no names
  (ADR 0007). A service writes its own prefix, which is not evidence of
  origin. Lifecycle events that must be attributable are written by `init`
  (KOS-310), which knows whom it started.
- **The log is lines of text**, each as it is on the serial mirror, the
  kernel's and the programs' in the order they were printed. In a user
  record, printable ASCII stays as it is, a backslash becomes `\\`, and
  every other byte `\x` and two hex digits, a newline included. So one record
  is always one line.
- `log_read`, with `READ`, copies text from a cursor, at most 512 bytes in
  one call. A cursor counts the bytes since boot; reading starts at 0.
  r0 = 0 means that there is nothing new, and a cursor past the end is
  `InvalidArgument`. If the text at the cursor has been overwritten, reading
  goes on at the first whole line that is left. A reader sees that lines were
  lost when r1 − r0 is not the cursor it passed.
- **Tools that search the serial log for the kernel's lines or for harness
  markers must skip lines that start with `user: `.** The prefix and the
  escapes protect only a reader that heeds them.
- **An interactive console is a user-space service** (KOS-707), which would
  be granted a serial or framebuffer device of its own.

## Compatibility policy

- **v0 is unstable until gate G3 (KOS-318) passes.** Any change amends this
  ADR, or ADR 0007, in the same PR that changes `fzkml-abi`, the kernel,
  `fzkml-runtime` and `init`. `abi_version` stays 0, because every producer
  and consumer lives in this repository and changes together. This is ADR
  0003's rule for BootInfo before G1.
- **When G3 passes, the ABI is frozen as version 1.** `abi_version` becomes
  1, and the tables in force at that commit are copied into an amendment
  marked "v1, frozen".
- **After that,** a change that keeps v1 binaries working is allowed in v1:
  a new syscall number, a new flag bit or field in reserved space, a new
  error code returned only by new syscalls. Anything else is version 2. How
  long a kernel keeps supporting an older version is open question A12.
- **Never reused:** a syscall number, error code, object type code, rights
  bit, flag bit, report label or state code keeps its meaning in every
  version.
- **Unknown numbers always fail with `InvalidSyscall`,** so user space can
  probe for a syscall safely.

## Alternatives considered

| Alternative | Why not |
|---|---|
| **`int 0x80` or `sysenter`** | `syscall` is the 64-bit fast path and exists on every x86-64 CPU. One entry path is less unsafe code to review (KOS-008). |
| **Linux syscall numbers and semantics** | POSIX compatibility is out of scope (ADR 0001 D5), and Linux's ABI assumes ambient authority. |
| **Negative values in `RAX` for errors**, as Linux does | Mixes results and errors in one register, so every result's range has to avoid the error range. A separate status keeps both full-width. |
| **Buffered, asynchronous message queues in the kernel**, as in Mach | Kernel memory per message in flight, and queues that a sender can fill to exhaust a receiver. Rendezvous endpoints plus notifications need neither. |
| **Message words in registers** (seL4's fast path) | Faster for short messages, but a second format to specify, implement and fuzz. Deferred until G2 measures IPC latency (A3). |
| **Reply capabilities in the table**, as in seL4 MCS | Lets a server keep several replies pending. More ABI, and a client's fate then depends on a capability the server may lose. Deferred (A4). |
| **The kernel loads every process** | KOS-308 decided that the kernel loads only `init`. Loading in user space keeps the ELF parser for everything else out of ring 0. |
| **Zeroing only on allocation** | Leaves a dead process's data in free memory until reuse. Teardown erasure is what KOS-302 asks for (A7). |
| **Wall-clock time in the kernel** | Needs a trusted time source the kernel does not have, and invites verifier paths that depend on it. |
| **Blocking `entropy_get`** | Hides an unavailable source as a hang. An explicit state is testable and visible in evidence. |

## Open questions

Each has a recommended default, which applies unless the named owner
decides otherwise. A1 is decided.

| # | Question | Recommended default | Owner | Evidence needed | Needed before |
|---|---|---|---|---|---|
| A1 | What may user space assume about x87, SSE and AVX state? | **Decided 2026-12-23: per-process opt-in,** off by default (see "Vector state"). Not chosen: soft-float only, which rules out the SIMD backend (KOS-606), and saving the state for every process, which every switch would pay for | Maintainer | — | Decided; opt-in in KOS-606 |
| A2 | Message bounds | 64 data words and 4 capabilities | Session B | IPC latency and message-size use in G2 | v1 freeze (G3) |
| A3 | Message words in registers | None in v0 | Session B | G2 latency distribution | v1 freeze |
| A4 | Several pending replies per thread (reply objects) | No: one pending reply per thread; `ep_recv` with one pending fails | Session B, with Session C | A service that needs deferred replies | v1 freeze |
| A5 | Endpoint queue order | First in, first out | Session B | Priority inversion observed in G2 | G2 |
| A6 | Resuming a faulted thread | No; the supervisor kills and restarts | Maintainer | A need for demand paging, which ADR 0006 defers | v1 freeze |
| A7 | Erasure at teardown, and its cost | Eager zeroing of every freed frame and kernel allocation at teardown, whatever ADR 0006 does on allocation | Session B, with ADR 0006 | Teardown time for the largest G2 service | G2 |
| A8 | Entropy readiness criterion | `Ready` after 256 bits from `RDSEED`, or from `RDRAND` if `RDSEED` is absent, mixed with the firmware seed if present. The firmware seed alone also makes it `Ready`, and the evidence record says so | Maintainer, KOS-311 | Records for each state (KOS-311) | KOS-311 |
| A9 | A notification when entropy becomes ready | None; callers retry with a timed wait | Session B | — | KOS-409 |
| A10 | Generate `fzkml-abi` from these tables, or check it against them | Check: a test compares this ADR's and ADR 0007's tables with the crate | Maintainer | The test fails on a deliberately changed row | KOS-304 |
| A11 | Thread-local storage (`PT_TLS`, setting the `FS` base) | Not in v0 | Session C | A service that needs it | KOS-309 |
| A12 | Support window for an older ABI version after v1 | The kernel supports exactly one version until G6 | Maintainer | — | First change after G3 |
| A13 | User link address and null guard | Set in ADR 0006; `fzkml-runtime` links at the lowest address ADR 0006 allows for images | Session B, ADR 0006 | — | KOS-309 |
| A14 | Kernel log size and record size | 64 KiB ring, 256-byte records | Session B | Log loss in G2 runs | KOS-309 |
| A15 | Waiting for a message and a notification at once | Not in v0: a service with both, such as a driver with clients, uses two threads | Session B, with Sessions C and D | A driver for which two threads are too many | v1 freeze |
| A16 | Telling a process its quota and what is left of it | Not in v0: it learns the limit from `QuotaExceeded`. `proc_status` has r3 free for it | Session B, with Session C | A supervisor that has to log usage | v1 freeze |

## Consequences

- KOS-304 implements the register convention, the check order and the
  dispatch table from `fzkml-abi`, and fuzzes it on the host against the
  error table.
- KOS-303 implements the user entry state and teardown erasure, and
  keeps vector instructions disabled ("Vector state").
- KOS-606 implements opting in to vector state, and amends this ADR with how
  it is asked for.
- KOS-306 implements rendezvous endpoints, the IPC buffer layout, the
  timeout rules and `ObjectDestroyed` on peer death.
- KOS-309 wraps every syscall as an `extern "sysv64"` function, validates
  StartInfo, and provides the create-fill-start sequence.
- KOS-310's supervisor receives FAULT and EXIT reports, kills and restarts.
  It writes the attributable lifecycle log.
- KOS-311 implements the entropy states. Its three evidence records
  correspond to `Ready`, `NotReady`/`Unavailable` and `TestDeterministic`.
- Until G3, ABI changes are cheap and made in one PR. After G3, they cost a
  version.

## What this ADR does not decide

- The capability model, rights and the operations' semantics (ADR 0007).
- The user address range, the null guard and frame allocation (ADR 0006).
- Device capability details, the IOMMU and DMA (ADR 0009).
- How a process opts in to x87, SSE and AVX (KOS-606).
- The entropy generator's construction (KOS-311).
- `init`'s manifest format and restart policy (KOS-310).
- The interactive console (KOS-707).
