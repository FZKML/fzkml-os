//! Kernel stacks with guard pages (KOS-205, ADR 0006 "Guard pages").
//!
//! Stacks are carved from PML4 slot 456 in fixed 128 KiB slots, one stack
//! per slot. Only the stack itself is mapped, at the top of its slot;
//! everything below it, including the page directly under the stack, stays
//! unmapped, so an overflow faults instead of running into the next stack.
//! Slots are handed out in order and not reused yet; freeing comes with the
//! scheduler (KOS-209).

// Unmapping, translating and freeing have no users outside the in-kernel
// tests until the heap (KOS-207) and the scheduler (KOS-209).
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use fzkml_paging::{Flags, slot_base};

use crate::{frames, vm};

const SLOT_BYTES: u64 = 128 * 1024;
const PAGE: u64 = 4096;
/// The largest stack a slot holds: its size minus one guard page.
pub(crate) const MAX_PAGES: u64 = SLOT_BYTES / PAGE - 1;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A guarded kernel stack.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stack {
    /// Lowest mapped address.
    pub(crate) bottom: u64,
    /// One past the highest mapped address: the initial stack pointer.
    pub(crate) top: u64,
}

impl Stack {
    pub(crate) fn range(&self) -> Range<u64> {
        self.bottom..self.top
    }

    /// The unmapped page directly below the stack.
    pub(crate) fn guard(&self) -> u64 {
        self.bottom - PAGE
    }
}

/// Map a new stack of `pages` 4 KiB pages with an unmapped guard page
/// below it. The pages are zeroed.
pub(crate) fn alloc(pages: u64) -> Result<Stack, &'static str> {
    if pages == 0 || pages > MAX_PAGES {
        return Err("stack size out of range");
    }
    let slot = NEXT.fetch_add(1, Relaxed);
    if slot >= (1 << 39) / SLOT_BYTES {
        return Err("kernel stack slot is full");
    }
    let top = slot_base(vm::STACK_SLOT) + (slot + 1) * SLOT_BYTES;
    let bottom = top - pages * PAGE;
    for v in (bottom..top).step_by(PAGE as usize) {
        let phys = frames::alloc_zeroed().ok_or("out of frames for a kernel stack")?;
        vm::map_4k(v, phys, Flags::READ_WRITE).map_err(|_| "mapping a kernel stack failed")?;
    }
    Ok(Stack { bottom, top })
}

/// Switch to `stack` and call `f(arg)` on it, never to return. The frame
/// chain starts afresh (RBP = 0), so backtraces end at `f`.
#[allow(unsafe_code)]
pub(crate) fn run_on(stack: Stack, f: extern "sysv64" fn(u64) -> !, arg: u64) -> ! {
    // SAFETY: `stack.top` is the 16-byte aligned top of a mapped, unused
    // kernel stack. Nothing on the current stack is used again: `f` never
    // returns, and the `ud2` after the call is unreachable.
    unsafe {
        core::arch::asm!(
            "mov rsp, {top}",
            "xor ebp, ebp",
            "call {f}",
            "ud2",
            top = in(reg) stack.top,
            f = in(reg) f,
            in("rdi") arg,
            options(noreturn),
        )
    }
}
