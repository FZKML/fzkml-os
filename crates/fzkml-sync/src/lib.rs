//! Kernel synchronisation primitives (KOS-208).
//!
//! `no_std`, no `alloc`. Four types:
//!
//! | Type | What it is | Use it for |
//! |---|---|---|
//! | [`IrqSpinLock`] | Spinlock that disables interrupts on the local CPU while held | Data an interrupt handler also touches |
//! | [`SpinLock`] | Plain spinlock (wraps the `spin` crate's spin mutex) | Data never touched in interrupt context |
//! | [`OnceCell`] | Cell written once, then read without locking | Boot-time singletons |
//! | [`PerCpu`] | Placeholder for per-CPU data: one slot until SMP | Code that will need per-CPU state later |
//!
//! # Lock-ordering rule
//!
//! Every deadlock between spinlocks is a cycle in "holds A, waits for B".
//! These rules keep that graph acyclic. They bind every lock built from this
//! crate, in the kernel and anywhere else.
//!
//! 1. **One global order.** Each lock has a level, written next to its
//!    declaration as `// lock-order: N` with the reason. While holding a
//!    lock at level *N*, code may only acquire locks at levels strictly
//!    above *N*. Two locks never share a level unless they are never held
//!    together. Guards may be dropped in any order.
//! 2. **Interrupt context takes only `IrqSpinLock`.** A lock that is ever
//!    acquired by an interrupt or exception handler is an [`IrqSpinLock`],
//!    at every acquisition site, including the ones outside the handler.
//!    Otherwise the handler can interrupt the holder on the same CPU and
//!    spin forever. A plain [`SpinLock`] is never acquired in interrupt
//!    context.
//! 3. **No lock is held across a context switch, a blocking wait, or a
//!    return to user space.** A spinlock is held for a bounded, short
//!    section of kernel code. This is checked: each guard counts
//!    itself in a held-lock counter, and the scheduler calls
//!    [`assert_no_locks_held`] before it switches (see below).
//! 4. **No re-entry.** None of these locks is recursive. Acquiring a lock
//!    the current CPU already holds deadlocks. The same holds for a
//!    [`OnceCell`] whose initialiser reaches the same cell.
//! 5. **Once-cell initialisers take no lock that a waiter on the same cell
//!    may hold.** A CPU spinning on an initialising [`OnceCell`] while
//!    holding lock *L* deadlocks against an initialiser that needs *L*.
//!
//! Rule 1 is checked by review today. A lock registry that records levels
//! and checks them in debug builds is follow-up work once the kernel has
//! more than a handful of locks.
//!
//! # Locks held, preemption and context switches
//!
//! Every [`IrqSpinLockGuard`] and [`SpinLockGuard`] increments a held-lock counter when created and
//! decrements it when dropped. [`held_lock_count`] reads it,
//! [`check_no_locks_held`] returns an error if it is not zero and
//! [`assert_no_locks_held`] panics. The scheduler (KOS-209) calls
//! [`assert_no_locks_held`] immediately before every context switch.
//!
//! The kernel also reads the counter when the timer interrupts a thread: it
//! preempts only at zero. Otherwise a thread could be switched out while it
//! holds a [`SpinLock`], and a thread of higher priority would spin on it
//! forever. So the counter exists in release builds too, and a guard is
//! counted from **before** its lock is taken until after it is released.
//!
//! The counter is per CPU. Until the kernel has SMP it is a single counter
//! on the target. On the host, where these types are tested, a "CPU" is a
//! thread and the counter is thread-local. Guards are `!Send`, so a guard
//! cannot move to another CPU and unbalance it.
//!
//! # Interrupt masking
//!
//! On `x86_64` kernel builds (`target_arch = "x86_64"`, `target_os =
//! "none"`), [`IrqSpinLock`] reads `RFLAGS.IF` with `pushfq; pop`, then
//! executes `cli`; the guard executes `sti` on drop only if interrupts were
//! enabled before. Everywhere else (host tests, Loom), a per-thread flag
//! simulates `RFLAGS.IF`, so nesting and restore order can be tested. The
//! gate includes `target_os = "none"` because `cli` faults in user mode on
//! an `x86_64` host.
//!
//! # Loom
//!
//! Built with `RUSTFLAGS="--cfg loom"`, the atomics and `UnsafeCell` behind
//! [`IrqSpinLock`] and [`OnceCell`] come from `loom`, and
//! `tests/loom.rs` explores their interleavings. [`SpinLock`] is not
//! modelled: its atomics are inside `spin`, which Loom cannot see.
//!
//! # What this crate does not claim
//!
//! Loom checks the memory orderings of the code here under the C++11 model
//! it implements, within its bounded exploration. It does not show that the
//! interrupt-masking assembly is correct on hardware, that a lock is fair
//! (none of these is), or anything about code that uses these types.

#![no_std]

#[cfg(not(target_os = "none"))]
extern crate std;

mod held;
mod interrupts;
mod irq_lock;
mod once;
mod per_cpu;
mod prim;
mod raw;
mod spin_lock;

pub use held::{LocksHeld, assert_no_locks_held, check_no_locks_held, held_lock_count};
pub use interrupts::{interrupts_enabled, without_interrupts};
pub use irq_lock::{IrqSpinLock, IrqSpinLockGuard};
pub use once::OnceCell;
pub use per_cpu::PerCpu;
pub use spin_lock::{SpinLock, SpinLockGuard};
