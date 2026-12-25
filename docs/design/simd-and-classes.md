# SIMD state, SIMD backend and scheduling classes

Status: proposal for [#94](https://github.com/FZKML/fzkml-os/issues/94)
(KOS-606). **Not started, and it cannot be completed yet:** it needs #93 (the
model runtime) and #42 (SMP), and the scalar backend it is compared with does
not exist. The policy for vector state is decided, in ADR 0008 (A1). Only the
way to opt in is open: request R7 in [Open ABI decisions](abi-decisions.md).

## Vector state

- **At boot,** the kernel reads from CPUID whether `XSAVE` and AVX2 exist and
  how large the saved state is. It allows x87, SSE and AVX in `XCR0`, and
  nothing else: no AVX-512, no AMX.
- **Memory:** each thread of a process that opted in gets a 64-byte-aligned
  save area, charged to the process and erased when the thread ends. It is
  allocated in `obj_create`, so a switch never allocates or fails.
- **On a switch:**

  | From | To | Work |
  |---|---|---|
  | off | off | none, as today |
  | on | off | save; **load the initial state;** disable |
  | off | on | enable; restore |
  | on | on | save; restore |

  Loading the initial state is what empties the registers. ADR 0008 requires
  that they hold no other process's values when a thread without opt-in runs.
- **First run:** a prepared area with x87 control word `0x037F`, `MXCSR`
  `0x1F80` and zeros. With `XSAVEOPT` or `XSAVES`, the header must be right too,
  or a component is skipped and the previous thread's values stay.
- **`XSAVE` alone at first.** The compact forms save time and add states to
  reason about. Measure first.
- **The kernel stays soft-float.** An interrupt or system call without a switch
  does not touch the registers.
- **A thread that ends or is killed** is never saved again. The switch away
  from it still loads the initial state.
- **With SMP,** a thread's state is in one CPU's registers or in its area,
  never both, because the save is finished before the thread can be taken by
  another CPU.

**Tests**

| Test | Fails if |
|---|---|
| Two processes and two threads of one keep different values in all registers while they are preempted, 10,000 times | anything is lost or mixed |
| A thread's first read of every register | anything but the initial state is there |
| A process without opt-in runs after one with it, and executes SSE | it does not fault |
| Opt in when the process has a thread | it is not refused |
| CPU without `XSAVE` (`--cpu`) | the call does not fail with `NotReady` |
| No quota for the save area | the thread is created anyway, or something is left behind |
| Kill a thread that has values in its registers; the next one looks for them | they are found |

QEMU's TCG emulates AVX2 and does not speculate. So these tests show that the
switch is correct, and say nothing about CVE-2018-3665 on a real CPU.

## SIMD backend

This is for the runtime's issue owners. The kernel only makes it possible.

- One trait for a backend, with the scalar one as the reference. The runtime
  chooses once, at start, from CPUID **and** from whether its process opted in.
  CPUID alone is not enough: it reports AVX2 also where the kernel has it off.
- Draft ADR 0013 ([#182](https://github.com/FZKML/fzkml-os/pull/182)) proposes
  integers only. Then **SIMD and scalar results have to be identical,** and no
  tolerance is needed. If it is accepted with floating point, the tolerance is
  its decision.
- Order: 8-bit dot product, matrix product, then the requantisation. The last
  one is where rounding and saturation differ most easily.
- `core::arch` intrinsics are unsafe code: one module, on the allow-list, with
  safe functions that check lengths.
- Differential tests: random shapes that include 0, 1 and every remainder
  modulo the vector width; the extreme values of each type; unaligned slices.

## Scheduling classes

A class is a **range of priorities and a default budget.** The kernel does not
need to know names.

| Class | Priorities | Budget |
|---|---|---|
| Services, with `driver-manager` | 192–223 | none |
| Networking | 160–191 | limited |
| Verification | 128–159 | none |
| Inference | 64–95 | limited |
| Training | 32–63 | limited |
| Background | 1–31 | none: it gets what is left |

224–255 stay free. The numbers are placeholders: the supervisor assigns them.

**Priorities alone already keep inference from starving `verifyd`.** What is
left is the time in which the kernel does not switch: long calls under the
capability lock (mapping a large region, a large revocation), and a service of
high priority that works for inference. Both have to be in the measured bound.

**Budgets** are for the opposite case: a class above others, such as
networking, that never stops.

- A budget is `Q` of CPU time in each period `P`, for a **process**. Per
  thread, a process could escape by starting more threads.
- When it is used up, the process's threads run at priority 1 until the next
  period, and are not stopped. So the CPU is never idle while work exists.
- Time counts for the thread that runs. When a server works for a client, the
  server pays. Passing the time on to the client is not proposed for v0; the
  limit is documented.
- The accounting uses the clock at every switch, not the tick, or a thread that
  sleeps just before each tick would be free.

**How it is set:** in the call proposed in R7, with two more arguments for `Q`
and `P`. It needs `CONTROL` on the process, and may change at any time.
**This is a new ABI decision** and is needed only for #94.

**Tests**

- Host tests of `fzkml-sched` with budgets: random schedules against a model;
  no process gets more than `Q` in a period while another one with budget is
  ready.
- In the kernel: a process that never yields at priority 200 with 50% leaves a
  thread at 100 at least 45% of the time.
- **#94's acceptance test:** `verifyd` at its priority, with inference on
  every CPU. Record the delay from ready to running: median, 99%, 99.9% and
  maximum. Before the measurement, the maintainer sets the bound that counts as
  passed.

## What can be done before the prerequisites

| Part | Needs |
|---|---|
| Vector state in the kernel, on one CPU | the kernel stack merged, and R7 |
| Budgets in `fzkml-sched`, as a host-tested crate | #183 merged, and the maintainer's agreement to budgets for each process |
| Backend | #92 and #93 |
| Acceptance test | #42, #93 and `verifyd` |
