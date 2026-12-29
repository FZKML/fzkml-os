//! Counting the spinlocks a CPU holds.
//!
//! Every lock guard holds a [`Token`], which increments the current CPU's
//! held-lock counter when created and decrements it when dropped. The
//! scheduler does not preempt a thread while the counter is not zero, in any
//! build, and checks that it is zero before it switches context. Loom builds
//! compile the counter out.

use core::fmt;
use core::marker::PhantomData;

/// The current CPU still holds spinlocks at a point where it must hold none,
/// such as a context switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocksHeld {
    /// How many lock guards are alive on this CPU.
    pub count: usize,
}

impl fmt::Display for LocksHeld {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} spinlock guard(s) held across a context switch",
            self.count
        )
    }
}

/// Returns an error if the current CPU holds any spinlock guard.
///
/// Loom builds always return `Ok(())`.
#[inline]
pub fn check_no_locks_held() -> Result<(), LocksHeld> {
    #[cfg(not(loom))]
    {
        let count = counter::get();
        if count != 0 {
            return Err(LocksHeld { count });
        }
    }
    Ok(())
}

/// Panics if the current CPU holds any spinlock guard.
///
/// The scheduler calls this immediately before every context switch
/// (lock-ordering rule 3 in the crate docs).
#[inline]
#[track_caller]
pub fn assert_no_locks_held() {
    if let Err(e) = check_no_locks_held() {
        panic!("{e}");
    }
}

/// Number of spinlock guards alive on the current CPU. While it is not
/// zero, the kernel does not preempt the running thread.
#[inline]
pub fn held_lock_count() -> usize {
    #[cfg(not(loom))]
    {
        counter::get()
    }
    #[cfg(loom)]
    {
        0
    }
}

/// Counts one held lock for as long as it lives. `!Send`: it must be
/// dropped on the CPU that created it.
pub(crate) struct Token {
    _not_send: PhantomData<*const ()>,
}

impl Token {
    #[inline]
    pub(crate) fn acquire() -> Self {
        #[cfg(not(loom))]
        counter::increment();
        Token {
            _not_send: PhantomData,
        }
    }
}

impl Drop for Token {
    #[inline]
    fn drop(&mut self) {
        #[cfg(not(loom))]
        counter::decrement();
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token")
    }
}

/// Kernel: one counter, because there is one CPU until SMP (it moves into
/// per-CPU storage then). Updated with interrupts possibly enabled, so it is
/// atomic: an interrupt handler's lock/unlock pair nests inside and leaves
/// the count as it found it.
#[cfg(all(not(loom), target_os = "none"))]
mod counter {
    use core::sync::atomic::{AtomicUsize, Ordering};

    static HELD: AtomicUsize = AtomicUsize::new(0);

    pub(super) fn get() -> usize {
        HELD.load(Ordering::Relaxed)
    }

    pub(super) fn increment() {
        HELD.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn decrement() {
        let before = HELD.fetch_sub(1, Ordering::Relaxed);
        debug_assert!(before != 0, "held-lock counter underflow");
    }
}

/// Host: each thread stands for a CPU.
#[cfg(all(not(loom), not(target_os = "none")))]
mod counter {
    use core::cell::Cell;

    std::thread_local! {
        static HELD: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn get() -> usize {
        HELD.with(Cell::get)
    }

    pub(super) fn increment() {
        HELD.with(|h| h.set(h.get() + 1));
    }

    pub(super) fn decrement() {
        HELD.with(|h| {
            let before = h.get();
            debug_assert!(before != 0, "held-lock counter underflow");
            h.set(before.wrapping_sub(1));
        });
    }
}
