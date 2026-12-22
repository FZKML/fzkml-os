//! Test-and-test-and-set lock word, built on [`crate::prim`] so Loom can
//! model it. Not fair.

use crate::prim::{AtomicBool, Ordering, spin_wait};

#[derive(Debug)]
pub(crate) struct RawSpinLock {
    locked: AtomicBool,
}

impl RawSpinLock {
    #[cfg(not(loom))]
    pub(crate) const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
        }
    }

    #[cfg(loom)]
    pub(crate) fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
        }
    }

    /// Acquire ordering on success: everything the previous holder wrote
    /// before [`unlock`](Self::unlock) is visible to the new holder.
    #[inline]
    pub(crate) fn try_lock(&self) -> bool {
        self.locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    #[inline]
    pub(crate) fn lock(&self) {
        while !self.try_lock() {
            // Wait with plain loads, so the cache line stays shared until
            // the lock looks free.
            while self.locked.load(Ordering::Relaxed) {
                spin_wait();
            }
        }
    }

    /// Release ordering: publishes the critical section's writes to the
    /// next holder. Only the current holder may call this.
    #[inline]
    pub(crate) fn unlock(&self) {
        self.locked.store(false, Ordering::Release);
    }

    #[inline]
    pub(crate) fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }
}
