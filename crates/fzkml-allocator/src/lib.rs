//! The kernel object allocator (KOS-207, ADR 0006 "Kernel object allocator").
//!
//! `no_std`, no `alloc`, no `unsafe`, no dependencies. The crate decides
//! which virtual addresses to hand out and keeps the books; it never
//! touches memory itself. Mapping pages and reading or writing heap words
//! go through the [`Backing`] trait, which the kernel implements with its
//! page tables and the frame allocator, and the host tests implement with a
//! simulated address space. Turning an address into a pointer is the
//! kernel's job.
//!
//! # Design
//!
//! - **Size classes** of 16 to 2048 bytes ([`CLASSES`]). Each class has its
//!   own slabs: an order-0 to order-2 block of frames mapped in the heap's
//!   slab area, holding objects of that class only. A free object holds a
//!   link to the next free object of its slab; objects never handed out are
//!   tracked by a per-slab bump index, so a new slab needs no set-up writes.
//! - **Larger requests** get whole pages, in an area per power-of-two page
//!   count. Each slot is twice the size it can hold, and only the pages
//!   asked for are mapped, so at least one unmapped page follows every
//!   large allocation and an overrun faults.
//! - **Hard cap.** Mapped slab and large-allocation bytes never exceed
//!   [`Config::cap`]. At the cap, or when the backing has no frames, an
//!   allocation fails with an [`AllocError`] and nothing changes.
//! - **Empty slabs go back** to the backing at once.
//! - **Checks** ([`Config::checks`], on in debug kernels): freed objects are
//!   poisoned and the poison is checked when they are handed out again, and
//!   a free walks the slab's free list to catch a double free.
//!
//! The books live outside the heap's pages, in a metadata slice of
//! [`metadata_words`] words the caller provides: two words for every slot
//! of every area. They are sized from the cap, so they never grow.
//!
//! # Address-space layout
//!
//! From [`Config::base`] upwards: the slab area (16 KiB slots), then one
//! area for each large order `k` (slots of `2^(k+1)` pages), each aligned to
//! its slot size and separated by at least one unmapped page.

#![no_std]

use core::fmt;

/// Page size.
pub const PAGE: u64 = 4096;

/// Object sizes of the size classes, roughly a quarter apart (ADR 0006).
pub const CLASSES: [u32; 14] = [
    16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048,
];

/// Largest request served from a slab.
pub const MAX_SMALL: u64 = 2048;

/// Bytes of address space per slab slot: room for an order-2 slab.
pub const SLAB_SLOT: u64 = 4 * PAGE;

/// Most areas: the slab area and large orders 0 to 30.
const MAX_AREAS: usize = 32;

/// "No slot" in the books.
const NONE: u32 = u32::MAX;
/// "No object" in a slab header.
const NO_OBJECT: u64 = 0xFFFF;
/// High half of a free object's link word.
const LINK_TAG: u64 = 0xF2EE_0B1E;
/// What a checked heap writes over a freed object after its link word.
pub const POISON: u64 = 0xDEAD_F2EE_DEAD_F2EE;

// Slot states, in bits 0..8 of a slot's first word.
const STATE_FREE: u64 = 0;
const STATE_SLAB: u64 = 1;
const STATE_LARGE: u64 = 2;

/// What the allocator needs from the kernel.
///
/// Every address is inside the heap's areas, and the allocator only maps
/// what it has unmapped or never mapped, and only unmaps what it mapped,
/// with the same size.
pub trait Backing {
    /// Map a block of `2^order` contiguous frames, read/write and not
    /// executable, at `virt`. All or nothing.
    fn map_slab(&mut self, virt: u64, order: u8) -> Result<(), OutOfFrames>;
    /// Unmap a slab [`map_slab`](Backing::map_slab) mapped and free its frames.
    fn unmap_slab(&mut self, virt: u64, order: u8);
    /// Map `pages` pages, read/write and not executable, at `virt`. All or
    /// nothing; the frames need not be contiguous.
    fn map_pages(&mut self, virt: u64, pages: u64) -> Result<(), OutOfFrames>;
    /// Unmap pages [`map_pages`](Backing::map_pages) mapped and free their frames.
    fn unmap_pages(&mut self, virt: u64, pages: u64);
    /// Read the 8-aligned word at `addr`, in a mapped slab.
    fn read(&self, addr: u64) -> u64;
    /// Write the 8-aligned word at `addr`, in a mapped slab.
    fn write(&mut self, addr: u64, value: u64);
}

/// The backing has no frames left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfFrames;

/// How to build a [`Heap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Lowest address the areas may use; page-aligned.
    pub base: u64,
    /// Bytes of address space available from `base`.
    pub span: u64,
    /// Most bytes mapped at once, metadata excluded; a multiple of
    /// [`PAGE`], at least one page and below 16 TiB.
    pub cap: u64,
    /// Poison freed objects and check frees thoroughly (debug kernels).
    pub checks: bool,
}

/// Why a [`Heap`] could not be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// The cap is zero, not page-aligned or too large.
    BadCap,
    /// `base` is not page-aligned.
    BadBase,
    /// The areas do not fit in `span`; the value is the bytes they need.
    SpanTooSmall(u64),
    /// The metadata slice is not [`metadata_words`] long.
    MetadataSize,
}

/// Why an allocation failed. Nothing changed but the failure count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocError {
    /// The request would take the heap past its cap.
    CapReached,
    /// The backing had no frames.
    OutOfFrames,
    /// The area for this size has no free slot (cannot happen within the cap).
    NoAddressSpace,
    /// The alignment is zero, not a power of two, or larger than the
    /// heap can give for this size.
    Unsupported,
    /// A freed object was written to after it was freed: its link or poison
    /// is wrong. The object is at `addr`.
    Corrupt {
        /// The damaged object.
        addr: u64,
    },
}

/// Why a free was refused. Nothing changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeError {
    /// The address is outside the heap's areas.
    NotHeap,
    /// Nothing is allocated there.
    Unallocated,
    /// The size or alignment does not match the allocation.
    WrongLayout,
    /// The address is not the start of an object.
    Misaligned,
    /// The object is already free.
    DoubleFree,
    /// The slab's free list is damaged at `addr`.
    Corrupt {
        /// Where the bad link was read.
        addr: u64,
    },
}

/// The heap's counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// The cap.
    pub cap: u64,
    /// Bytes mapped for slabs and large allocations.
    pub mapped: u64,
    /// Live allocations.
    pub live: u64,
    /// Bytes requested by live allocations.
    pub live_bytes: u64,
    /// Slabs mapped.
    pub slabs: u64,
    /// Large allocations live.
    pub large: u64,
    /// Allocations that failed.
    pub failures: u64,
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "heap live={} ({} bytes) mapped={} KiB of {} KiB, {} slabs, {} large, {} failures",
            self.live,
            self.live_bytes,
            self.mapped / 1024,
            self.cap / 1024,
            self.slabs,
            self.large,
            self.failures,
        )
    }
}

/// The size class index for a request, or `None` for a large one.
pub fn class_of(size: u64, align: u64) -> Option<usize> {
    let need = size.max(1).max(align);
    if need > MAX_SMALL || align > PAGE {
        return None;
    }
    CLASSES
        .iter()
        .position(|&c| u64::from(c) >= need && u64::from(c) % align == 0)
}

/// The slab order (0 to 2) for class `c`: the smallest block that holds at
/// least eight objects, or order 2.
pub fn slab_order(c: usize) -> u8 {
    let size = u64::from(CLASSES[c]);
    (0..=2u8).find(|&o| (PAGE << o) / size >= 8).unwrap_or(2)
}

/// Objects in a slab of class `c`.
pub fn slab_objects(c: usize) -> u64 {
    (PAGE << slab_order(c)) / u64::from(CLASSES[c])
}

/// Pages a large request of `size` bytes maps.
pub fn large_pages(size: u64) -> u64 {
    size.max(1).div_ceil(PAGE)
}

/// Slots in each area for a cap: the slab area, then large orders 0 up.
fn area_slots(cap: u64) -> impl Iterator<Item = u64> {
    let large = (0..MAX_AREAS as u32 - 1)
        .map(move |k| PAGE << k)
        .take_while(move |&bytes| bytes <= cap)
        .map(move |bytes| cap / bytes);
    core::iter::once(cap / PAGE).chain(large)
}

fn cap_ok(cap: u64) -> bool {
    cap >= PAGE && cap.is_multiple_of(PAGE) && cap / PAGE < u64::from(NONE)
}

/// Metadata words a heap with this cap needs, or `None` for a bad cap.
pub fn metadata_words(cap: u64) -> Option<usize> {
    cap_ok(cap).then(|| area_slots(cap).map(|s| 2 * s as usize).sum())
}

#[derive(Clone, Copy, Debug, Default)]
struct Area {
    base: u64,
    slot_bytes: u64,
    slots: u32,
    /// First metadata word of this area's table.
    table: usize,
    /// Head of the free-slot list.
    free: u32,
    /// Slots below this have been used at least once.
    bump: u32,
}

impl Area {
    fn end(&self) -> u64 {
        self.base + u64::from(self.slots) * self.slot_bytes
    }

    fn contains(&self, addr: u64) -> bool {
        self.base <= addr && addr < self.end()
    }

    fn slot_base(&self, s: u32) -> u64 {
        self.base + u64::from(s) * self.slot_bytes
    }
}

// Fields of a slab's first word.
const fn field(word: u64, shift: u32, bits: u32) -> u64 {
    (word >> shift) & ((1 << bits) - 1)
}
const fn with_field(word: u64, shift: u32, bits: u32, value: u64) -> u64 {
    let mask = ((1 << bits) - 1) << shift;
    (word & !mask) | ((value << shift) & mask)
}
const CLASS: (u32, u32) = (8, 4);
const ORDER: (u32, u32) = (12, 2);
const LIVE: (u32, u32) = (16, 16);
const HEAD: (u32, u32) = (32, 16);
const BUMP: (u32, u32) = (48, 16);
const PAGES: (u32, u32) = (8, 40);

fn get(word: u64, f: (u32, u32)) -> u64 {
    field(word, f.0, f.1)
}
fn set(word: u64, f: (u32, u32), value: u64) -> u64 {
    with_field(word, f.0, f.1, value)
}

fn links(word: u64) -> (u32, u32) {
    (word as u32, (word >> 32) as u32)
}
fn pack(next: u32, prev: u32) -> u64 {
    u64::from(next) | u64::from(prev) << 32
}

/// The heap. Not thread-safe by itself: the kernel puts it behind a lock.
pub struct Heap<'a, B: Backing> {
    backing: B,
    meta: &'a mut [u64],
    areas: [Area; MAX_AREAS],
    area_count: usize,
    /// Per class: the first slab with a free object.
    partial: [u32; CLASSES.len()],
    stats: Stats,
    checks: bool,
}

impl<B: Backing> fmt::Debug for Heap<'_, B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Heap")
            .field("stats", &self.stats)
            .field("areas", &&self.areas[..self.area_count])
            .finish_non_exhaustive()
    }
}

impl<'a, B: Backing> Heap<'a, B> {
    /// Build an empty heap. `meta` must be [`metadata_words`] long; it is
    /// cleared here, so its contents do not matter.
    pub fn new(config: Config, meta: &'a mut [u64], backing: B) -> Result<Self, BuildError> {
        if !cap_ok(config.cap) {
            return Err(BuildError::BadCap);
        }
        if !config.base.is_multiple_of(PAGE) {
            return Err(BuildError::BadBase);
        }
        if Some(meta.len()) != metadata_words(config.cap) {
            return Err(BuildError::MetadataSize);
        }
        meta.fill(0);
        let mut areas = [Area::default(); MAX_AREAS];
        let mut area_count = 0;
        let mut cursor = config.base;
        let mut table = 0;
        for (i, slots) in area_slots(config.cap).enumerate() {
            let slot_bytes = if i == 0 { SLAB_SLOT } else { PAGE << i };
            // One unmapped page at least between areas, then align.
            let base = (cursor + PAGE).next_multiple_of(slot_bytes);
            let slots = slots as u32;
            areas[i] = Area {
                base,
                slot_bytes,
                slots,
                table,
                free: NONE,
                bump: 0,
            };
            cursor = areas[i].end();
            table += 2 * slots as usize;
            area_count = i + 1;
        }
        let need = cursor - config.base;
        if need > config.span {
            return Err(BuildError::SpanTooSmall(need));
        }
        Ok(Self {
            backing,
            meta,
            areas,
            area_count,
            partial: [NONE; CLASSES.len()],
            stats: Stats {
                cap: config.cap,
                ..Stats::default()
            },
            checks: config.checks,
        })
    }

    /// The counters.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// The backing.
    pub fn backing(&self) -> &B {
        &self.backing
    }

    /// The backing, mutably (for tests that damage the heap on purpose).
    pub fn backing_mut(&mut self) -> &mut B {
        &mut self.backing
    }

    /// The address range the areas cover.
    pub fn range(&self) -> (u64, u64) {
        (self.areas[0].base, self.areas[self.area_count - 1].end())
    }

    /// Allocate `size` bytes aligned to `align`. A zero size is served as
    /// one byte.
    pub fn alloc(&mut self, size: u64, align: u64) -> Result<u64, AllocError> {
        let r = self.alloc_inner(size, align);
        match r {
            Ok(_) => {
                self.stats.live += 1;
                self.stats.live_bytes += size;
            }
            Err(_) => self.stats.failures += 1,
        }
        r
    }

    /// Free an allocation of `size` bytes aligned to `align` at `addr`.
    pub fn free(&mut self, addr: u64, size: u64, align: u64) -> Result<(), FreeError> {
        if !align.is_power_of_two() {
            return Err(FreeError::WrongLayout);
        }
        match class_of(size, align) {
            Some(c) => self.free_small(c, addr)?,
            None => self.free_large(addr, size, align)?,
        }
        self.stats.live -= 1;
        self.stats.live_bytes -= size;
        Ok(())
    }

    fn alloc_inner(&mut self, size: u64, align: u64) -> Result<u64, AllocError> {
        if !align.is_power_of_two() {
            return Err(AllocError::Unsupported);
        }
        match class_of(size, align) {
            Some(c) => self.alloc_small(c),
            None => self.alloc_large(size, align),
        }
    }

    fn word0(&self, a: usize, s: u32) -> usize {
        self.areas[a].table + 2 * s as usize
    }

    fn take_slot(&mut self, a: usize) -> Option<u32> {
        let area = self.areas[a];
        if area.free != NONE {
            let s = area.free;
            let w = self.word0(a, s);
            self.areas[a].free = links(self.meta[w + 1]).0;
            self.meta[w + 1] = 0;
            Some(s)
        } else if area.bump < area.slots {
            self.areas[a].bump += 1;
            Some(area.bump)
        } else {
            None
        }
    }

    fn put_slot(&mut self, a: usize, s: u32) {
        let w = self.word0(a, s);
        self.meta[w] = STATE_FREE;
        self.meta[w + 1] = pack(self.areas[a].free, NONE);
        self.areas[a].free = s;
    }

    // ---- slabs -------------------------------------------------------

    fn link_partial(&mut self, c: usize, s: u32) {
        let old = self.partial[c];
        let w = self.word0(0, s);
        self.meta[w + 1] = pack(old, NONE);
        if old != NONE {
            let ow = self.word0(0, old);
            let (next, _) = links(self.meta[ow + 1]);
            self.meta[ow + 1] = pack(next, s);
        }
        self.partial[c] = s;
    }

    fn unlink_partial(&mut self, c: usize, s: u32) {
        let w = self.word0(0, s);
        let (next, prev) = links(self.meta[w + 1]);
        if prev == NONE {
            self.partial[c] = next;
        } else {
            let pw = self.word0(0, prev);
            let (_, pp) = links(self.meta[pw + 1]);
            self.meta[pw + 1] = pack(next, pp);
        }
        if next != NONE {
            let nw = self.word0(0, next);
            let (nn, _) = links(self.meta[nw + 1]);
            self.meta[nw + 1] = pack(nn, prev);
        }
        self.meta[w + 1] = pack(NONE, NONE);
    }

    fn new_slab(&mut self, c: usize) -> Result<u32, AllocError> {
        let order = slab_order(c);
        let bytes = PAGE << order;
        if self.stats.mapped + bytes > self.stats.cap {
            return Err(AllocError::CapReached);
        }
        let s = self.take_slot(0).ok_or(AllocError::NoAddressSpace)?;
        let virt = self.areas[0].slot_base(s);
        if self.backing.map_slab(virt, order).is_err() {
            self.put_slot(0, s);
            return Err(AllocError::OutOfFrames);
        }
        let mut h = STATE_SLAB;
        h = set(h, CLASS, c as u64);
        h = set(h, ORDER, u64::from(order));
        h = set(h, HEAD, NO_OBJECT);
        let w = self.word0(0, s);
        self.meta[w] = h;
        self.link_partial(c, s);
        self.stats.mapped += bytes;
        self.stats.slabs += 1;
        Ok(s)
    }

    fn alloc_small(&mut self, c: usize) -> Result<u64, AllocError> {
        let s = match self.partial[c] {
            NONE => self.new_slab(c)?,
            s => s,
        };
        let size = u64::from(CLASSES[c]);
        let base = self.areas[0].slot_base(s);
        let w = self.word0(0, s);
        let mut h = self.meta[w];
        let head = get(h, HEAD);
        let addr = if head != NO_OBJECT {
            let addr = base + head * size;
            let link = self.backing.read(addr);
            let next = link & 0xFFFF_FFFF;
            if link >> 32 != LINK_TAG || (next != NO_OBJECT && next >= get(h, BUMP)) {
                return Err(AllocError::Corrupt { addr });
            }
            if self.checks && !self.poisoned(addr, size) {
                return Err(AllocError::Corrupt { addr });
            }
            h = set(h, HEAD, next);
            addr
        } else {
            let b = get(h, BUMP);
            h = set(h, BUMP, b + 1);
            base + b * size
        };
        let live = get(h, LIVE) + 1;
        h = set(h, LIVE, live);
        self.meta[w] = h;
        if live == slab_objects(c) {
            self.unlink_partial(c, s);
        }
        Ok(addr)
    }

    fn poisoned(&self, addr: u64, size: u64) -> bool {
        (8..size)
            .step_by(8)
            .all(|o| self.backing.read(addr + o) == POISON)
    }

    fn free_small(&mut self, c: usize, addr: u64) -> Result<(), FreeError> {
        let area = self.areas[0];
        if !area.contains(addr) {
            return Err(self.not_here(addr));
        }
        let s = ((addr - area.base) / area.slot_bytes) as u32;
        let w = self.word0(0, s);
        let mut h = self.meta[w];
        if s >= area.bump || get_state(h) != STATE_SLAB {
            return Err(FreeError::Unallocated);
        }
        if get(h, CLASS) != c as u64 {
            return Err(FreeError::WrongLayout);
        }
        let size = u64::from(CLASSES[c]);
        let off = addr - area.slot_base(s);
        if !off.is_multiple_of(size) {
            return Err(FreeError::Misaligned);
        }
        let idx = off / size;
        if idx >= get(h, BUMP) {
            return Err(FreeError::Unallocated);
        }
        let head = get(h, HEAD);
        if self.checks {
            self.check_not_free(area.slot_base(s), size, head, idx, get(h, BUMP))?;
        }
        self.backing.write(addr, LINK_TAG << 32 | head);
        if self.checks {
            for o in (8..size).step_by(8) {
                self.backing.write(addr + o, POISON);
            }
        }
        let was_full = get(h, LIVE) == slab_objects(c);
        let live = get(h, LIVE) - 1;
        h = set(h, LIVE, live);
        h = set(h, HEAD, idx);
        self.meta[w] = h;
        if live == 0 {
            if !was_full {
                self.unlink_partial(c, s);
            }
            let order = slab_order(c);
            self.backing.unmap_slab(area.slot_base(s), order);
            self.put_slot(0, s);
            self.stats.mapped -= PAGE << order;
            self.stats.slabs -= 1;
        } else if was_full {
            self.link_partial(c, s);
        }
        Ok(())
    }

    /// Walk a slab's free list; fail if `idx` is on it.
    fn check_not_free(
        &self,
        base: u64,
        size: u64,
        mut head: u64,
        idx: u64,
        bump: u64,
    ) -> Result<(), FreeError> {
        let mut steps = 0;
        while head != NO_OBJECT {
            if head == idx {
                return Err(FreeError::DoubleFree);
            }
            let at = base + head * size;
            let link = self.backing.read(at);
            head = link & 0xFFFF_FFFF;
            steps += 1;
            if link >> 32 != LINK_TAG || (head != NO_OBJECT && head >= bump) || steps > bump {
                return Err(FreeError::Corrupt { addr: at });
            }
        }
        Ok(())
    }

    // ---- large allocations -------------------------------------------

    /// The large area for a request, if there is one.
    fn large_area(&self, size: u64, align: u64) -> Option<usize> {
        let pages = large_pages(size);
        (1..self.area_count)
            .find(|&a| self.areas[a].slot_bytes / 2 >= pages * PAGE)
            .filter(|&a| self.areas[a].slot_bytes >= align)
    }

    fn alloc_large(&mut self, size: u64, align: u64) -> Result<u64, AllocError> {
        let pages = large_pages(size);
        let bytes = pages * PAGE;
        if self.stats.mapped + bytes > self.stats.cap {
            return Err(AllocError::CapReached);
        }
        let a = self
            .large_area(size, align)
            .ok_or(AllocError::Unsupported)?;
        let s = self.take_slot(a).ok_or(AllocError::NoAddressSpace)?;
        let virt = self.areas[a].slot_base(s);
        if self.backing.map_pages(virt, pages).is_err() {
            self.put_slot(a, s);
            return Err(AllocError::OutOfFrames);
        }
        let w = self.word0(a, s);
        self.meta[w] = set(STATE_LARGE, PAGES, pages);
        self.stats.mapped += bytes;
        self.stats.large += 1;
        Ok(virt)
    }

    fn free_large(&mut self, addr: u64, size: u64, align: u64) -> Result<(), FreeError> {
        let Some(a) = (1..self.area_count).find(|&a| self.areas[a].contains(addr)) else {
            return Err(self.not_here(addr));
        };
        if self.large_area(size, align) != Some(a) {
            return Err(FreeError::WrongLayout);
        }
        let area = self.areas[a];
        let s = ((addr - area.base) / area.slot_bytes) as u32;
        if addr != area.slot_base(s) {
            return Err(FreeError::Misaligned);
        }
        let w = self.word0(a, s);
        let h = self.meta[w];
        if s >= area.bump || get_state(h) != STATE_LARGE {
            return Err(FreeError::Unallocated);
        }
        let pages = large_pages(size);
        if get(h, PAGES) != pages {
            return Err(FreeError::WrongLayout);
        }
        self.backing.unmap_pages(addr, pages);
        self.put_slot(a, s);
        self.stats.mapped -= pages * PAGE;
        self.stats.large -= 1;
        Ok(())
    }

    /// The error for an address outside the area a layout points to.
    fn not_here(&self, addr: u64) -> FreeError {
        if self.areas[..self.area_count]
            .iter()
            .any(|a| a.contains(addr))
        {
            FreeError::WrongLayout
        } else {
            FreeError::NotHeap
        }
    }
}

fn get_state(word: u64) -> u64 {
    field(word, 0, 8)
}
