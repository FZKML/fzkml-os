//! Plain spinlock: the `spin` crate's spin mutex, plus held-lock counting.

use core::fmt;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};

use crate::held::Token;

/// A plain spinlock. Does not touch the interrupt flag.
///
/// Never acquire one in interrupt context, nor a lock that interrupt
/// context also takes: use [`IrqSpinLock`](crate::IrqSpinLock) for those
/// (lock-ordering rule 2 in the crate docs). Not recursive, not fair.
///
/// Wraps `spin::mutex::SpinMutex`, whose atomics Loom cannot see, so this
/// type is not part of the Loom models.
pub struct SpinLock<T> {
    inner: spin::mutex::SpinMutex<T>,
}

impl<T> SpinLock<T> {
    /// Creates an unlocked lock holding `value`.
    pub const fn new(value: T) -> Self {
        Self {
            inner: spin::mutex::SpinMutex::new(value),
        }
    }

    /// Spins until the lock is acquired.
    pub fn lock(&self) -> SpinLockGuard<'_, T> {
        // Counted first: an interrupt between the two must not preempt.
        let held = Token::acquire();
        SpinLockGuard::new(self.inner.lock(), held)
    }

    /// Acquires the lock if it is free.
    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
        let held = Token::acquire();
        self.inner.try_lock().map(|g| SpinLockGuard::new(g, held))
    }

    /// Whether some CPU holds the lock right now. Racy: for diagnostics only.
    pub fn is_locked(&self) -> bool {
        self.inner.is_locked()
    }

    /// Consumes the lock and returns the value.
    pub fn into_inner(self) -> T {
        self.inner.into_inner()
    }
}

impl<T: Default> Default for SpinLock<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> fmt::Debug for SpinLock<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpinLock")
            .field("locked", &self.is_locked())
            .finish_non_exhaustive()
    }
}

/// Holds a [`SpinLock`]; dropping it releases the lock. `!Send`: the
/// held-lock count belongs to the CPU that acquired it.
#[must_use = "dropping the guard releases the lock immediately"]
pub struct SpinLockGuard<'a, T> {
    // Fields drop in this order: released, then no longer counted.
    inner: spin::mutex::SpinMutexGuard<'a, T>,
    _held: Token,
    _not_send: PhantomData<*const ()>,
}

impl<'a, T> SpinLockGuard<'a, T> {
    fn new(inner: spin::mutex::SpinMutexGuard<'a, T>, held: Token) -> Self {
        Self {
            inner,
            _held: held,
            _not_send: PhantomData,
        }
    }
}

impl<T> Deref for SpinLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<T> DerefMut for SpinLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

impl<T> fmt::Debug for SpinLockGuard<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpinLockGuard").finish_non_exhaustive()
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;
    use std::vec::Vec;

    #[test]
    fn excludes_and_leaves_interrupts_alone() {
        let lock = SpinLock::new(Vec::<u32>::new());
        {
            let mut g = lock.lock();
            g.push(1);
            assert!(crate::interrupts_enabled());
            assert!(lock.try_lock().is_none());
        }
        assert!(lock.try_lock().is_some());
        assert_eq!(lock.into_inner(), [1]);
    }

    #[test]
    fn contended_counter() {
        let lock = SpinLock::new(0u64);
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
