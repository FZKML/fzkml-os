//! Once-initialised cell.

use core::fmt;
use core::mem::MaybeUninit;

use crate::prim::{AtomicU8, Ordering, UnsafeCell, spin_wait};

const EMPTY: u8 = 0;
const RUNNING: u8 = 1;
const READY: u8 = 2;

/// A cell written at most once, then read without locking.
///
/// The first caller of [`get_or_init`](Self::get_or_init) or
/// [`set`](Self::set) writes the value; concurrent callers spin until it is
/// ready, then all see the same value. Reads after that are one Acquire
/// load.
///
/// The initialiser must not reach the same cell (it would spin forever),
/// and must not take a lock that a CPU waiting on this cell may hold
/// (lock-ordering rule 5 in the crate docs). If the initialiser unwinds
/// (host only; the kernel aborts on panic), the cell returns to empty.
pub struct OnceCell<T> {
    state: AtomicU8,
    value: UnsafeCell<MaybeUninit<T>>,
}

// SAFETY: The cell owns its `T`; moving the cell moves the `T`, which
// `T: Send` permits.
#[allow(unsafe_code)]
unsafe impl<T: Send> Send for OnceCell<T> {}

// SAFETY: Through `&OnceCell<T>`, one thread may write the `T` (it then
// lives in, and is later dropped by, whichever thread owns the cell:
// `T: Send`), and every thread may get `&T` (`T: Sync`). The write happens
// only by the thread that moved `state` from EMPTY to RUNNING, and is
// published by the Release store of READY; readers hand out `&T` only after
// an Acquire load of READY. So no `&T` coexists with the write.
#[allow(unsafe_code)]
unsafe impl<T: Send + Sync> Sync for OnceCell<T> {}

impl<T> OnceCell<T> {
    /// Creates an empty cell.
    #[cfg(not(loom))]
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(EMPTY),
            value: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }

    /// Creates an empty cell.
    #[cfg(loom)]
    pub fn new() -> Self {
        Self {
            state: AtomicU8::new(EMPTY),
            value: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }

    /// The value, if the cell has been initialised.
    #[inline]
    pub fn get(&self) -> Option<&T> {
        if self.state.load(Ordering::Acquire) == READY {
            Some(self.ready_ref())
        } else {
            None
        }
    }

    /// Whether the cell has been initialised.
    #[inline]
    pub fn is_initialized(&self) -> bool {
        self.state.load(Ordering::Acquire) == READY
    }

    /// Returns the value, initialising it with `f` first if the cell is
    /// empty. If another CPU is initialising it, spins until that finishes.
    pub fn get_or_init(&self, f: impl FnOnce() -> T) -> &T {
        let mut f = Some(f);
        loop {
            match self
                .state
                .compare_exchange(EMPTY, RUNNING, Ordering::Acquire, Ordering::Acquire)
            {
                Ok(_) => {
                    let Some(f) = f.take() else {
                        // This thread wins the EMPTY -> RUNNING exchange at
                        // most once: it then returns, or unwinds.
                        unreachable!("initialiser already taken");
                    };
                    let reset = ResetOnUnwind(&self.state);
                    let value = f();
                    core::mem::forget(reset);
                    self.write(value);
                    self.state.store(READY, Ordering::Release);
                    return self.ready_ref();
                }
                Err(READY) => return self.ready_ref(),
                Err(_) => {
                    while self.state.load(Ordering::Acquire) == RUNNING {
                        spin_wait();
                    }
                }
            }
        }
    }

    /// Initialises the cell with `value`. Returns `Err(value)` if it was
    /// already initialised (waiting first if another CPU is initialising
    /// it).
    pub fn set(&self, value: T) -> Result<(), T> {
        let mut value = Some(value);
        self.get_or_init(|| match value.take() {
            Some(v) => v,
            None => unreachable!("set's value taken twice"),
        });
        match value {
            None => Ok(()),
            Some(v) => Err(v),
        }
    }

    /// Writes the value. Caller: the thread that moved `state` from EMPTY to
    /// RUNNING, before it stores READY.
    #[allow(unsafe_code)]
    fn write(&self, value: T) {
        self.value.with_mut(|p| {
            // SAFETY: Only the thread that won EMPTY -> RUNNING calls this,
            // once, before READY is published; until then no other thread
            // reads `value` (readers wait for READY), so this write is
            // exclusive. `p` comes from the cell's own `UnsafeCell`, so it is
            // valid and aligned. The slot held no initialised `T` (state was
            // EMPTY), so overwriting it leaks nothing.
            unsafe { p.write(MaybeUninit::new(value)) }
        });
    }

    /// The value. Caller: has observed READY with Acquire ordering (or set
    /// it on this thread).
    #[allow(unsafe_code)]
    fn ready_ref(&self) -> &T {
        let slot: &MaybeUninit<T> = self.value.with(|p| {
            // SAFETY: `p` is valid and aligned (it is the cell's own
            // storage). The caller observed READY, after which the slot is
            // never written again while `&self` is alive, so a shared borrow
            // for the lifetime of `&self` does not alias a write.
            unsafe { &*p }
        });
        // SAFETY: READY is stored with Release only after `write`
        // initialised the slot, and the caller observed READY with Acquire
        // (or is the writer), so the slot holds an initialised `T`.
        unsafe { slot.assume_init_ref() }
    }
}

impl<T> Default for OnceCell<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Drop for OnceCell<T> {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // `&mut self`: no other thread can be using the cell.
        if self.state.load(Ordering::Acquire) != READY {
            return;
        }
        self.value.with_mut(|p| {
            // SAFETY: `p` is the cell's own valid, aligned storage, and
            // `&mut self` means nothing else borrows it.
            let slot: &mut MaybeUninit<T> = unsafe { &mut *p };
            // SAFETY: State is READY, so the slot holds an initialised `T`;
            // it is dropped exactly once, here, as the cell is destroyed.
            unsafe { slot.assume_init_drop() }
        });
    }
}

impl<T: fmt::Debug> fmt::Debug for OnceCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("OnceCell").field(&self.get()).finish()
    }
}

/// Returns the cell to EMPTY if the initialiser unwinds.
struct ResetOnUnwind<'a>(&'a AtomicU8);

impl Drop for ResetOnUnwind<'_> {
    fn drop(&mut self) {
        self.0.store(EMPTY, Ordering::Release);
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn initialises_once() {
        let cell = OnceCell::new();
        assert_eq!(cell.get(), None);
        assert_eq!(*cell.get_or_init(|| 1), 1);
        assert_eq!(*cell.get_or_init(|| 2), 1);
        assert_eq!(cell.set(3), Err(3));
        assert_eq!(cell.get(), Some(&1));
    }

    #[test]
    fn set_then_get() {
        let cell = OnceCell::new();
        assert_eq!(cell.set(7), Ok(()));
        assert!(cell.is_initialized());
        assert_eq!(cell.get(), Some(&7));
    }

    #[test]
    fn concurrent_initialisers_run_once() {
        let cell = OnceCell::new();
        let runs = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for i in 0..8 {
                let (cell, runs) = (&cell, &runs);
                s.spawn(move || {
                    let v = *cell.get_or_init(|| {
                        runs.fetch_add(1, Ordering::Relaxed);
                        i
                    });
                    assert_eq!(Some(&v), cell.get());
                });
            }
        });
        assert_eq!(runs.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn drops_value_once() {
        let drops = AtomicUsize::new(0);
        struct D<'a>(&'a AtomicUsize);
        impl Drop for D<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        {
            let cell = OnceCell::new();
            assert!(cell.set(D(&drops)).is_ok());
            // The rejected value is dropped by the caller.
            assert!(cell.set(D(&drops)).is_err());
            assert_eq!(drops.load(Ordering::Relaxed), 1);
        }
        assert_eq!(drops.load(Ordering::Relaxed), 2);
        drop(OnceCell::<D<'_>>::new()); // empty: drops nothing
        assert_eq!(drops.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn unwinding_initialiser_leaves_cell_empty() {
        let cell = OnceCell::new();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cell.get_or_init(|| panic!("init failed"));
        }));
        assert!(r.is_err());
        assert_eq!(cell.get(), None);
        assert_eq!(*cell.get_or_init(|| 5), 5);
    }
}
