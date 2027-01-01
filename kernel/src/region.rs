//! Memory regions (KOS-307): frames that a process pays for and that can be
//! mapped into more than one address space.
//!
//! Which capability each mapping was made through is in `fzkml-maps`; the
//! calls are in `caps.rs`.

use alloc::boxed::Box;
use alloc::vec::Vec;

use fzkml_memory::{MAX_ORDER, PAGE_SIZE};

use crate::frames;

/// `2^order` adjacent frames, which are pages `first` and on of the region.
#[derive(Clone, Copy, Debug)]
struct Block {
    first: u64,
    phys: u64,
    order: u8,
}

/// The frames of a `MemoryRegion`. Dropping it erases and frees them, which
/// takes a while, so that is done with no lock held.
#[derive(Debug)]
pub(crate) struct Region {
    /// In order of `first`.
    blocks: Vec<Block>,
    /// Instead: the first of its frames, all adjacent, which are not freed.
    fixed: Option<u64>,
    /// For a list of those that are to be dropped.
    pub(crate) next: Option<Box<Region>>,
}

impl Region {
    /// `pages` zeroed frames; `None` without memory. Takes no lock for longer
    /// than one block needs.
    pub(crate) fn new(pages: u64) -> Option<Box<Region>> {
        let mut region = Box::new(Region {
            blocks: Vec::new(),
            fixed: None,
            next: None,
        });
        let mut first = 0;
        let mut order = MAX_ORDER;
        while first < pages {
            while 1 << order > pages - first {
                order -= 1;
            }
            region.blocks.try_reserve(1).ok()?;
            // Larger blocks than this one are used up.
            let Some(phys) = frames::alloc_block_zeroed(order) else {
                order = order.checked_sub(1)?;
                continue;
            };
            region.blocks.push(Block { first, phys, order });
            first += 1 << order;
        }
        Some(region)
    }

    /// As many pages as `contents` needs, which they start with; zeros follow.
    #[allow(unsafe_code)]
    pub(crate) fn with_contents(pages: u64, contents: &[u8]) -> Option<Box<Region>> {
        let region = Region::new(pages)?;
        for (page, bytes) in contents.chunks(PAGE_SIZE as usize).enumerate() {
            // SAFETY: a frame of the region, which is new: nothing maps it.
            unsafe { frames::fill(region.frame(page as u64), bytes) };
        }
        Some(region)
    }

    /// The adjacent frames from `phys` on, which this never frees.
    ///
    /// # Safety
    ///
    /// They are RAM that the frame allocator does not have and that nothing
    /// writes to any more, as many as the object's window says. A process may
    /// see what is in them.
    #[allow(unsafe_code)]
    pub(crate) unsafe fn fixed(phys: u64) -> Box<Region> {
        Box::new(Region {
            blocks: Vec::new(),
            fixed: Some(phys),
            next: None,
        })
    }

    /// The frame of a page.
    ///
    /// # Panics
    ///
    /// If the region is smaller.
    pub(crate) fn frame(&self, page: u64) -> u64 {
        if let Some(first) = self.fixed {
            return first + page * PAGE_SIZE;
        }
        let after = self.blocks.partition_point(|b| b.first <= page);
        let b = self.blocks[after - 1];
        assert!(page - b.first < 1 << b.order, "a page past the region");
        b.phys + (page - b.first) * PAGE_SIZE
    }
}

impl Drop for Region {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        for b in &self.blocks {
            // SAFETY: the region owns the block, which `frames` gave it at
            // this order. Every mapping of it is gone and flushed: a mapping
            // is made only through a capability (`caps`), an object ends only
            // after its last capability, and `caps` unmaps what was mapped
            // through a capability when that goes. A region that never became
            // an object was never mapped.
            unsafe { frames::free_block_erased(b.phys, b.order) };
        }
    }
}
