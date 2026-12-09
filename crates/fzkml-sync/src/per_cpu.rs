//! Per-CPU data: a placeholder until the kernel runs on more than one CPU.

use core::fmt;

/// Data with one instance per CPU.
///
/// **Placeholder.** The kernel brings up one CPU, so this holds a single
/// slot and [`get`](Self::get) always returns it. When SMP arrives this
/// becomes an array indexed by the current CPU's ID (read through the
/// per-CPU base register), and code written against this API keeps
/// working. Write it as if each CPU had its own instance:
///
/// - only access the current CPU's instance;
/// - wrap state that interrupt handlers also touch in an
///   [`IrqSpinLock`](crate::IrqSpinLock), or use atomics; `PerCpu` itself
///   does no locking.
///
/// Requires `T: Sync` to be shared, so the placeholder is sound today even
/// though every "CPU" (every host thread) sees the same slot.
pub struct PerCpu<T> {
    slot: T,
}

impl<T> PerCpu<T> {
    /// Creates per-CPU data; every CPU's instance starts as `value`.
    pub const fn new(value: T) -> Self {
        Self { slot: value }
    }

    /// The current CPU's instance.
    #[inline]
    pub fn get(&self) -> &T {
        &self.slot
    }

    /// Number of per-CPU instances. One until SMP.
    #[inline]
    pub const fn cpu_count(&self) -> usize {
        1
    }
}

impl<T: fmt::Debug> fmt::Debug for PerCpu<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PerCpu")
            .field("cpus", &self.cpu_count())
            .field("current", &self.slot)
            .finish()
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn placeholder_has_one_slot() {
        static TICKS: PerCpu<AtomicU32> = PerCpu::new(AtomicU32::new(0));
        TICKS.get().fetch_add(1, Ordering::Relaxed);
        assert_eq!(TICKS.cpu_count(), 1);
        assert_eq!(TICKS.get().load(Ordering::Relaxed), 1);
    }
}
