//! Kernel stacks with guard pages (KOS-205, ADR 0006 "Guard pages").
//!
//! Stacks are carved from PML4 slot 456 in fixed 128 KiB slots, one stack
//! per slot. Only the stack itself is mapped, at the top of its slot;
//! everything below it, including the page directly under the stack, stays
//! unmapped, so an overflow faults instead of running into the next stack.
//! [`free`] unmaps a stack, and its slot is then reused.

use core::ops::Range;

use fzkml_paging::{Flags, slot_base};
use fzkml_sync::SpinLock;

use crate::{frames, vm};

const SLOT_BYTES: u64 = 128 * 1024;
const PAGE: u64 = 4096;
/// The largest stack a slot holds: its size minus one guard page.
pub(crate) const MAX_PAGES: u64 = SLOT_BYTES / PAGE - 1;

/// The most stacks there can be: a thread each, and the IST stacks.
const SLOTS: usize = 512;
// lock-order: 3. Held only to take or give back a slot, never while pages are
// mapped. Never taken in interrupt context.
/// Bit `s` is set while slot `s` is in use.
static USED: SpinLock<[u64; SLOTS / 64]> = SpinLock::new([0; SLOTS / 64]);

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
    #[cfg(feature = "qemu-test")]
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
    let slot = take_slot().ok_or("no free kernel stack slot")?;
    let top = slot_base(vm::STACK_SLOT) + (slot + 1) * SLOT_BYTES;
    let stack = Stack {
        bottom: top - pages * PAGE,
        top,
    };
    for v in stack.range().step_by(PAGE as usize) {
        let mapped = match frames::alloc_zeroed() {
            None => Err("out of frames for a kernel stack"),
            Some(phys) => vm::map_4k(v, phys, Flags::READ_WRITE).map_err(|_| {
                frames::free(phys, 0);
                "mapping a kernel stack failed"
            }),
        };
        if let Err(e) = mapped {
            release(stack.bottom..v, slot);
            return Err(e);
        }
    }
    Ok(stack)
}

/// Unmap a stack [`alloc`] returned and free its frames. Nothing may be
/// running on it: the next access would fault.
pub(crate) fn free(stack: Stack) {
    let slot = (stack.top - slot_base(vm::STACK_SLOT)) / SLOT_BYTES - 1;
    release(stack.range(), slot);
}

/// Unmap and free `pages`, erased: a thread's kernel stack holds its user
/// registers (ADR 0008, teardown).
#[allow(unsafe_code)]
fn release(pages: Range<u64>, slot: u64) {
    for v in pages.step_by(PAGE as usize) {
        match vm::unmap_4k(v) {
            // SAFETY: the page is unmapped, and nothing runs on the stack.
            Ok(phys) => unsafe { frames::free_erased(phys) },
            Err(e) => panic!("kernel stack page {v:#x} not mapped: {e:?}"),
        }
    }
    USED.lock()[slot as usize / 64] &= !(1 << (slot % 64));
}

fn take_slot() -> Option<u64> {
    let mut used = USED.lock();
    let (w, bits) = used.iter_mut().enumerate().find(|(_, b)| **b != u64::MAX)?;
    let bit = bits.trailing_ones();
    *bits |= 1 << bit;
    Some(w as u64 * 64 + u64::from(bit))
}

/// Switch to `stack` and call `f(arg)` on it, never to return. The frame
/// chain starts afresh (RBP = 0), so backtraces end at `f`.
///
/// # Safety
///
/// `stack` must come from [`alloc`], not be freed while `f` runs, and have no
/// other user, now or later: a [`Stack`] is `Copy`, so nothing else ensures
/// it. What is on the current stack is never dropped, so nothing may depend on
/// that, such as a lock that is held.
#[allow(unsafe_code)]
pub(crate) unsafe fn run_on(stack: Stack, f: extern "sysv64" fn(u64) -> !, arg: u64) -> ! {
    // SAFETY: the caller gives a mapped stack that nothing else uses, and
    // `alloc` aligns its top to a page. Nothing on the current stack is used
    // again: `f` never returns, and the `ud2` after the call is unreachable.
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
