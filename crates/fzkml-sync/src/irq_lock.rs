//! Spinlock that disables local interrupts while held.

use core::fmt;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};

use crate::held::Token;
use crate::interrupts::{self, RestoreOnDrop, Saved};
use crate::prim::UnsafeCell;
use crate::raw::RawSpinLock;

/// A spinlock that disables interrupts on the local CPU while held.
///
/// Acquiring it saves the interrupt flag and disables interrupts *before*
/// spinning, so an interrupt handler on this CPU can never preempt the
/// holder and spin on the same lock. Dropping the guard releases the lock,
/// then restores the saved interrupt flag.
///
/// Use this for every lock that an interrupt handler may take (lock-ordering
/// rule 2 in the crate docs). Not recursive, not fair.
pub struct IrqSpinLock<T> {
    raw: RawSpinLock,
    data: UnsafeCell<T>,
}

// SAFETY: The lock owns its `T` and hands it out only to one holder at a
// time, so moving the lock to another thread moves the `T`: `T: Send` is
// exactly what that needs.
#[allow(unsafe_code)]
unsafe impl<T: Send> Send for IrqSpinLock<T> {}

// SAFETY: Through `&IrqSpinLock<T>`, a thread can only reach the `T` by
// acquiring `raw`, which admits one holder at a time, with Acquire/Release
// ordering between successive holders. So `&T`/`&mut T` are never used
// concurrently, and `T` only moves between threads, for which `T: Send`
// suffices (the same bound as `std::sync::Mutex`).
#[allow(unsafe_code)]
unsafe impl<T: Send> Sync for IrqSpinLock<T> {}

impl<T> IrqSpinLock<T> {
    /// Creates an unlocked lock holding `value`.
    #[cfg(not(loom))]
    pub const fn new(value: T) -> Self {
        Self {
            raw: RawSpinLock::new(),
            data: UnsafeCell::new(value),
        }
    }

    /// Creates an unlocked lock holding `value`.
    #[cfg(loom)]
    pub fn new(value: T) -> Self {
        Self {
            raw: RawSpinLock::new(),
            data: UnsafeCell::new(value),
        }
    }

    /// Disables local interrupts, then spins until the lock is acquired.
    pub fn lock(&self) -> IrqSpinLockGuard<'_, T> {
        let saved = interrupts::save_and_disable();
        self.raw.lock();
        IrqSpinLockGuard::new(self, saved)
    }

    /// Acquires the lock if it is free; otherwise returns `None` and leaves
    /// the interrupt flag as it was.
    pub fn try_lock(&self) -> Option<IrqSpinLockGuard<'_, T>> {
        let saved = interrupts::save_and_disable();
        if self.raw.try_lock() {
            Some(IrqSpinLockGuard::new(self, saved))
        } else {
            interrupts::restore(saved);
            None
        }
    }

    /// Whether some CPU holds the lock right now. Racy: for diagnostics only.
    pub fn is_locked(&self) -> bool {
        self.raw.is_locked()
    }

    /// Consumes the lock and returns the value.
    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }
}

impl<T: Default> Default for IrqSpinLock<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> fmt::Debug for IrqSpinLock<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IrqSpinLock")
            .field("locked", &self.is_locked())
            .finish_non_exhaustive()
    }
}

/// Holds an [`IrqSpinLock`]. Dropping it releases the lock, then restores
/// the interrupt flag. `!Send`: the saved interrupt state and the held-lock
/// count belong to the CPU that acquired it.
#[must_use = "dropping the guard releases the lock immediately"]
pub struct IrqSpinLockGuard<'a, T> {
    lock: &'a IrqSpinLock<T>,
    // Fields drop in this order, after `drop` below released the lock: no
    // longer counted, then interrupts restored. A pending interrupt runs at
    // once and preempts only if no lock is counted.
    _held: Token,
    _restore: RestoreOnDrop,
    _not_send: PhantomData<*const ()>,
}

impl<'a, T> IrqSpinLockGuard<'a, T> {
    fn new(lock: &'a IrqSpinLock<T>, saved: Saved) -> Self {
        Self {
            lock,
            _held: Token::acquire(),
            _restore: RestoreOnDrop(saved),
            _not_send: PhantomData,
        }
    }
}

impl<T> Deref for IrqSpinLockGuard<'_, T> {
    type Target = T;

    #[allow(unsafe_code)]
    fn deref(&self) -> &T {
        self.lock.data.with(|p| {
            // SAFETY: This guard exists only while `raw` is held by this
            // CPU, so no other `&T` or `&mut T` to the data exists outside
            // this guard; the returned borrow is tied to `&self`, so it ends
            // before the guard (and the lock) is released. `p` comes from
            // the lock's own `UnsafeCell`, so it is valid and aligned.
            unsafe { &*p }
        })
    }
}

impl<T> DerefMut for IrqSpinLockGuard<'_, T> {
    #[allow(unsafe_code)]
    fn deref_mut(&mut self) -> &mut T {
        self.lock.data.with_mut(|p| {
            // SAFETY: As in `deref`; in addition, `&mut self` guarantees
            // no other borrow through this guard is alive, so the `&mut T`
            // is unique.
            unsafe { &mut *p }
        })
    }
}

impl<T> Drop for IrqSpinLockGuard<'_, T> {
    fn drop(&mut self) {
        // Release before re-enabling interrupts (`_restore`), so a handler
        // that runs as soon as they are on finds the lock free.
        self.lock.raw.unlock();
    }
}

impl<T> fmt::Debug for IrqSpinLockGuard<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IrqSpinLockGuard").finish_non_exhaustive()
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;
    use crate::interrupts_enabled;

    #[test]
    fn disables_interrupts_while_held() {
        let lock = IrqSpinLock::new(1);
        assert!(interrupts_enabled());
        {
            let mut g = lock.lock();
            assert!(!interrupts_enabled());
            assert!(lock.is_locked());
            *g += 1;
        }
        assert!(interrupts_enabled());
        assert!(!lock.is_locked());
        assert_eq!(lock.into_inner(), 2);
    }

    #[test]
    fn nested_locks_restore_flag_only_at_outermost() {
        let a = IrqSpinLock::new(());
        let b = IrqSpinLock::new(());
        let ga = a.lock();
        let gb = b.lock();
        drop(gb);
        assert!(!interrupts_enabled(), "inner drop must not re-enable");
        drop(ga);
        assert!(interrupts_enabled());
    }

    #[test]
    fn try_lock_fails_when_held_and_keeps_flag() {
        let lock = IrqSpinLock::new(());
        let g = lock.lock();
        // Interrupts already off: a failed try_lock leaves them off.
        assert!(lock.try_lock().is_none());
        assert!(!interrupts_enabled());
        drop(g);
        assert!(interrupts_enabled());
        let g = lock.try_lock().expect("free");
        drop(g);
        assert!(interrupts_enabled());
    }

    #[test]
    fn contended_counter() {
        let lock = IrqSpinLock::new(0u64);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..10_000 {
                        *lock.lock() += 1;
                    }
                });
            }
        });
        assert_eq!(lock.into_inner(), 40_000);
    }
}
