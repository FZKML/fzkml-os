//! The service's heap: a fixed piece of its image, and the global allocator
//! over it. The books are in `buddy.rs`.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::fmt;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::buddy::{BLOCK, Buddy, MAX_BLOCKS, Node};

/// Alignment of the memory, and the largest a caller can ask for.
const MAX_ALIGN: usize = 4096;

#[repr(C, align(4096))]
struct Memory<const BLOCKS: usize>([[u8; BLOCK]; BLOCKS]);

struct Books<const BLOCKS: usize> {
    buddy: Buddy,
    table: [Node; BLOCKS],
}

/// A heap of `BLOCKS` blocks of [`BLOCK`] bytes. It never grows: what does not
/// fit fails, as a null pointer to the allocator's caller, and so as an error
/// from `try_reserve` and a panic from `Box::new`.
pub struct Heap<const BLOCKS: usize> {
    memory: UnsafeCell<Memory<BLOCKS>>,
    books: UnsafeCell<Books<BLOCKS>>,
    busy: AtomicBool,
}

/// How full a [`Heap`] is, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapStats {
    /// In use, with what rounding up to a power of two wastes.
    pub used: usize,
    /// The most there has been.
    pub peak: usize,
    /// The limit.
    pub limit: usize,
}

// SAFETY: `books` is only reached through `with_books`, which lets one caller
// in at a time, and `memory` only through the pointers `alloc` hands out, which
// do not overlap.
#[allow(unsafe_code)]
unsafe impl<const BLOCKS: usize> Sync for Heap<BLOCKS> {}

impl<const BLOCKS: usize> Heap<BLOCKS> {
    /// An empty heap, all zero bytes.
    #[must_use]
    pub const fn new() -> Self {
        assert!(BLOCKS > 0 && BLOCKS <= MAX_BLOCKS, "heap size");
        Heap {
            memory: UnsafeCell::new(Memory([[0; BLOCK]; BLOCKS])),
            books: UnsafeCell::new(Books {
                buddy: Buddy::new(),
                table: [Node::EMPTY; BLOCKS],
            }),
            busy: AtomicBool::new(false),
        }
    }

    /// How full it is.
    #[must_use]
    pub fn stats(&self) -> HeapStats {
        let (used, peak) = self.with_books(|b| b.buddy.usage());
        HeapStats {
            used: used * BLOCK,
            peak: peak * BLOCK,
            limit: BLOCKS * BLOCK,
        }
    }

    #[allow(unsafe_code)]
    fn with_books<R>(&self, f: impl FnOnce(&mut Books<BLOCKS>) -> R) -> R {
        // A second thread is not supported. Waiting could last for ever, if it
        // has the higher priority, so this is an error.
        assert!(
            !self.busy.swap(true, Ordering::Acquire),
            "heap used by two threads"
        );
        // SAFETY: `busy` was clear, so there is no other reference; nothing
        // that `f` is given to run uses the heap.
        let result = f(unsafe { &mut *self.books.get() });
        self.busy.store(false, Ordering::Release);
        result
    }
}

impl<const BLOCKS: usize> Default for Heap<BLOCKS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const BLOCKS: usize> fmt::Debug for Heap<BLOCKS> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Heap")
            .field("limit", &(BLOCKS * BLOCK))
            .finish_non_exhaustive()
    }
}

// SAFETY: `alloc` returns null or a piece of `memory` that is in use until it
// is freed, at least as large and as aligned as asked: a piece of order `k` is
// at a multiple of its size from a base aligned to `MAX_ALIGN`, and larger
// alignments are refused.
#[allow(unsafe_code)]
unsafe impl<const BLOCKS: usize> GlobalAlloc for Heap<BLOCKS> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > MAX_ALIGN {
            return null_mut();
        }
        let Some(order) = Buddy::order(layout.size(), layout.align()) else {
            return null_mut();
        };
        match self.with_books(|b| b.buddy.alloc(&mut b.table, order)) {
            Some(block) => self.memory.get().cast::<u8>().wrapping_add(block * BLOCK),
            None => null_mut(),
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let offset = (ptr as usize).wrapping_sub(self.memory.get() as usize);
        let freed = match Buddy::order(layout.size(), layout.align()) {
            Some(order) if offset.is_multiple_of(BLOCK) => {
                self.with_books(|b| b.buddy.free(&mut b.table, offset / BLOCK, order))
            }
            _ => Err(crate::buddy::BadFree),
        };
        assert!(freed.is_ok(), "freed what was not allocated");
    }
}
