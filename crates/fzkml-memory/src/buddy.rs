//! The binary buddy allocator (ADR 0006, "Physical frame allocator").
//!
//! # Representation
//!
//! The allocator manages a *span*: a physical range aligned to the largest
//! block, fixed when it is built. Within the span, block `i` of order `k`
//! covers frames `i << k .. (i + 1) << k`, counted from the span's first
//! frame. Because the span starts on a largest-block boundary, a block's
//! alignment in the span is its alignment in physical memory.
//!
//! State lives in the caller's `&mut [u64]`, as one bitmap per order plus
//! one *managed* bitmap:
//!
//! - bit `i` of order `k`'s bitmap is set when block `i` of order `k` is
//!   free *as a whole block of that order*;
//! - bit `f` of the managed bitmap is set when frame `f` was added to the
//!   allocator, free or not.
//!
//! Each bitmap has a summary bitmap with one bit per word, set when the word
//! is non-zero, so a search skips 4096 empty blocks per summary word.
//!
//! # Invariants
//!
//! 1. Every free frame is covered by exactly one set bit, across all orders.
//! 2. No allocated or unmanaged frame is covered by a set bit.
//! 3. Two buddies are never both set at the same order below `MAX_ORDER`:
//!    they are merged into their parent as soon as both are free.
//!
//! Together, these make the free set's representation unique: it depends
//! only on which frames are free, not on the order of operations that led
//! there. "Free everything, get back the initial state" is a consequence.

use core::fmt;

use crate::region::Region;
use crate::{MAX_ORDER, ORDERS, PAGE_SIZE, block_bytes};

/// Number of managed-bitmap and per-order bitmaps.
const BITMAPS: usize = ORDERS + 1;
/// Index of the managed bitmap among them.
const MANAGED: usize = ORDERS;

/// Where one bitmap and its summary sit in the storage slice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Bitmap {
    /// Word offset of the bitmap.
    bits: usize,
    /// Word offset of the summary.
    summary: usize,
    /// Number of summary words.
    summary_words: usize,
}

impl Bitmap {
    /// Layout for `nbits` bits starting at word `at`. Returns the bitmap
    /// and the first word after it.
    fn layout(at: usize, nbits: u64) -> (Self, usize) {
        let words = nbits.div_ceil(64) as usize;
        let summary_words = words.div_ceil(64);
        let b = Self {
            bits: at,
            summary: at + words,
            summary_words,
        };
        (b, at + words + summary_words)
    }
}

/// Allocator statistics (ADR 0006): what the kernel prints at boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Frames added to the allocator, free or allocated.
    pub total_frames: u64,
    /// Frames free now.
    pub free_frames: u64,
    /// Order of the largest free block, or `None` when nothing is free.
    pub largest_free_order: Option<u8>,
}

impl Stats {
    /// [`total_frames`](Self::total_frames) in bytes.
    pub const fn total_bytes(&self) -> u64 {
        self.total_frames * PAGE_SIZE
    }

    /// [`free_frames`](Self::free_frames) in bytes.
    pub const fn free_bytes(&self) -> u64 {
        self.free_frames * PAGE_SIZE
    }

    /// Size of the largest free block in bytes; 0 when nothing is free.
    pub const fn largest_free_bytes(&self) -> u64 {
        match self.largest_free_order {
            Some(order) => block_bytes(order),
            None => 0,
        }
    }
}

impl fmt::Display for Stats {
    /// The boot line's format, for example
    /// `frames total=262144 (1024 MiB) free=261888 (1023 MiB) largest=4096 KiB`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "frames total={} ({} MiB) free={} ({} MiB) largest={} KiB",
            self.total_frames,
            self.total_bytes() >> 20,
            self.free_frames,
            self.free_bytes() >> 20,
            self.largest_free_bytes() >> 10,
        )
    }
}

/// Why the allocator could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// The storage slice is shorter than [`FrameAllocator::storage_words`].
    StorageTooSmall {
        /// Words needed for this span.
        needed: usize,
    },
    /// [`FrameAllocator::from_regions`] was given no regions.
    NoRegions,
    /// A region given to [`FrameAllocator::from_regions`] could not be
    /// added.
    Add(AddError),
}

/// Why a region could not be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddError {
    /// The region is not inside the allocator's span.
    OutsideSpan,
    /// Some frame of the region was added before.
    AlreadyManaged,
}

/// Why an allocation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocError {
    /// The order is above [`MAX_ORDER`].
    BadOrder,
    /// No free block of that order, or none below the limit.
    OutOfMemory,
}

/// Why a free was refused. Nothing changes when a free is refused; the
/// kernel treats each of these as a kernel bug (ADR 0006).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeError {
    /// The order is above [`MAX_ORDER`].
    BadOrder,
    /// The address is not aligned to the block's size.
    Unaligned,
    /// The block is not inside the allocator's span.
    OutsideSpan,
    /// Some frame of the block was never added to the allocator.
    NotManaged,
    /// Some frame of the block is already free: a double free, or a free
    /// with the wrong order.
    NotAllocated,
}

macro_rules! display {
    ($t:ty { $($v:pat => $s:expr),* $(,)? }) => {
        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self { $($v => fmt::Display::fmt(&$s, f)),* }
            }
        }
        impl core::error::Error for $t {}
    };
}

display!(BuildError {
    Self::StorageTooSmall { .. } => "frame allocator storage too small",
    Self::NoRegions => "no regions",
    Self::Add(e) => e,
});
display!(AddError {
    Self::OutsideSpan => "region outside the allocator's span",
    Self::AlreadyManaged => "region already added",
});
display!(AllocError {
    Self::BadOrder => "order above the maximum",
    Self::OutOfMemory => "out of physical memory",
});
display!(FreeError {
    Self::BadOrder => "order above the maximum",
    Self::Unaligned => "block not aligned to its size",
    Self::OutsideSpan => "block outside the allocator's span",
    Self::NotManaged => "block includes unmanaged frames",
    Self::NotAllocated => "block includes free frames",
});

/// Which free block an allocation takes.
#[derive(Clone, Copy, Debug)]
enum Placement {
    /// The highest-addressed block of the smallest order that has one.
    Highest,
    /// The lowest-addressed block whose requested-order prefix ends at or
    /// below this span-relative frame number.
    LowestBelow(u64),
}

/// A binary buddy allocator over physical frames (ADR 0006).
#[derive(Debug)]
pub struct FrameAllocator<'a> {
    storage: &'a mut [u64],
    maps: [Bitmap; BITMAPS],
    /// The span, widened to largest-block boundaries.
    span: Region,
    /// First frame number of the span (physical address / 4 KiB).
    base_frame: u64,
    /// Frames in the span: a multiple of the largest block.
    span_frames: u64,
    free_blocks: [u64; ORDERS],
    total_frames: u64,
    free_frames: u64,
}

impl<'a> FrameAllocator<'a> {
    /// The span an allocator built for `span` actually covers: `span`
    /// widened to largest-block boundaries.
    const fn aligned_span(span: Region) -> (u64, u64) {
        let block = block_bytes(MAX_ORDER);
        let start = span.start() / block * block;
        // PHYS_LIMIT is a multiple of the largest block, so this stays
        // within it.
        let end = span.end().div_ceil(block) * block;
        (start, end)
    }

    /// Words of storage an allocator over `span` needs: about three bits
    /// per frame of span.
    pub const fn storage_words(span: Region) -> usize {
        let (start, end) = Self::aligned_span(span);
        let frames = (end - start) / PAGE_SIZE;
        let mut words = 0;
        let mut i = 0;
        while i < BITMAPS {
            let order = if i == MANAGED { 0 } else { i as u32 };
            let w = (frames >> order).div_ceil(64) as usize;
            words += w + w.div_ceil(64);
            i += 1;
        }
        words
    }

    /// An allocator over `span` with no free memory yet; add memory with
    /// [`add_region`](Self::add_region). `storage` must have at least
    /// [`storage_words`](Self::storage_words) words. Its contents are
    /// overwritten.
    pub fn new(span: Region, storage: &'a mut [u64]) -> Result<Self, BuildError> {
        let needed = Self::storage_words(span);
        let Some(storage) = storage.get_mut(..needed) else {
            return Err(BuildError::StorageTooSmall { needed });
        };
        storage.fill(0);
        let (start, end) = Self::aligned_span(span);
        let span_frames = (end - start) / PAGE_SIZE;
        let mut maps = [Bitmap::default(); BITMAPS];
        let mut at = 0;
        for (i, map) in maps.iter_mut().enumerate() {
            let order = if i == MANAGED { 0 } else { i };
            (*map, at) = Bitmap::layout(at, span_frames >> order);
        }
        debug_assert_eq!(at, needed);
        let span = Region::new(start, end).map_err(|_| BuildError::NoRegions)?;
        Ok(Self {
            storage,
            maps,
            span,
            base_frame: start / PAGE_SIZE,
            span_frames,
            free_blocks: [0; ORDERS],
            total_frames: 0,
            free_frames: 0,
        })
    }

    /// An allocator over the hull of `regions`, with all of them free.
    pub fn from_regions(regions: &[Region], storage: &'a mut [u64]) -> Result<Self, BuildError> {
        let start = regions.iter().map(|r| r.start()).min();
        let end = regions.iter().map(|r| r.end()).max();
        let (Some(start), Some(end)) = (start, end) else {
            return Err(BuildError::NoRegions);
        };
        let span = Region::new(start, end).map_err(|_| BuildError::NoRegions)?;
        let mut alloc = Self::new(span, storage)?;
        for &r in regions {
            alloc.add_region(r).map_err(BuildError::Add)?;
        }
        Ok(alloc)
    }

    /// The physical range this allocator can manage: the span it was built
    /// for, widened to largest-block boundaries.
    pub const fn span(&self) -> Region {
        self.span
    }

    /// Add `region` as free memory: at boot, and later when a reclaimable
    /// kind is released (ADR 0006). It must be inside the span and must not
    /// include a frame added before. Nothing changes on error.
    pub fn add_region(&mut self, region: Region) -> Result<(), AddError> {
        if !self.span().contains(region) {
            return Err(AddError::OutsideSpan);
        }
        let first = region.start() / PAGE_SIZE - self.base_frame;
        let count = region.frames();
        if self.any_set(MANAGED, first, count) {
            return Err(AddError::AlreadyManaged);
        }
        self.set_range(MANAGED, first, count);
        self.total_frames += count;
        // Largest aligned blocks first, each freed with merging so that
        // invariant 3 holds against what was already there.
        let end = first + count;
        let mut f = first;
        while f < end {
            let align = if f == 0 {
                MAX_ORDER as u32
            } else {
                f.trailing_zeros().min(MAX_ORDER as u32)
            };
            let fit = 63 - (end - f).leading_zeros();
            let order = align.min(fit) as u8;
            self.insert_free(f >> order, order);
            f += 1 << order;
        }
        Ok(())
    }

    /// Allocate a block of `2^order` frames and return its physical address,
    /// aligned to the block's size. Takes the highest-addressed block of the
    /// smallest order that has one, splitting a larger block if needed.
    pub fn allocate(&mut self, order: u8) -> Result<u64, AllocError> {
        self.allocate_with(order, Placement::Highest)
    }

    /// Like [`allocate`](Self::allocate), but the whole block ends at or
    /// below the physical address `limit`, for devices with an addressing
    /// limit (ADR 0006, "DMA region policy"). Takes the lowest-addressed
    /// suitable block.
    pub fn allocate_below(&mut self, order: u8, limit: u64) -> Result<u64, AllocError> {
        let limit_frame = (limit / PAGE_SIZE).saturating_sub(self.base_frame);
        self.allocate_with(order, Placement::LowestBelow(limit_frame))
    }

    fn allocate_with(&mut self, order: u8, placement: Placement) -> Result<u64, AllocError> {
        if order > MAX_ORDER {
            return Err(AllocError::BadOrder);
        }
        for j in order..=MAX_ORDER {
            if self.free_blocks[j as usize] == 0 {
                continue;
            }
            let found = match placement {
                Placement::Highest => self.find_highest(j as usize),
                // Block i of order j can supply the order-`order` block at
                // its start when (i << j) + (1 << order) <= limit.
                Placement::LowestBelow(limit) => match limit.checked_sub(1 << order) {
                    Some(room) => self.find_lowest_below(j as usize, (room >> j) + 1),
                    None => None,
                },
            };
            let Some(mut idx) = found else { continue };
            self.clear(j as usize, idx);
            self.free_blocks[j as usize] -= 1;
            // Split down to the requested order, keeping the upper half for
            // Highest and the lower half for LowestBelow, and freeing the
            // other.
            for l in (order..j).rev() {
                let (keep, give) = match placement {
                    Placement::Highest => (2 * idx + 1, 2 * idx),
                    Placement::LowestBelow(_) => (2 * idx, 2 * idx + 1),
                };
                self.set(l as usize, give);
                self.free_blocks[l as usize] += 1;
                idx = keep;
            }
            self.free_frames -= 1 << order;
            return Ok(((idx << order) + self.base_frame) * PAGE_SIZE);
        }
        Err(AllocError::OutOfMemory)
    }

    /// Free the block of `2^order` frames at `phys`. The block must be one
    /// the allocator manages and that is entirely allocated. Nothing
    /// changes on error.
    pub fn free(&mut self, phys: u64, order: u8) -> Result<(), FreeError> {
        if order > MAX_ORDER {
            return Err(FreeError::BadOrder);
        }
        if !phys.is_multiple_of(block_bytes(order)) {
            return Err(FreeError::Unaligned);
        }
        let frame = phys / PAGE_SIZE;
        let n = 1u64 << order;
        if frame < self.base_frame || frame - self.base_frame + n > self.span_frames {
            return Err(FreeError::OutsideSpan);
        }
        let first = frame - self.base_frame;
        if !self.all_set(MANAGED, first, n) {
            return Err(FreeError::NotManaged);
        }
        let idx = first >> order;
        let k = order as usize;
        let ancestor_free = (k..=MAX_ORDER as usize).any(|l| self.get(l, idx >> (l - k)));
        let descendant_free = (0..k).any(|l| self.any_set(l, idx << (k - l), 1 << (k - l)));
        if ancestor_free || descendant_free {
            return Err(FreeError::NotAllocated);
        }
        self.insert_free(idx, order);
        Ok(())
    }

    /// Current statistics.
    pub fn stats(&self) -> Stats {
        Stats {
            total_frames: self.total_frames,
            free_frames: self.free_frames,
            largest_free_order: (0..=MAX_ORDER)
                .rev()
                .find(|&k| self.free_blocks[k as usize] > 0),
        }
    }

    /// Number of free blocks of each order.
    pub fn free_block_counts(&self) -> [u64; ORDERS] {
        self.free_blocks
    }

    /// Every free block as `(physical address, order)`, by order, then by
    /// address. Because the representation is unique (see the module
    /// documentation), two allocators with the same free frames give the
    /// same sequence.
    pub fn free_blocks(&self) -> FreeBlocks<'_, 'a> {
        FreeBlocks {
            alloc: self,
            order: 0,
            word: 0,
            bits: 0,
        }
    }

    /// Mark block `idx` of `order` free, merging it with its buddy as long
    /// as the buddy is free.
    fn insert_free(&mut self, mut idx: u64, order: u8) {
        self.free_frames += 1 << order;
        let mut l = order as usize;
        while l < MAX_ORDER as usize && self.get(l, idx ^ 1) {
            self.clear(l, idx ^ 1);
            self.free_blocks[l] -= 1;
            idx >>= 1;
            l += 1;
        }
        self.set(l, idx);
        self.free_blocks[l] += 1;
    }

    // --- Bitmap primitives ---------------------------------------------

    fn get(&self, map: usize, i: u64) -> bool {
        let m = self.maps[map];
        self.storage[m.bits + (i / 64) as usize] & (1 << (i % 64)) != 0
    }

    fn set(&mut self, map: usize, i: u64) {
        let m = self.maps[map];
        let w = (i / 64) as usize;
        self.storage[m.bits + w] |= 1 << (i % 64);
        self.storage[m.summary + w / 64] |= 1 << (w % 64);
    }

    fn clear(&mut self, map: usize, i: u64) {
        let m = self.maps[map];
        let w = (i / 64) as usize;
        self.storage[m.bits + w] &= !(1 << (i % 64));
        if self.storage[m.bits + w] == 0 {
            self.storage[m.summary + w / 64] &= !(1 << (w % 64));
        }
    }

    /// Apply `f` to each word of `map` overlapping bits `start..start + n`,
    /// with a mask of the bits in range. Stops when `f` returns true, and
    /// returns whether it did.
    fn words_in(
        &self,
        map: usize,
        start: u64,
        n: u64,
        mut f: impl FnMut(u64, u64) -> bool,
    ) -> bool {
        let m = self.maps[map];
        let end = start + n;
        let mut i = start;
        while i < end {
            let w = i / 64;
            let lo = i % 64;
            let hi = (end - w * 64).min(64);
            let mask = if hi - lo == 64 {
                u64::MAX
            } else {
                ((1u64 << (hi - lo)) - 1) << lo
            };
            if f(self.storage[m.bits + w as usize], mask) {
                return true;
            }
            i = (w + 1) * 64;
        }
        false
    }

    fn any_set(&self, map: usize, start: u64, n: u64) -> bool {
        self.words_in(map, start, n, |word, mask| word & mask != 0)
    }

    fn all_set(&self, map: usize, start: u64, n: u64) -> bool {
        !self.words_in(map, start, n, |word, mask| word & mask != mask)
    }

    fn set_range(&mut self, map: usize, start: u64, n: u64) {
        for i in start..start + n {
            self.set(map, i);
        }
    }

    fn find_highest(&self, map: usize) -> Option<u64> {
        let m = self.maps[map];
        (0..m.summary_words).rev().find_map(|sw| {
            let s = self.storage[m.summary + sw];
            (s != 0).then(|| {
                let w = sw * 64 + 63 - s.leading_zeros() as usize;
                let word = self.storage[m.bits + w];
                (w * 64) as u64 + 63 - u64::from(word.leading_zeros())
            })
        })
    }

    /// The lowest set bit below `end`, if any.
    fn find_lowest_below(&self, map: usize, end: u64) -> Option<u64> {
        let m = self.maps[map];
        let sw = (0..m.summary_words).find(|&sw| self.storage[m.summary + sw] != 0)?;
        let s = self.storage[m.summary + sw];
        let w = sw * 64 + s.trailing_zeros() as usize;
        let bit = (w * 64) as u64 + u64::from(self.storage[m.bits + w].trailing_zeros());
        (bit < end).then_some(bit)
    }
}

/// Iterator over free blocks; see [`FrameAllocator::free_blocks`].
#[derive(Debug)]
pub struct FreeBlocks<'r, 'a> {
    alloc: &'r FrameAllocator<'a>,
    order: usize,
    word: usize,
    bits: u64,
}

impl Iterator for FreeBlocks<'_, '_> {
    type Item = (u64, u8);

    fn next(&mut self) -> Option<(u64, u8)> {
        let a = self.alloc;
        while self.order < ORDERS {
            if self.bits != 0 {
                let b = self.bits.trailing_zeros() as u64;
                self.bits &= self.bits - 1;
                let idx = (self.word as u64 - 1) * 64 + b;
                let frame = (idx << self.order) + a.base_frame;
                return Some((frame * PAGE_SIZE, self.order as u8));
            }
            let m = a.maps[self.order];
            let words = (a.span_frames >> self.order).div_ceil(64) as usize;
            if self.word < words {
                self.bits = a.storage[m.bits + self.word];
                self.word += 1;
            } else {
                self.order += 1;
                self.word = 0;
            }
        }
        None
    }
}
