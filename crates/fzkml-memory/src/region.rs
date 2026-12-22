//! Physical ranges and the region list the frame allocator is built from.

use core::fmt;

use fzkml_boot_info::{MemoryKind, MemoryMapEntry};

use crate::{LOW_MEMORY_END, PAGE_SIZE, PHYS_LIMIT};

/// A non-empty, page-aligned physical range `start..end`, entirely below
/// [`PHYS_LIMIT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Region {
    start: u64,
    end: u64,
}

impl Region {
    /// The range `start..end`. Both must be page-aligned, `start < end`,
    /// and `end <= PHYS_LIMIT`.
    pub const fn new(start: u64, end: u64) -> Result<Self, RegionError> {
        if !start.is_multiple_of(PAGE_SIZE) || !end.is_multiple_of(PAGE_SIZE) {
            Err(RegionError::Unaligned)
        } else if start >= end {
            Err(RegionError::Empty)
        } else if end > PHYS_LIMIT {
            Err(RegionError::AboveLimit)
        } else {
            Ok(Self { start, end })
        }
    }

    /// First byte.
    pub const fn start(self) -> u64 {
        self.start
    }

    /// One past the last byte.
    pub const fn end(self) -> u64 {
        self.end
    }

    /// Length in bytes.
    pub const fn len(self) -> u64 {
        self.end - self.start
    }

    /// Always false: a region is never empty. Present for API symmetry.
    pub const fn is_empty(self) -> bool {
        false
    }

    /// Length in frames.
    pub const fn frames(self) -> u64 {
        self.len() / PAGE_SIZE
    }

    /// Whether `other` lies entirely inside `self`.
    pub const fn contains(self, other: Region) -> bool {
        self.start <= other.start && other.end <= self.end
    }

    /// Whether the two ranges share at least one byte.
    pub const fn overlaps(self, other: Region) -> bool {
        self.start < other.end && other.start < self.end
    }

    const EMPTY: Region = Region { start: 0, end: 0 };
}

/// Why a region could not be formed, added or removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionError {
    /// A start or length is not a multiple of the page size.
    Unaligned,
    /// The range has no bytes.
    Empty,
    /// The range's end is past 2^64.
    Wraps,
    /// The range reaches past [`PHYS_LIMIT`] (only [`Region::new`]; a
    /// [`RegionList`] clips instead).
    AboveLimit,
    /// The range overlaps one already in the list.
    Overlap,
    /// The list is full.
    CapacityExceeded,
    /// No region is large enough for the request.
    NoSpace,
}

impl fmt::Display for RegionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unaligned => "range not page-aligned",
            Self::Empty => "empty range",
            Self::Wraps => "range wraps past 2^64",
            Self::AboveLimit => "range above the 64 TiB limit",
            Self::Overlap => "range overlaps an existing region",
            Self::CapacityExceeded => "region list full",
            Self::NoSpace => "no region large enough",
        })
    }
}

impl core::error::Error for RegionError {}

/// A sorted list of disjoint, non-adjacent free physical ranges, with room
/// for at most `N` of them. Adjacent ranges are merged as they are added.
///
/// Memory at or above [`PHYS_LIMIT`] is dropped as it is added, and counted
/// in [`clipped_bytes`](Self::clipped_bytes) so the kernel can report it.
#[derive(Clone, Debug)]
pub struct RegionList<const N: usize> {
    regions: [Region; N],
    len: usize,
    clipped: u64,
}

impl<const N: usize> Default for RegionList<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> RegionList<N> {
    /// An empty list.
    pub const fn new() -> Self {
        Self {
            regions: [Region::EMPTY; N],
            len: 0,
            clipped: 0,
        }
    }

    /// The free ranges of a validated BootInfo memory map, as ADR 0006
    /// builds the allocator at boot: every `Usable` entry, minus everything
    /// below [`LOW_MEMORY_END`]. The kernel excludes its own reservations
    /// (the allocator's bitmaps, for example) afterwards with
    /// [`exclude`](Self::exclude) or [`take_top`](Self::take_top).
    pub fn usable(map: &[MemoryMapEntry]) -> Result<Self, RegionError> {
        let mut list = Self::new();
        list.add_usable(map)?;
        Ok(list)
    }

    /// [`usable`](Self::usable) in place: add every `Usable` entry of `map`,
    /// then remove everything below [`LOW_MEMORY_END`]. For a list that
    /// lives in a `static`, where returning a large list by value would cost
    /// stack the kernel does not have.
    pub fn add_usable(&mut self, map: &[MemoryMapEntry]) -> Result<(), RegionError> {
        self.add_kind(map, MemoryKind::Usable)?;
        self.exclude(0, LOW_MEMORY_END)
    }

    /// The smallest range covering every RAM-set entry of `map` (ADR 0003)
    /// below [`PHYS_LIMIT`], or `None` if there is none.
    ///
    /// Building the allocator over this span, rather than over the `Usable`
    /// regions alone, leaves room to add the reclaimable kinds later.
    pub fn ram_span(map: &[MemoryMapEntry]) -> Option<Region> {
        let mut lo = u64::MAX;
        let mut hi = 0u64;
        for e in map {
            if !e.memory_kind().is_some_and(MemoryKind::is_ram) {
                continue;
            }
            let start = e.phys_start.get();
            if start >= PHYS_LIMIT {
                continue;
            }
            let end = e.end().min(u128::from(PHYS_LIMIT)) as u64;
            lo = lo.min(start / PAGE_SIZE * PAGE_SIZE);
            hi = hi.max(end.div_ceil(PAGE_SIZE) * PAGE_SIZE);
        }
        Region::new(lo, hi).ok()
    }

    /// The regions, sorted by address.
    pub fn as_slice(&self) -> &[Region] {
        &self.regions[..self.len]
    }

    /// Number of regions.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether the list has no regions.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Sum of the regions' lengths.
    pub fn total_bytes(&self) -> u64 {
        self.as_slice().iter().map(|r| r.len()).sum()
    }

    /// Bytes dropped because they were at or above [`PHYS_LIMIT`].
    pub const fn clipped_bytes(&self) -> u64 {
        self.clipped
    }

    /// The smallest range covering every region.
    pub fn hull(&self) -> Option<Region> {
        match self.as_slice() {
            [] => None,
            [first, .., last] => Some(Region {
                start: first.start,
                end: last.end,
            }),
            [only] => Some(*only),
        }
    }

    /// Add every entry of `map` whose kind is `kind`.
    pub fn add_kind(
        &mut self,
        map: &[MemoryMapEntry],
        kind: MemoryKind,
    ) -> Result<(), RegionError> {
        for e in map {
            if e.memory_kind() == Some(kind) {
                self.add(e.phys_start.get(), e.length.get())?;
            }
        }
        Ok(())
    }

    /// Add `start..start + length`. It must be page-aligned, non-empty, not
    /// wrap, and not overlap a region already in the list. The part at or
    /// above [`PHYS_LIMIT`] is dropped and counted. Nothing changes on error.
    pub fn add(&mut self, start: u64, length: u64) -> Result<(), RegionError> {
        if !start.is_multiple_of(PAGE_SIZE) || !length.is_multiple_of(PAGE_SIZE) {
            return Err(RegionError::Unaligned);
        }
        if length == 0 {
            return Err(RegionError::Empty);
        }
        let Some(end) = start.checked_add(length) else {
            // A range ending exactly at 2^64 is valid in ADR 0003; it is
            // above the limit anyway.
            if u128::from(start) + u128::from(length) == 1u128 << 64 {
                return self.add_clipped(start, u64::MAX, length);
            }
            return Err(RegionError::Wraps);
        };
        self.add_clipped(start, end, length)
    }

    fn add_clipped(&mut self, start: u64, end: u64, length: u64) -> Result<(), RegionError> {
        if start >= PHYS_LIMIT {
            self.clipped += length;
            return Ok(());
        }
        let kept_end = end.min(PHYS_LIMIT);
        let r = Region {
            start,
            end: kept_end,
        };
        self.insert(r)?;
        self.clipped += length - r.len();
        Ok(())
    }

    fn insert(&mut self, r: Region) -> Result<(), RegionError> {
        let pos = self.as_slice().partition_point(|x| x.start < r.start);
        let prev = pos.checked_sub(1).map(|i| self.regions[i]);
        let next = (pos < self.len).then(|| self.regions[pos]);
        if prev.is_some_and(|p| p.end > r.start) || next.is_some_and(|n| n.start < r.end) {
            return Err(RegionError::Overlap);
        }
        let joins_prev = prev.is_some_and(|p| p.end == r.start);
        let joins_next = next.is_some_and(|n| n.start == r.end);
        match (joins_prev, joins_next) {
            (true, true) => {
                self.regions[pos - 1].end = self.regions[pos].end;
                self.remove(pos);
            }
            (true, false) => self.regions[pos - 1].end = r.end,
            (false, true) => self.regions[pos].start = r.start,
            (false, false) => {
                if self.len == N {
                    return Err(RegionError::CapacityExceeded);
                }
                self.regions.copy_within(pos..self.len, pos + 1);
                self.regions[pos] = r;
                self.len += 1;
            }
        }
        Ok(())
    }

    fn remove(&mut self, i: usize) {
        self.regions.copy_within(i + 1..self.len, i);
        self.len -= 1;
        self.regions[self.len] = Region::EMPTY;
    }

    /// Remove `start..start + length` from every region, after rounding it
    /// outwards to page boundaries. Removing memory that is not in the list
    /// is not an error. Fails only if a region would have to be split and
    /// the list is full; nothing changes then.
    pub fn exclude(&mut self, start: u64, length: u64) -> Result<(), RegionError> {
        let end = u128::from(start) + u128::from(length);
        let lo = start / PAGE_SIZE * PAGE_SIZE;
        let hi = end.div_ceil(u128::from(PAGE_SIZE)) * u128::from(PAGE_SIZE);
        let hi = hi.min(u128::from(PHYS_LIMIT)) as u64;
        if lo >= hi {
            return Ok(());
        }
        // At most one region strictly contains the hole, since regions are
        // disjoint; it is split in two.
        if let Some(i) = self
            .as_slice()
            .iter()
            .position(|r| r.start < lo && r.end > hi)
        {
            if self.len == N {
                return Err(RegionError::CapacityExceeded);
            }
            let upper = Region {
                start: hi,
                end: self.regions[i].end,
            };
            self.regions[i].end = lo;
            self.regions.copy_within(i + 1..self.len, i + 2);
            self.regions[i + 1] = upper;
            self.len += 1;
            return Ok(());
        }
        for r in &mut self.regions[..self.len] {
            if r.start >= lo && r.end <= hi {
                *r = Region::EMPTY;
            } else if r.start < lo && r.end > lo {
                r.end = lo;
            } else if r.start < hi && r.end > hi {
                r.start = hi;
            }
        }
        let mut kept = 0;
        for i in 0..self.len {
            if self.regions[i] != Region::EMPTY {
                self.regions[kept] = self.regions[i];
                kept += 1;
            }
        }
        for r in &mut self.regions[kept..self.len] {
            *r = Region::EMPTY;
        }
        self.len = kept;
        Ok(())
    }

    /// Remove and return the highest `bytes` (rounded up to a page) of the
    /// highest region that is large enough. The kernel uses this to place
    /// the allocator's own bitmaps.
    pub fn take_top(&mut self, bytes: u64) -> Result<Region, RegionError> {
        let size = bytes.div_ceil(PAGE_SIZE) * PAGE_SIZE;
        if size == 0 {
            return Err(RegionError::Empty);
        }
        let i = self
            .as_slice()
            .iter()
            .rposition(|r| r.len() >= size)
            .ok_or(RegionError::NoSpace)?;
        let r = &mut self.regions[i];
        let taken = Region {
            start: r.end - size,
            end: r.end,
        };
        r.end = taken.start;
        if r.start == r.end {
            self.remove(i);
        }
        Ok(taken)
    }
}
