//! Debug-build detection of a lock held across a context switch (KOS-208).
//!
//! There is no scheduler yet (KOS-209). These tests stand in for it: they
//! call `assert_no_locks_held` where the scheduler will, immediately before
//! a context switch, and check that it fires while a guard is alive. The
//! same check runs in the kernel as `ktest.sync.lock-held-across-switch`.
#![cfg(all(debug_assertions, not(loom)))]

use fzkml_sync::{
    IrqSpinLock, LocksHeld, SpinLock, assert_no_locks_held, check_no_locks_held, held_lock_count,
};

/// What the scheduler will do before switching away from the current task.
fn context_switch() {
    assert_no_locks_held();
}

#[test]
fn no_locks_held_passes() {
    assert_eq!(held_lock_count(), 0);
    context_switch();
}

#[test]
fn counts_every_guard_and_returns_to_zero() {
    let a = IrqSpinLock::new(());
    let b = SpinLock::new(());
    let ga = a.lock();
    assert_eq!(held_lock_count(), 1);
    let gb = b.lock();
    assert_eq!(held_lock_count(), 2);
    assert_eq!(check_no_locks_held(), Err(LocksHeld { count: 2 }));
    drop(ga);
    drop(gb);
    assert_eq!(held_lock_count(), 0);
    assert_eq!(check_no_locks_held(), Ok(()));
    // A failed try_lock creates no guard and counts nothing.
    let g = a.lock();
    assert!(a.try_lock().is_none());
    assert_eq!(held_lock_count(), 1);
    drop(g);
    assert_eq!(held_lock_count(), 0);
}

#[test]
#[should_panic(expected = "1 spinlock guard(s) held across a context switch")]
fn irq_lock_held_across_switch_fires() {
    let lock = IrqSpinLock::new(0);
    let _guard = lock.lock();
    context_switch();
}

#[test]
#[should_panic(expected = "1 spinlock guard(s) held across a context switch")]
fn spin_lock_held_across_switch_fires() {
    let lock = SpinLock::new(0);
    let _guard = lock.lock();
    context_switch();
}

#[test]
fn counter_is_per_cpu() {
    // On the host a thread stands for a CPU: a lock held on one thread does
    // not count on another.
    let lock = SpinLock::new(());
    let _guard = lock.lock();
    std::thread::scope(|s| {
        s.spawn(|| assert_eq!(check_no_locks_held(), Ok(())));
    });
    assert_eq!(held_lock_count(), 1);
}
