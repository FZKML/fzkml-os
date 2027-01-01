//! x86-64 4-level page tables (KOS-205), behind a [`TableMemory`] trait.
//!
//! `no_std`, no `alloc`, no `unsafe`, no dependencies. The crate computes
//! and edits entries; it never touches memory itself. The kernel implements
//! [`TableMemory`] over its physmap and frame allocator, and the host tests
//! over a map of pages. Translation-lookaside-buffer invalidation is the
//! caller's job too: every operation that can leave a stale TLB entry
//! returns a [`Flush`] the caller must act on.
//!
//! The rules ADR 0006 sets are enforced here, so no caller can break them:
//!
//! - **W^X:** a leaf is never writable and executable; [`map`] and
//!   [`protect`] refuse such [`Flags`].
//! - **Intermediate entries** are present and writable, user-accessible
//!   only for user mappings, and never NX: permissions are decided by the
//!   leaf alone.
//! - **Large pages** are 2 MiB or 1 GiB, aligned in both addresses. A
//!   mapping never replaces another or splits a large page: overlapping a
//!   present mapping is an error.
//!
//! Cache types assume the kernel's PAT layout (ADR 0006, KOS-205): entry 0
//! write-back, 1 write-combining, 3 uncached, so write-combining is `PWT`
//! alone and uncached is `PCD | PWT`.
//!
//! [`map`]: AddressSpace::map
//! [`protect`]: AddressSpace::protect
#![no_std]

/// Entry bits.
pub mod bits {
    pub const PRESENT: u64 = 1;
    pub const WRITABLE: u64 = 1 << 1;
    pub const USER: u64 = 1 << 2;
    pub const WRITE_THROUGH: u64 = 1 << 3;
    pub const CACHE_DISABLE: u64 = 1 << 4;
    pub const ACCESSED: u64 = 1 << 5;
    pub const DIRTY: u64 = 1 << 6;
    /// Page size in PDPT and PD entries.
    pub const HUGE: u64 = 1 << 7;
    pub const GLOBAL: u64 = 1 << 8;
    /// Ignored by the CPU: the frame belongs to something other than the
    /// address space, which does not free it (KOS-307).
    pub const BORROWED: u64 = 1 << 9;
    pub const NO_EXECUTE: u64 = 1 << 63;
    /// Physical address bits of an entry (52-bit physical addresses).
    pub const ADDR: u64 = 0x000F_FFFF_FFFF_F000;
}

use bits::*;

/// Number of entries in a table.
pub const ENTRIES: usize = 512;

/// A page size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PageSize {
    Size4K,
    Size2M,
    Size1G,
}

impl PageSize {
    /// Bytes in a page of this size.
    pub const fn bytes(self) -> u64 {
        match self {
            PageSize::Size4K => 1 << 12,
            PageSize::Size2M => 1 << 21,
            PageSize::Size1G => 1 << 30,
        }
    }

    /// The table level that holds its leaves: 1 = PT, 2 = PD, 3 = PDPT.
    const fn level(self) -> u32 {
        match self {
            PageSize::Size4K => 1,
            PageSize::Size2M => 2,
            PageSize::Size1G => 3,
        }
    }

    const fn from_level(level: u32) -> PageSize {
        match level {
            1 => PageSize::Size4K,
            2 => PageSize::Size2M,
            _ => PageSize::Size1G,
        }
    }
}

/// Memory type of a mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cache {
    WriteBack,
    WriteCombining,
    Uncached,
}

/// What a leaf allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    pub writable: bool,
    pub executable: bool,
    pub user: bool,
    pub global: bool,
    /// See [`bits::BORROWED`].
    pub borrowed: bool,
    pub cache: Cache,
}

impl Flags {
    /// Read-only, no-execute, kernel, write-back.
    pub const READ: Flags = Flags {
        writable: false,
        executable: false,
        user: false,
        global: false,
        borrowed: false,
        cache: Cache::WriteBack,
    };
    /// Read/write, no-execute.
    pub const READ_WRITE: Flags = Flags {
        writable: true,
        ..Flags::READ
    };
    /// Read and execute.
    pub const READ_EXECUTE: Flags = Flags {
        executable: true,
        ..Flags::READ
    };

    /// The same flags with memory type `cache`.
    pub const fn with_cache(self, cache: Cache) -> Flags {
        Flags { cache, ..self }
    }

    /// Leaf entry bits, without the address and the page-size bit.
    fn leaf_bits(self) -> u64 {
        let mut e = PRESENT;
        if self.writable {
            e |= WRITABLE;
        }
        if self.user {
            e |= USER;
        }
        if self.global {
            e |= GLOBAL;
        }
        if self.borrowed {
            e |= BORROWED;
        }
        if !self.executable {
            e |= NO_EXECUTE;
        }
        e | match self.cache {
            Cache::WriteBack => 0,
            Cache::WriteCombining => WRITE_THROUGH,
            Cache::Uncached => WRITE_THROUGH | CACHE_DISABLE,
        }
    }

    /// Decode a leaf entry. Cache encodings this crate never writes
    /// (`PCD` alone, or the PAT bit) read as uncached.
    pub fn from_entry(e: u64, size: PageSize) -> Flags {
        let pat = match size {
            PageSize::Size4K => e & (1 << 7) != 0,
            _ => e & (1 << 12) != 0,
        };
        let cache = match (pat, e & CACHE_DISABLE != 0, e & WRITE_THROUGH != 0) {
            (false, false, false) => Cache::WriteBack,
            (false, false, true) => Cache::WriteCombining,
            _ => Cache::Uncached,
        };
        Flags {
            writable: e & WRITABLE != 0,
            executable: e & NO_EXECUTE == 0,
            user: e & USER != 0,
            global: e & GLOBAL != 0,
            borrowed: e & BORROWED != 0,
            cache,
        }
    }
}

/// Reads and writes page-table entries, and provides zeroed pages for new
/// tables. Tables are named by physical address.
pub trait TableMemory {
    /// Entry `index` of the table at `table`.
    fn read(&self, table: u64, index: usize) -> u64;
    /// Set entry `index` of the table at `table`.
    fn write(&mut self, table: u64, index: usize, entry: u64);
    /// A zeroed, 4 KiB-aligned page for a new table, or `None` when out of
    /// memory.
    fn alloc_table(&mut self) -> Option<u64>;
}

/// Why an operation was refused. No mapping changed when it is returned,
/// except with [`AddressSpace::map_range`], which keeps what it mapped
/// before the error. [`AddressSpace::map`] can leave a new, empty table
/// behind when it runs out of memory part-way down;
/// [`AddressSpace::detach_empty`] takes it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A virtual address is not canonical.
    NonCanonical,
    /// An address or length is not aligned to the page size.
    Misaligned,
    /// The physical address does not fit in 52 bits.
    PhysicalTooHigh,
    /// The flags ask for a page that is writable and executable.
    WriteAndExecute,
    /// Part of the range is already mapped.
    AlreadyMapped,
    /// The address is not mapped.
    NotMapped,
    /// The address is mapped by a page of another size than asked for.
    SizeMismatch,
    /// No page for a new table.
    OutOfMemory,
}

/// A TLB entry that may be stale: the caller invalidates it (`invlpg`) on
/// every CPU that may have used the address space, before relying on the
/// change.
#[must_use = "the TLB may still hold the old translation"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flush(pub u64);

/// Empty tables [`AddressSpace::detach_empty`] unlinked. The CPU may still
/// hold their entries in its paging-structure caches, so the caller acts on
/// `flush`, on every CPU that may have used the address space, **before** it
/// reuses the tables' frames.
#[must_use = "the detached tables are leaked unless they are freed"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detached {
    pub flush: Flush,
    /// The page table and the page directory, when they were detached.
    pub tables: [Option<u64>; 2],
}

/// A leaf mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapping {
    /// First virtual address of the page.
    pub virt: u64,
    /// First physical address of the page.
    pub phys: u64,
    pub size: PageSize,
    pub flags: Flags,
}

/// Whether `virt` is canonical for 48-bit virtual addresses.
pub const fn is_canonical(virt: u64) -> bool {
    let top = virt >> 47;
    top == 0 || top == 0x1_FFFF
}

/// The canonical address of PML4 slot `slot` with all lower bits zero.
pub const fn slot_base(slot: usize) -> u64 {
    let v = (slot as u64) << 39;
    if slot >= 256 {
        v | 0xFFFF_0000_0000_0000
    } else {
        v
    }
}

/// Index of `virt` in the table at `level` (4 = PML4 ... 1 = PT).
const fn index(virt: u64, level: u32) -> usize {
    ((virt >> (12 + 9 * (level - 1))) & 0x1FF) as usize
}

/// A 4-level address space, named by its PML4's physical address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddressSpace {
    root: u64,
}

impl AddressSpace {
    /// A new, empty address space.
    pub fn new(mem: &mut dyn TableMemory) -> Result<AddressSpace, Error> {
        let root = mem.alloc_table().ok_or(Error::OutOfMemory)?;
        Ok(AddressSpace { root })
    }

    /// The address space whose PML4 is at `root`.
    pub const fn from_root(root: u64) -> AddressSpace {
        AddressSpace { root }
    }

    /// Physical address of the PML4, for `CR3`.
    pub const fn root(&self) -> u64 {
        self.root
    }

    /// PML4 entry `slot`, raw.
    pub fn root_entry(&self, mem: &dyn TableMemory, slot: usize) -> u64 {
        mem.read(self.root, slot)
    }

    /// Point PML4 entry `slot` at the PDPT at `pdpt`, which the caller
    /// manages (for sharing a kernel slot between address spaces). Refused
    /// if the slot is in use.
    pub fn link_slot(
        &self,
        mem: &mut dyn TableMemory,
        slot: usize,
        pdpt: u64,
        user: bool,
    ) -> Result<(), Error> {
        if pdpt & !ADDR != 0 {
            return Err(Error::Misaligned);
        }
        if mem.read(self.root, slot) & PRESENT != 0 {
            return Err(Error::AlreadyMapped);
        }
        mem.write(self.root, slot, pdpt | link_bits(user));
        Ok(())
    }

    /// Make sure PML4 entry `slot` points at a PDPT, allocating an empty
    /// one if needed (ADR 0006: every assigned kernel slot gets its PDPT
    /// before any user address space exists).
    pub fn ensure_slot(&self, mem: &mut dyn TableMemory, slot: usize) -> Result<u64, Error> {
        self.next_table(mem, self.root, slot, false)
    }

    /// The table entry `index` of `table` points at, allocating it if the
    /// entry is empty. Fails if the entry is a large page.
    fn next_table(
        &self,
        mem: &mut dyn TableMemory,
        table: u64,
        index: usize,
        user: bool,
    ) -> Result<u64, Error> {
        let e = mem.read(table, index);
        if e & PRESENT != 0 {
            if e & HUGE != 0 {
                return Err(Error::AlreadyMapped);
            }
            if user && e & USER == 0 {
                mem.write(table, index, e | USER);
            }
            return Ok(e & ADDR);
        }
        let t = mem.alloc_table().ok_or(Error::OutOfMemory)?;
        mem.write(table, index, t | link_bits(user));
        Ok(t)
    }

    /// Map one page of `size` at `virt` to `phys`.
    pub fn map(
        &self,
        mem: &mut dyn TableMemory,
        virt: u64,
        phys: u64,
        size: PageSize,
        flags: Flags,
    ) -> Result<(), Error> {
        check_args(virt, phys, size, flags)?;
        // Check the path first, so a refusal allocates nothing.
        let mut table = self.root;
        let mut level = 4;
        while level > size.level() {
            let e = mem.read(table, index(virt, level));
            if e & PRESENT == 0 {
                break;
            }
            if e & HUGE != 0 {
                return Err(Error::AlreadyMapped);
            }
            table = e & ADDR;
            level -= 1;
        }
        if level == size.level() {
            let e = mem.read(table, index(virt, level));
            if e & PRESENT != 0 {
                return Err(Error::AlreadyMapped);
            }
        }
        // Now build it.
        let mut table = self.root;
        for level in (size.level() + 1..=4).rev() {
            table = self.next_table(mem, table, index(virt, level), flags.user)?;
        }
        let huge = if size == PageSize::Size4K { 0 } else { HUGE };
        mem.write(
            table,
            index(virt, size.level()),
            phys | flags.leaf_bits() | huge,
        );
        Ok(())
    }

    /// Map `[virt, virt + len)` to `[phys, phys + len)`, each piece with
    /// the largest page size up to `max` that the alignment of both
    /// addresses and the remaining length allow. On an error, the pages
    /// mapped before it stay mapped; the error says what stopped it.
    pub fn map_range(
        &self,
        mem: &mut dyn TableMemory,
        virt: u64,
        phys: u64,
        len: u64,
        flags: Flags,
        max: PageSize,
    ) -> Result<(), Error> {
        let small = PageSize::Size4K.bytes();
        if !virt.is_multiple_of(small) || !phys.is_multiple_of(small) || !len.is_multiple_of(small)
        {
            return Err(Error::Misaligned);
        }
        let mut done = 0;
        while done < len {
            let (v, p, left) = (virt.wrapping_add(done), phys + done, len - done);
            let size = [PageSize::Size1G, PageSize::Size2M, PageSize::Size4K]
                .into_iter()
                .find(|s| {
                    *s <= max && v % s.bytes() == 0 && p % s.bytes() == 0 && left >= s.bytes()
                })
                .unwrap_or(PageSize::Size4K);
            self.map(mem, v, p, size, flags)?;
            done += size.bytes();
        }
        Ok(())
    }

    /// The leaf entry that maps `virt`: its table, index and level.
    fn leaf(&self, mem: &dyn TableMemory, virt: u64) -> Option<(u64, usize, u32)> {
        if !is_canonical(virt) {
            return None;
        }
        let mut table = self.root;
        for level in (1..=4).rev() {
            let i = index(virt, level);
            let e = mem.read(table, i);
            if e & PRESENT == 0 {
                return None;
            }
            if level == 1 || (level <= 3 && e & HUGE != 0) {
                return Some((table, i, level));
            }
            table = e & ADDR;
        }
        None
    }

    /// The mapping that covers `virt`, if any.
    pub fn translate(&self, mem: &dyn TableMemory, virt: u64) -> Option<Mapping> {
        let (table, i, level) = self.leaf(mem, virt)?;
        let e = mem.read(table, i);
        let size = PageSize::from_level(level);
        let addr_mask = if size == PageSize::Size4K {
            ADDR
        } else {
            ADDR & !(1 << 12)
        };
        let base = virt & !(size.bytes() - 1);
        Some(Mapping {
            virt: base,
            phys: e & addr_mask & !(size.bytes() - 1),
            size,
            flags: Flags::from_entry(e, size),
        })
    }

    /// The physical address `virt` maps to.
    pub fn physical(&self, mem: &dyn TableMemory, virt: u64) -> Option<u64> {
        self.translate(mem, virt).map(|m| m.phys + (virt - m.virt))
    }

    /// The first mapping that covers anything in `[from, end)`, which lies in
    /// one canonical half. Skips what has no tables in one step.
    pub fn first_leaf(&self, mem: &dyn TableMemory, from: u64, end: u64) -> Option<Mapping> {
        let mut virt = from;
        'next: while virt < end {
            let mut table = self.root;
            for level in (1..=4).rev() {
                let e = mem.read(table, index(virt, level));
                if e & PRESENT == 0 {
                    let span = 1 << (12 + 9 * (level - 1));
                    virt = (virt | (span - 1)).checked_add(1)?;
                    continue 'next;
                }
                if level <= 3 && e & HUGE != 0 {
                    break;
                }
                table = e & ADDR;
            }
            return self.translate(mem, virt);
        }
        None
    }

    /// Unmap every page that covers anything in `[start, end)`, and call `f`
    /// with each once it is gone from the tables, for the caller to flush.
    /// Tables left empty are kept.
    pub fn unmap_range(
        &self,
        mem: &mut dyn TableMemory,
        start: u64,
        end: u64,
        f: &mut dyn FnMut(Mapping),
    ) {
        let mut virt = start;
        while let Some(m) = self.first_leaf(mem, virt, end) {
            if let Some((table, i, _)) = self.leaf(mem, m.virt) {
                mem.write(table, i, 0);
            }
            f(m);
            virt = m.virt + (m.size.bytes() - 1);
            if virt >= end - 1 {
                break;
            }
            virt += 1;
        }
    }

    /// How many tables [`ensure_tables`](Self::ensure_tables) would make.
    pub fn missing_tables(&self, mem: &dyn TableMemory, start: u64, end: u64) -> u64 {
        let mut missing = 0;
        for level in 2..=4 {
            let span = 1_u64 << (12 + 9 * (level - 1));
            let (first, last) = (start / span, (end - 1) / span);
            missing += (first..=last)
                .filter(|n| !self.has_table(mem, n * span, level))
                .count() as u64;
        }
        missing
    }

    /// Whether the entry of a table of `level` on the way to `virt` is there.
    fn has_table(&self, mem: &dyn TableMemory, virt: u64, level: u32) -> bool {
        let mut table = self.root;
        for l in (level..=4).rev() {
            let e = mem.read(table, index(virt, l));
            if e & PRESENT == 0 {
                return false;
            }
            if l <= 3 && e & HUGE != 0 {
                break;
            }
            table = e & ADDR;
        }
        true
    }

    /// Make the tables that 4 KiB pages in `[start, end)`, a range of the
    /// user half, need, so that mapping them allocates nothing. If memory
    /// runs out, those it made stay.
    pub fn ensure_tables(
        &self,
        mem: &mut dyn TableMemory,
        start: u64,
        end: u64,
    ) -> Result<(), Error> {
        let span = PageSize::Size2M.bytes();
        for n in start / span..=(end - 1) / span {
            let mut table = self.root;
            for level in (2..=4).rev() {
                table = self.next_table(mem, table, index(n * span, level), true)?;
            }
        }
        Ok(())
    }

    /// Unmap the page that starts at `virt`, which must be mapped by a page
    /// of `size`. Returns the page's physical address. Tables left empty
    /// are kept until [`detach_empty`](Self::detach_empty).
    pub fn unmap(
        &self,
        mem: &mut dyn TableMemory,
        virt: u64,
        size: PageSize,
    ) -> Result<(u64, Flush), Error> {
        let m = self.translate(mem, virt).ok_or(Error::NotMapped)?;
        if m.size != size {
            return Err(Error::SizeMismatch);
        }
        if m.virt != virt {
            return Err(Error::Misaligned);
        }
        let (table, i, _) = self.leaf(mem, virt).ok_or(Error::NotMapped)?;
        mem.write(table, i, 0);
        Ok((m.phys, Flush(virt)))
    }

    /// Unlink the page table and page directory on the path to `virt` if
    /// they hold no entry. The PDPT stays: PML4 entries of the kernel half
    /// are shared by every address space (ADR 0006). Use it after
    /// [`unmap`](Self::unmap), and after [`map`](Self::map) ran out of
    /// memory, so that tables never outlive the mappings they serve.
    ///
    /// Every table on the path must belong to the caller's allocator.
    pub fn detach_empty(&self, mem: &mut dyn TableMemory, virt: u64) -> Detached {
        let mut detached = Detached {
            flush: Flush(virt),
            tables: [None; 2],
        };
        if !is_canonical(virt) {
            return detached;
        }
        // The entries that point at the page directory and the page table.
        let mut links = [None; 2];
        let mut table = self.root;
        for level in (2..=4).rev() {
            let i = index(virt, level);
            let e = mem.read(table, i);
            if e & PRESENT == 0 || e & HUGE != 0 {
                break;
            }
            let child = e & ADDR;
            if level < 4 {
                links[level as usize - 2] = Some((table, i, child));
            }
            table = child;
        }
        for (slot, link) in detached.tables.iter_mut().zip(links) {
            let Some((parent, i, child)) = link else {
                continue;
            };
            if (0..ENTRIES).any(|j| mem.read(child, j) != 0) {
                break;
            }
            mem.write(parent, i, 0);
            *slot = Some(child);
        }
        detached
    }

    /// Change the flags of the page that starts at `virt`.
    pub fn protect(
        &self,
        mem: &mut dyn TableMemory,
        virt: u64,
        flags: Flags,
    ) -> Result<Flush, Error> {
        if flags.writable && flags.executable {
            return Err(Error::WriteAndExecute);
        }
        let m = self.translate(mem, virt).ok_or(Error::NotMapped)?;
        if m.virt != virt {
            return Err(Error::Misaligned);
        }
        let (table, i, _) = self.leaf(mem, virt).ok_or(Error::NotMapped)?;
        let huge = if m.size == PageSize::Size4K { 0 } else { HUGE };
        mem.write(table, i, m.phys | flags.leaf_bits() | huge);
        Ok(Flush(virt))
    }

    /// Point the kernel half (PML4 entries 256 to 511) at the same tables as
    /// `kernel`'s, so that what is mapped there later appears here too. For a
    /// new address space only: the old entries are overwritten.
    pub fn share_kernel_half(&self, mem: &mut dyn TableMemory, kernel: &AddressSpace) {
        for i in ENTRIES / 2..ENTRIES {
            let e = mem.read(kernel.root, i);
            mem.write(self.root, i, e);
        }
    }

    /// Take the user half (PML4 entries 0 to 255) apart: call `leaf` with
    /// every mapping and `table` with every table under it, each table after
    /// everything it held and once nothing refers to it. The PML4 itself is
    /// the caller's. No CPU may be using the address space.
    pub fn clear_user_half(
        &self,
        mem: &mut dyn TableMemory,
        leaf: &mut dyn FnMut(Mapping),
        table: &mut dyn FnMut(u64),
    ) {
        for i in 0..ENTRIES / 2 {
            self.clear(mem, self.root, i, 4, (i as u64) << 39, leaf, table);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn clear(
        &self,
        mem: &mut dyn TableMemory,
        parent: u64,
        i: usize,
        level: u32,
        virt: u64,
        leaf: &mut dyn FnMut(Mapping),
        table: &mut dyn FnMut(u64),
    ) {
        let e = mem.read(parent, i);
        if e & PRESENT == 0 {
            return;
        }
        if level == 1 || (level <= 3 && e & HUGE != 0) {
            if let Some(m) = self.translate(mem, virt) {
                mem.write(parent, i, 0);
                leaf(m);
            }
            return;
        }
        let child = e & ADDR;
        for j in 0..ENTRIES {
            let v = virt | (j as u64) << (12 + 9 * (level - 2));
            self.clear(mem, child, j, level - 1, v, leaf, table);
        }
        mem.write(parent, i, 0);
        table(child);
    }

    /// Call `f` on every leaf mapping, in address order.
    pub fn for_each_leaf(&self, mem: &dyn TableMemory, f: &mut dyn FnMut(Mapping)) {
        self.walk(mem, self.root, 4, 0, f);
    }

    fn walk(
        &self,
        mem: &dyn TableMemory,
        table: u64,
        level: u32,
        base: u64,
        f: &mut dyn FnMut(Mapping),
    ) {
        for i in 0..ENTRIES {
            let e = mem.read(table, i);
            if e & PRESENT == 0 {
                continue;
            }
            let mut virt = base | (i as u64) << (12 + 9 * (level - 1));
            if level == 4 && i >= 256 {
                virt |= 0xFFFF_0000_0000_0000;
            }
            if level == 1 || (level <= 3 && e & HUGE != 0) {
                if let Some(m) = self.translate(mem, virt) {
                    f(m);
                }
            } else {
                self.walk(mem, e & ADDR, level - 1, virt, f);
            }
        }
    }
}

const fn link_bits(user: bool) -> u64 {
    if user {
        PRESENT | WRITABLE | USER
    } else {
        PRESENT | WRITABLE
    }
}

fn check_args(virt: u64, phys: u64, size: PageSize, flags: Flags) -> Result<(), Error> {
    if !is_canonical(virt) {
        return Err(Error::NonCanonical);
    }
    if !virt.is_multiple_of(size.bytes()) || !phys.is_multiple_of(size.bytes()) {
        return Err(Error::Misaligned);
    }
    if phys & !ADDR != 0 {
        return Err(Error::PhysicalTooHigh);
    }
    if flags.writable && flags.executable {
        return Err(Error::WriteAndExecute);
    }
    // A mapping must not run off the canonical half it starts in.
    let last = virt.wrapping_add(size.bytes() - 1);
    if !is_canonical(last) || (virt >> 47) != (last >> 47) {
        return Err(Error::NonCanonical);
    }
    Ok(())
}
