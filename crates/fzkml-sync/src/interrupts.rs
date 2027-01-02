//! Local interrupt masking.
//!
//! Kernel builds on `x86_64` use `RFLAGS.IF` through inline assembly. Every
//! other build (host tests, Loom) simulates the flag per thread, starting
//! enabled.

/// Interrupt state saved by [`save_and_disable`], restored by [`restore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) struct Saved {
    was_enabled: bool,
}

/// Disables interrupts on the local CPU and returns whether they were
/// enabled.
#[inline]
pub(crate) fn save_and_disable() -> Saved {
    let was_enabled = arch::enabled();
    if was_enabled {
        arch::disable();
    }
    Saved { was_enabled }
}

/// Re-enables interrupts if they were enabled when `saved` was taken.
///
/// Saves must be restored in reverse order (guards do this by being
/// dropped in reverse order of creation). Restoring out of order can
/// re-enable interrupts while an inner section still expects them off.
#[inline]
pub(crate) fn restore(saved: Saved) {
    if saved.was_enabled {
        arch::enable();
    }
}

/// Whether interrupts are enabled on the local CPU.
#[inline]
pub fn interrupts_enabled() -> bool {
    arch::enabled()
}

/// Runs `f` with interrupts disabled on the local CPU, then restores the
/// previous state.
#[inline]
pub fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
    let saved = save_and_disable();
    // Restore even if `f` unwinds (host tests; the kernel aborts on panic).
    let _restore = RestoreOnDrop(saved);
    f()
}

/// Calls [`restore`] when dropped.
pub(crate) struct RestoreOnDrop(pub(crate) Saved);

impl Drop for RestoreOnDrop {
    fn drop(&mut self) {
        restore(self.0);
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none", not(loom)))]
mod arch {
    use core::arch::asm;

    /// `RFLAGS.IF`, bit 9.
    const IF: u64 = 1 << 9;

    #[inline]
    #[allow(unsafe_code)]
    pub(super) fn enabled() -> bool {
        let rflags: u64;
        // SAFETY: `pushfq; pop` reads RFLAGS into a general register. It
        // pushes one quadword and pops it again, so the stack pointer is
        // unchanged afterwards (hence no `nostack`). It reads no memory the
        // compiler knows about and changes no status flags. Reading RFLAGS
        // is permitted at every privilege level.
        unsafe {
            asm!("pushfq", "pop {}", out(reg) rflags, options(nomem, preserves_flags));
        }
        rflags & IF != 0
    }

    #[inline]
    #[allow(unsafe_code)]
    pub(super) fn disable() {
        // SAFETY: `cli` clears RFLAGS.IF. The kernel runs at CPL 0, where
        // `cli` is permitted. It changes no status flags (`preserves_flags`
        // covers only the arithmetic flags, not IF) and touches no stack.
        // `nomem` is deliberately absent: this asm is a compiler barrier, so
        // memory accesses of the critical section cannot be moved before
        // interrupts are disabled.
        unsafe {
            asm!("cli", options(nostack, preserves_flags));
        }
    }

    #[inline]
    #[allow(unsafe_code)]
    pub(super) fn enable() {
        // SAFETY: `sti` sets RFLAGS.IF; permitted at CPL 0. Called only by
        // `restore` when the matching `save_and_disable` found interrupts
        // enabled, so it returns the CPU to the state it was in. It changes
        // no status flags and touches no stack. No `nomem`: a compiler
        // barrier, so critical-section accesses cannot move after it.
        unsafe {
            asm!("sti", options(nostack, preserves_flags));
        }
    }
}

/// Host and Loom fallback: a simulated, per-thread interrupt flag.
#[cfg(not(all(target_arch = "x86_64", target_os = "none", not(loom))))]
mod arch {
    use core::cell::Cell;

    #[cfg(loom)]
    loom::thread_local! {
        static ENABLED: Cell<bool> = Cell::new(true);
    }

    #[cfg(not(loom))]
    std::thread_local! {
        static ENABLED: Cell<bool> = const { Cell::new(true) };
    }

    pub(super) fn enabled() -> bool {
        ENABLED.with(Cell::get)
    }

    pub(super) fn disable() {
        ENABLED.with(|e| e.set(false));
    }

    pub(super) fn enable() {
        ENABLED.with(|e| e.set(true));
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    #[test]
    fn nested_sections_restore_in_order() {
        assert!(interrupts_enabled());
        without_interrupts(|| {
            assert!(!interrupts_enabled());
            without_interrupts(|| assert!(!interrupts_enabled()));
            // The inner section found them disabled and left them so.
            assert!(!interrupts_enabled());
        });
        assert!(interrupts_enabled());
    }

    #[test]
    fn restores_after_unwind() {
        let r = std::panic::catch_unwind(|| without_interrupts(|| panic!("inside")));
        assert!(r.is_err());
        assert!(interrupts_enabled());
    }
}
