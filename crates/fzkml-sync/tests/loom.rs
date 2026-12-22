//! Loom models of `IrqSpinLock` and `OnceCell` (KOS-208).
//!
//! Run with:
//!
//! ```text
//! RUSTFLAGS="--cfg loom" cargo test -p fzkml-sync --release --test loom
//! ```
//!
//! Loom runs each model under every interleaving (and every permitted
//! weak-memory outcome) it can reach within its bounds, and fails on a data
//! race on a loom `UnsafeCell`, a deadlock, or a failed assertion.
#![cfg(loom)]

use fzkml_sync::{IrqSpinLock, OnceCell};
use loom::sync::Arc;
use loom::sync::atomic::{AtomicUsize, Ordering};
use loom::thread;

/// Two threads increment through the lock: no lost update, no race on the
/// data (Loom checks every access to the lock's `UnsafeCell`).
#[test]
fn irq_lock_mutual_exclusion() {
    loom::model(|| {
        let lock = Arc::new(IrqSpinLock::new(0usize));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let lock = Arc::clone(&lock);
                thread::spawn(move || {
                    let mut g = lock.lock();
                    *g += 1;
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(*lock.lock(), 2);
    });
}

/// Writes to data *outside* the lock, made inside the critical section, are
/// visible to the next holder: the lock's Release/Acquire pair orders them.
#[test]
fn irq_lock_publishes_writes() {
    loom::model(|| {
        let lock = Arc::new(IrqSpinLock::new(false));
        let side = Arc::new(AtomicUsize::new(0));
        let t = {
            let (lock, side) = (Arc::clone(&lock), Arc::clone(&side));
            thread::spawn(move || {
                let mut g = lock.lock();
                side.store(42, Ordering::Relaxed);
                *g = true;
            })
        };
        // One acquisition, no polling loop (Loom bounds every model). In
        // the interleavings where it runs after the writer, it must see the
        // side write too.
        let seen = *lock.lock();
        if seen {
            assert_eq!(side.load(Ordering::Relaxed), 42);
        }
        t.join().unwrap();
    });
}

/// `try_lock` never succeeds while another thread holds the lock, and the
/// interrupt flag (simulated per thread) is restored either way.
#[test]
fn irq_lock_try_lock() {
    loom::model(|| {
        let lock = Arc::new(IrqSpinLock::new(0usize));
        let t = {
            let lock = Arc::clone(&lock);
            thread::spawn(move || {
                if let Some(mut g) = lock.try_lock() {
                    *g += 1;
                }
                assert!(fzkml_sync::interrupts_enabled());
            })
        };
        {
            let mut g = lock.lock();
            *g += 10;
        }
        assert!(fzkml_sync::interrupts_enabled());
        t.join().unwrap();
        let v = *lock.lock();
        assert!(v == 10 || v == 11, "unexpected {v}");
    });
}

/// Two threads race to initialise: exactly one initialiser runs, both see
/// its value, and the value is fully written when they see it.
#[test]
fn once_cell_single_initialisation() {
    loom::model(|| {
        let cell = Arc::new(OnceCell::new());
        let runs = Arc::new(AtomicUsize::new(0));
        let handles: Vec<_> = (1..=2)
            .map(|i| {
                let (cell, runs) = (Arc::clone(&cell), Arc::clone(&runs));
                thread::spawn(move || {
                    let v = *cell.get_or_init(|| {
                        runs.fetch_add(1, Ordering::Relaxed);
                        i
                    });
                    assert_eq!(cell.get(), Some(&v));
                    v
                })
            })
            .collect();
        let seen: Vec<usize> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(seen[0], seen[1]);
        assert_eq!(runs.load(Ordering::Relaxed), 1);
    });
}

/// A reader that polls `get` concurrently with `set` sees either nothing or
/// the complete value, never a torn or uninitialised one.
#[test]
fn once_cell_get_races_set() {
    loom::model(|| {
        let cell = Arc::new(OnceCell::new());
        let t = {
            let cell = Arc::clone(&cell);
            thread::spawn(move || cell.get().copied())
        };
        assert_eq!(cell.set([7u64; 2]), Ok(()));
        match t.join().unwrap() {
            None => {}
            Some(v) => assert_eq!(v, [7, 7]),
        }
        assert_eq!(cell.set([1; 2]), Err([1; 2]));
    });
}
