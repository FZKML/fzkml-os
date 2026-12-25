# Open ABI decisions

Status: requests to the maintainer, not decisions. For
[#45](https://github.com/FZKML/fzkml-os/issues/45). It lists where the kernel
pull requests had to choose something that ADR 0007 or ADR 0008 does not say.

**How to use it:** answer each request with "as proposed" or with the other
option. S02 then puts the answer in the ADR, and changes the code if needed.

## Already answered

[#194](https://github.com/FZKML/fzkml-os/pull/194) is merged, so its answers
are in ADR 0008. [#196](https://github.com/FZKML/fzkml-os/pull/196) waits for
a merge and needs no unsafe-code signature. The tests of the kernel's part are
on the branches of the kernel pull requests.

| Question | Contract | Where | Regression test |
|---|---|---|---|
| Who owns a buffer shared with a service | The service. It revokes the client's copy before it reads | [#194](https://github.com/FZKML/fzkml-os/pull/194) | `shm.service-owns-the-buffer`, on #191's branch: the client faults, the bytes stay, the service pays. With the client as owner, the client's end faults the service |
| `ep_reply` fails because of the reply | The reply stays pending; the server can answer again | #194 | `a_reply_carries_capabilities_by_the_receiving_capability` (host) |
| `ep_reply_recv` cannot deliver the reply | It is dropped; the client's call fails with `TransferRefused` or `ObjectDestroyed` | #194 | `a_dropped_reply_does_not_leave_the_client_waiting` (host) |
| Exit causes | 1 `Exited`, 2 `Killed`, 3 `Destroyed` | #194 | `adr_tables.rs`. `process.rs`, in #186, has to use `ExitCause` in place of the numbers |
| Order of the slots in StartInfo | Ascending | #194 | The test `init` compares the whole list |
| Vector state | Off, and opt-in per process | [#196](https://github.com/FZKML/fzkml-os/pull/196) | `user.faults-are-reported` runs SSE and x87 instructions, which fault |

## Requests

### R1. When is a message read?

- **Question:** may a sender change its IPC buffer while it waits?
- **Proposed:** the kernel copies the message when the call is made. Later
  changes have no effect.
- **Other option:** copy at delivery. It saves a copy when nobody is waiting,
  but another thread of the sender could change the message after its
  capabilities were checked.
- **Now:** as proposed (#190). **Test:**
  `ipc.message-is-read-at-the-call`: the buffer is overwritten while the sender
  waits, and the receiver gets the old words.

### R2. How many reports of dead processes does an endpoint keep?

- **Question:** a destroyed process no longer pays for its undelivered report.
  How many may wait?
- **Proposed:** 16 for each endpoint; the oldest is dropped first. A
  supervisor learns what it missed from `proc_status`, which fails with
  `EmptySlot` for a process that is gone.
- **Other option:** charge the holder of the endpoint. Nothing is lost, but a
  child's end could then fail for lack of its supervisor's quota.
- **Now:** as proposed. **Test:** `reports_end_with_the_endpoint_or_its_capability` (host).

### R3. Does a revocation withdraw the report of a process that is already gone?

- **Question:** ADR 0008 drops reports when the kernel's copy of the fault
  endpoint capability is revoked. After the process is destroyed, that copy
  no longer exists.
- **Proposed:** the report stays and is delivered. It tells only what the
  supervisor asked for.
- **Other option:** remember the capability for each such report.
- **Now:** as proposed. **Test:** the same host test as R2.

### R4. May `as_unmap` fail for lack of quota?

- **Question:** a hole in the middle of a mapping needs one more record of
  64 bytes. ADR 0008 says the call cannot fail on content.
- **Proposed:** yes, with `QuotaExceeded`, and nothing is unmapped. A caller
  that must succeed unmaps from an end, or the whole mapping.
- **Other option:** charge every mapping for a second record in advance. Then
  the call cannot fail for this reason, and every mapping costs 64 bytes more.
- **Now:** as proposed (#191). **Test:** `shm.unmap-without-quota`: with 32
  bytes left, a hole is refused and nothing changes; an unmap from the end
  works.

### R5. When are page tables credited back?

- **Question:** does a process get its quota back when it unmaps everything?
- **Proposed:** no, only when the address space ends. The charge is bounded by
  the range the process has used.
- **Other option:** free empty tables on unmap, as the kernel does for its
  heap. That is fairer to long-running services, and it needs a TLB
  shootdown with SMP.
- **Now:** as proposed. **Test:** `shm.memory-comes-back` covers the end of the
  space only.

### R6. Which error for a mapping without `READ`, or outside the window?

- **Proposed:** `InvalidArgument` without `READ`, because the CPU cannot refuse
  the read; `WindowNotSubset` outside the window.
- **Now:** as proposed. **Test:** `shm.calls-from-ring3`.

### R7. How does a process opt in to vector state?

- **Question:** #196 leaves this to KOS-606. All six arguments of
  `proc_create` are in use.
- **Proposed:** a new call, number 21, `proc_configure(process, flags)`, which
  needs `CONTROL`. Bit 0 is vector state. It fails with `InvalidState` once the
  process has a thread, so that each thread's save area is charged when the
  thread is created. It fails with `InvalidArgument` for any other bit, and
  with `NotReady` on a CPU without `XSAVE`. ADR 0008 has that error for
  entropy only, so its description would grow.
- **Other option:** a flag in the upper half of `proc_create`'s table size,
  which must be zero today. No new call, but two meanings in one argument.
- **Now:** neither. **Test:** in
  [SIMD and scheduling classes](simd-and-classes.md).

### R8. Do open questions A15 and A16 stay closed for v0?

- **A15, waiting for a message and a notification at once. Proposed:** no. A
  driver with clients uses two threads. The signal is not lost while no thread
  waits (`signals_are_joined_and_never_lost`).
- **A16, a process's own quota. Proposed:** no. When a supervisor needs it, r3
  of `proc_status` gives the bytes left, which breaks no caller because r3 is
  zero today. **Test then:** the value falls by a region's size when the
  process creates it, and comes back when it deletes it.

### R9. Is A8's text wrong, or the code?

- **Question:** A8 says entropy is `Ready` after 256 bits. The generator takes
  384: a 256-bit seed and a 128-bit nonce.
- **Proposed:** change the text to 384. The code asks for more, not less.

### R10. What does a call on an object the kernel does not support yet return?

- **Question:** `irq_bind` and the other device calls check their
  capabilities, and then fail with `InvalidState`, which ADR 0008 does not list
  for them.
- **Proposed:** leave it until [#64](https://github.com/FZKML/fzkml-os/issues/64)
  implements them, and do not document it. No process holds such a capability
  before then.
