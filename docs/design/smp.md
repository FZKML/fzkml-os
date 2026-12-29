# SMP

Status: proposal for [#42](https://github.com/FZKML/fzkml-os/issues/42)
(KOS-211). **Not started:** it needs #40 merged and #55 done, and is scheduled
after gate G2. The first physical target stays on one CPU until then.

## What changes for each part of the kernel

Today "one CPU" is an assumption in these places, on #187's branch:

| State | Now | With SMP |
|---|---|---|
| GDT, TSS, three IST stacks (`cpu.rs`) | static | per CPU. The IDT can stay shared |
| `KERNEL_RSP`, `USER_RSP` (`syscall.rs`) | static words | per CPU, reached with `swapgs` |
| Held-lock counter (`fzkml-sync`) | one counter | per CPU |
| Handler depth (`exceptions.rs`) | one counter | per CPU. Otherwise one CPU's interrupt makes an allocation on another panic |
| `sched::CPU` | constant 0 | the running CPU. `Scheduler` already has a queue for each CPU |
| Kernel log (`serial.rs`) | a taken lock means "I interrupted this line", so the line is printed without it | **wrong with two CPUs:** the lines would mix. Wait for the lock unless this CPU holds it |
| `invlpg` after an unmap (`vm.rs`) | enough | shootdown before a frame is freed |
| `diag::REPORTED`, stack bounds | static | bounds per CPU; the first CPU to panic reports and stops the others |
| Clock (`clock.rs`) | `LAST` keeps it monotonic | stays shared, and becomes contended. Prefer the HPET until the TSCs are shown to agree |

`PerCpu` in `fzkml-sync` becomes an array indexed through the `GS` base.
**`swapgs` is the riskiest new unsafe code:** NMI, machine check, debug and
double fault can arrive between ring 3's `GS` and the kernel's. Their entry
must read the `GS` base to decide, not the saved `CS`.

## Start-up

1. The kernel takes the list of CPUs from the MADT. It ignores disabled ones,
   and any beyond a fixed limit (proposed: 8).
2. It copies a 16-bit trampoline to a page below 1 MiB. **Prerequisite:** the
   loaders or `frames.rs` must keep one such page back. The trampoline is
   mapped executable only while CPUs start.
3. One CPU at a time: INIT, then up to two start-up messages; the new CPU loads
   its tables, enables the same protection features, and reports in.
4. A CPU that does not report within 100 ms is left out, and the boot log says
   so. It must not be able to wake up later, so it gets another INIT.
5. A CPU whose protection features differ from the first one's is left out.

## Scheduler

- One lock for each queue. A thread that wakes goes back to the CPU it ran on,
  unless another one is idle. Whoever makes a thread of higher priority ready
  on another CPU sends it an interrupt.
- An idle CPU takes a thread from the longest queue. There is no other
  balancing in the first version.
- Two queue locks are taken in order of CPU number.
- `preempt` and `resched` keep today's rule: no switch while a lock is held,
  and none owed afterwards. The tests `sched.irq-lock-release-switches` and
  `log.record-latency` check it, and must run on each CPU.

## TLB shootdown and revocation

ADR 0007 already fixes the guarantee: when `cap_revoke` returns, no CPU can use
what was revoked (C12). So the caller sends an interrupt and **waits** for
every CPU that has the address space loaded. For kernel mappings that is every
CPU.

**The deadlock to avoid:** a CPU that spins with interrupts off never answers.
Two rules prevent it:

- nobody waits for a shootdown while holding an `IrqSpinLock` or with
  interrupts off;
- a CPU that spins on an `IrqSpinLock` answers requests while it spins.

`proc_kill` returns only when its threads are gone. With SMP a thread may be
running on another CPU at that moment, so the kill interrupts it and waits
until it has left the address space.

The capability tables keep their one lock at first. It is simple, and it makes
revocation easy to reason about. #55's measurements decide when to split it.

## Interrupt routing

An I/O APIC register is reached through an index and a data register, so the
pair needs a lock. Device interrupts go to the first CPU at first. Each CPU has its own timer.
Reserved vectors: shootdown, reschedule, and stop for a panic.

## Steps

Each is a pull request of its own that passes on one CPU:

1. per-CPU state through `GS`, still with one CPU;
2. the log's lock and the panic path;
3. start the other CPUs and let them idle;
4. shootdown, with a test in which a second CPU uses a mapping while it is
   revoked;
5. run threads on every CPU;
6. balancing.

## Tests

- The whole in-kernel suite with 1, 2 and 4 virtual CPUs.
- Loom models of the shootdown request, and of a wake that races with a park.
- Kill, revoke and unmap while another CPU is in ring 3, in a system call, and
  copying from user memory.
- #42's stress test. Proposed length: 10 minutes for each CPU count.
- QEMU must run with `-accel tcg,thread=multi`; otherwise the CPUs take turns
  and races do not show. Even then, TCG does not show every reordering a real
  CPU allows, so a pass is evidence for the emulator only.

## Questions for the maintainer

1. A limit of 8 CPUs?
2. Is it acceptable to leave a CPU out and go on, as proposed, or should the
   boot stop?
