//! The kernel's own page tables (KOS-205, ADR 0006).
//!
//! [`init`] builds a new PML4 with `fzkml-paging`, from frames of the
//! frame allocator, and loads it:
//!
//! - **PDPTs for every assigned kernel slot** (physmap 256–383, heap 448,
//!   stacks 456, per-CPU 464, device window 472, framebuffer window 508 and
//!   the image's 511), so later mappings appear in every address space
//!   that copies the kernel half (KOS-303);
//! - **the physmap**: every RAM-set range below 64 TiB, read/write, NX,
//!   write-back, with 1 GiB and 2 MiB pages only where the whole page is
//!   RAM; kernel-image frames read-only, so there is no writable alias of
//!   ring-0 code;
//! - **the kernel image** by segment from linker.ld's symbols: text `RX`,
//!   rodata `R`, data and bss `RW`, all 4 KiB pages;
//! - **the device and framebuffer windows**, whose tables are static in the
//!   kernel image (devmap.rs, fb.rs): their PML4 entries are carried over
//!   from the loader's tables, and the framebuffer becomes write-combining.
//!
//! Before loading `CR3` it programs the PAT (WB, WC, UC-, UC, WB, WP, UC-,
//! WT), so `PWT` alone selects write-combining; the uncached encoding
//! (`PCD | PWT`) and write-back are unchanged.
//!
//! The lower half is left empty: the loader's identity mappings disappear
//! with its `CR3` (ADR 0003).
//!
//! Tables are reached through the physmap, except those inside the kernel
//! image (the static window tables), which the physmap maps read-only:
//! those are reached through the image's own read/write data mapping.

// Translating and walking have no users outside the in-kernel tests until
// there are user address spaces (KOS-303).
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use fzkml_boot_info::{BootInfo, MemoryKind};
use fzkml_paging::{
    AddressSpace, Cache, Error, Flags, Flush, Mapping, PageSize, TableMemory, slot_base,
};
use fzkml_sync::SpinLock;

use crate::{apic, frames};

/// The physmap stops at 64 TiB (ADR 0006).
const PHYS_LIMIT: u64 = 1 << 46;
pub(crate) const HEAP_SLOT: usize = 448;
pub(crate) const STACK_SLOT: usize = 456;
const PER_CPU_SLOT: usize = 464;
/// Slots where an empty page table goes back to the frame allocator.
const RECLAIM_SLOTS: [usize; 2] = [HEAP_SLOT, STACK_SLOT];
const DEVICE_SLOT: usize = 472;
const FB_SLOT: usize = 508;
const IMAGE_SLOT: usize = 511;

/// PAT: 0 WB, 1 WC, 2 UC-, 3 UC, 4 WB, 5 WP, 6 UC-, 7 WT.
const PAT: u64 = 0x0407_0506_0007_0106;
const MSR_PAT: u32 = 0x277;

static ROOT: AtomicU64 = AtomicU64::new(0);
static PHYSMAP: AtomicU64 = AtomicU64::new(0);
static IMAGE_PHYS: AtomicU64 = AtomicU64::new(0);
static IMAGE_VIRT: AtomicU64 = AtomicU64::new(0);
static IMAGE_SIZE: AtomicU64 = AtomicU64::new(0);
/// Page-table pages in use.
static TABLES: AtomicU64 = AtomicU64::new(0);
// lock-order: 5. Held while editing the kernel's tables; takes the frame
// allocator's lock (10, a leaf) to get new tables. Never in interrupt context.
static EDIT: SpinLock<()> = SpinLock::new(());

// SAFETY: linker.ld defines these symbols at segment boundaries; only
// their addresses are taken.
#[allow(unsafe_code)]
unsafe extern "C" {
    static __kernel_start: u8;
    static __text_end: u8;
    static __rodata_start: u8;
    static __rodata_end: u8;
    static __data_start: u8;
    static __kernel_end: u8;
}

/// The image's segments as (start, end) virtual addresses.
pub(crate) fn text() -> (u64, u64) {
    (
        &raw const __kernel_start as u64,
        &raw const __text_end as u64,
    )
}
fn rodata() -> (u64, u64) {
    (
        &raw const __rodata_start as u64,
        &raw const __rodata_end as u64,
    )
}
fn data() -> (u64, u64) {
    (
        &raw const __data_start as u64,
        &raw const __kernel_end as u64,
    )
}

/// Page-table memory: the physmap, or the image mapping for tables inside
/// the kernel image.
#[derive(Debug)]
pub(crate) struct KernelTables;

impl KernelTables {
    fn entry(table: u64, index: usize) -> *mut u64 {
        let image = IMAGE_PHYS.load(Relaxed);
        let base = if (image..image + IMAGE_SIZE.load(Relaxed)).contains(&table) {
            table - image + IMAGE_VIRT.load(Relaxed)
        } else {
            PHYSMAP.load(Relaxed) + table
        };
        (base + index as u64 * 8) as *mut u64
    }
}

impl TableMemory for KernelTables {
    #[allow(unsafe_code)]
    fn read(&self, table: u64, index: usize) -> u64 {
        // SAFETY: `table` is a page-table page: one the frame allocator
        // gave (RAM, mapped read/write in the physmap) or a static table in
        // the kernel's data segment, mapped read/write at its image
        // address. `index` is below 512.
        unsafe { Self::entry(table, index).read_volatile() }
    }

    #[allow(unsafe_code)]
    fn write(&mut self, table: u64, index: usize, entry: u64) {
        // SAFETY: as in `read`. Edits are serialised by `EDIT`, and the
        // caller flushes the TLB for anything that was present.
        unsafe { Self::entry(table, index).write_volatile(entry) }
    }

    fn alloc_table(&mut self) -> Option<u64> {
        let table = frames::alloc_zeroed()?;
        TABLES.fetch_add(1, Relaxed);
        Some(table)
    }
}

#[allow(unsafe_code)]
fn invlpg(virt: u64) {
    // SAFETY: `invlpg` only drops a TLB entry.
    unsafe { asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags)) };
}

fn flush(f: Flush) {
    invlpg(f.0);
}

/// The kernel's address space, once [`init`] has run.
pub(crate) fn kernel_space() -> AddressSpace {
    AddressSpace::from_root(ROOT.load(Relaxed))
}

/// What [`init`] built, for the boot log.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Summary {
    pub(crate) root: u64,
    pub(crate) tables: u64,
    pub(crate) physmap_bytes: u64,
    pub(crate) pages_1g: u64,
    pub(crate) pages_2m: u64,
    pub(crate) pages_4k: u64,
}

fn err(e: Error) -> &'static str {
    match e {
        Error::OutOfMemory => "out of frames for page tables",
        Error::AlreadyMapped => "a kernel mapping overlaps another",
        Error::WriteAndExecute => "a kernel mapping would be writable and executable",
        _ => "a kernel mapping is malformed",
    }
}

/// Build the kernel's tables and switch to them. Called once at boot,
/// after the frame allocator, with interrupts masked.
pub(crate) fn init(info: &BootInfo<'_>) -> Result<Summary, &'static str> {
    let h = info.header();
    PHYSMAP.store(h.physmap_virt_base.get(), Relaxed);
    IMAGE_PHYS.store(h.kernel_phys_start.get(), Relaxed);
    IMAGE_VIRT.store(h.kernel_virt_start.get(), Relaxed);
    IMAGE_SIZE.store(h.kernel_size.get(), Relaxed);
    let physmap = h.physmap_virt_base.get();
    let mem = &mut KernelTables;
    let frames_before = frames::stats().free_frames;

    let space = AddressSpace::new(mem).map_err(err)?;
    let loader = AddressSpace::from_root(h.page_table_root_phys.get());
    // Carry over the windows whose tables are static in the image.
    for slot in [DEVICE_SLOT, FB_SLOT] {
        let e = loader.root_entry(mem, slot);
        if e & fzkml_paging::bits::PRESENT != 0 {
            space
                .link_slot(mem, slot, e & fzkml_paging::bits::ADDR, false)
                .map_err(err)?;
        }
    }
    for slot in (256..384).chain([
        HEAP_SLOT,
        STACK_SLOT,
        PER_CPU_SLOT,
        DEVICE_SLOT,
        FB_SLOT,
        IMAGE_SLOT,
    ]) {
        space.ensure_slot(mem, slot).map_err(err)?;
    }

    // The physmap: runs of adjacent RAM-set entries with the same flags.
    let mut physmap_bytes = 0;
    let mut run: Option<(u64, u64, Flags)> = None;
    let mut map_run =
        |run: (u64, u64, Flags), mem: &mut KernelTables| -> Result<(), &'static str> {
            let (start, end, flags) = run;
            let end = end.min(PHYS_LIMIT);
            if start < end {
                space
                    .map_range(
                        mem,
                        physmap + start,
                        start,
                        end - start,
                        flags,
                        PageSize::Size1G,
                    )
                    .map_err(err)?;
                physmap_bytes += end - start;
            }
            Ok(())
        };
    for e in info.memory_map() {
        let Some(kind) = e.memory_kind().filter(|k| k.is_ram()) else {
            continue;
        };
        let flags = if kind == MemoryKind::KernelImage {
            Flags::READ
        } else {
            Flags::READ_WRITE
        };
        let (start, end) = (e.phys_start.get(), e.phys_start.get() + e.length.get());
        run = match run {
            Some((s, en, f)) if en == start && f == flags => Some((s, end, f)),
            Some(r) => {
                map_run(r, mem)?;
                Some((start, end, flags))
            }
            None => Some((start, end, flags)),
        };
    }
    if let Some(r) = run {
        map_run(r, mem)?;
    }

    // The kernel image, by segment.
    let to_phys = |v: u64| v - h.kernel_virt_start.get() + h.kernel_phys_start.get();
    for ((start, end), flags) in [
        (text(), Flags::READ_EXECUTE),
        (rodata(), Flags::READ),
        (data(), Flags::READ_WRITE),
    ] {
        space
            .map_range(
                mem,
                start,
                to_phys(start),
                end - start,
                flags,
                PageSize::Size4K,
            )
            .map_err(err)?;
    }

    // Framebuffer: write-combining under the new PAT. The window is
    // contiguous from the slot's base (fb.rs).
    let mut v = slot_base(FB_SLOT);
    while let Some(m) = space.translate(mem, v) {
        // The CR3 load below flushes the TLB.
        let _ = space
            .protect(mem, v, m.flags.with_cache(Cache::WriteCombining))
            .map_err(err)?;
        v = m.virt + m.size.bytes();
    }

    // Count what was built.
    let (mut g, mut m2, mut k4) = (0, 0, 0);
    space.for_each_leaf(mem, &mut |m| match m.size {
        PageSize::Size1G => g += 1,
        PageSize::Size2M => m2 += 1,
        PageSize::Size4K => k4 += 1,
    });
    let tables = frames_before - frames::stats().free_frames;

    set_pat_and_load(space.root());
    ROOT.store(space.root(), Relaxed);
    Ok(Summary {
        root: space.root(),
        tables,
        physmap_bytes,
        pages_1g: g,
        pages_2m: m2,
        pages_4k: k4,
    })
}

/// Program the PAT, flush caches, and load `root` into `CR3`.
#[allow(unsafe_code)]
fn set_pat_and_load(root: u64) {
    // SAFETY: every long-mode CPU has the PAT, and `PAT` holds valid types. It
    // keeps the memory type of every encoding the kernel uses so far (WB and
    // UC), and the caches and the TLB are flushed below.
    unsafe { apic::wrmsr(MSR_PAT, PAT) };
    // SAFETY: `wbinvd` writes back and invalidates the caches, as a PAT
    // change requires; it has no other effect.
    unsafe { asm!("wbinvd", options(nostack, preserves_flags)) };
    // SAFETY: `root` is a complete kernel PML4: the image (this code, its
    // data and stacks' physmap addresses), the physmap (the boot stack,
    // BootInfo and every table) and the windows are mapped as before, so
    // execution continues at the next instruction with the same view of
    // everything the kernel uses. Loading CR3 also flushes the TLB.
    unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags)) };
}

/// Map one 4 KiB page in the kernel's tables.
pub(crate) fn map_4k(virt: u64, phys: u64, flags: Flags) -> Result<(), Error> {
    let _guard = EDIT.lock();
    let mapped = kernel_space().map(&mut KernelTables, virt, phys, PageSize::Size4K, flags);
    if mapped == Err(Error::OutOfMemory) {
        free_empty_tables(virt);
    }
    mapped
}

/// Free the tables on the path to `virt` that hold no entry any more, in
/// the slots whose tables all come from the frame allocator (the device and
/// framebuffer windows have static ones). The caller holds [`EDIT`].
///
/// So the heap's and stacks' page tables are bounded by what is mapped, not
/// by what ever was.
fn free_empty_tables(virt: u64) {
    if !RECLAIM_SLOTS.contains(&((virt >> 39 & 0x1FF) as usize)) {
        return;
    }
    let detached = kernel_space().detach_empty(&mut KernelTables, virt);
    if detached.tables == [None; 2] {
        return;
    }
    // `invlpg` also drops this CPU's paging-structure caches (SDM 3A,
    // 4.10.4.1), so nothing refers to the tables when they are freed. Other
    // CPUs need a shootdown here (KOS-211).
    flush(detached.flush);
    for table in detached.tables.into_iter().flatten() {
        TABLES.fetch_sub(1, Relaxed);
        frames::free(table, 0);
    }
}

/// Unmap the 4 KiB page at `virt` and flush it; returns its frame.
pub(crate) fn unmap_4k(virt: u64) -> Result<u64, Error> {
    let _guard = EDIT.lock();
    let (phys, f) = kernel_space().unmap(&mut KernelTables, virt, PageSize::Size4K)?;
    flush(f);
    free_empty_tables(virt);
    Ok(phys)
}

/// Page-table pages in use.
pub(crate) fn tables_in_use() -> u64 {
    TABLES.load(Relaxed)
}

/// The mapping that covers `virt` in the kernel's tables.
pub(crate) fn translate(virt: u64) -> Option<Mapping> {
    kernel_space().translate(&KernelTables, virt)
}

/// Call `f` on every leaf of the kernel's tables.
pub(crate) fn for_each_leaf(f: &mut dyn FnMut(Mapping)) {
    let _guard = EDIT.lock();
    kernel_space().for_each_leaf(&KernelTables, f);
}

/// Where user addresses begin and end (ADR 0006, "User range edges").
pub(crate) const USER_START: u64 = 0x1_0000;
pub(crate) const USER_END: u64 = 0x7FFF_FFFF_F000;

/// Whether `[start, start + len)` lies in the user range.
pub(crate) fn is_user_range(start: u64, len: u64) -> bool {
    start >= USER_START && start.checked_add(len).is_some_and(|end| end <= USER_END)
}

/// Why a user page was not mapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UserMapError {
    /// Outside the user range, or not page-aligned.
    BadAddress,
    OutOfFrames,
    /// Already mapped, or both writable and executable.
    Refused(Error),
}

/// A process's address space (KOS-303): a PML4 whose kernel half is the
/// kernel's own, and user pages this owns. Dropping it erases and frees every
/// frame it holds, page tables included.
#[derive(Debug)]
pub(crate) struct UserSpace(AddressSpace);

impl UserSpace {
    /// An address space with an empty user half; `None` without memory.
    pub(crate) fn new() -> Option<UserSpace> {
        let _guard = EDIT.lock();
        let space = AddressSpace::new(&mut KernelTables).ok()?;
        // Every kernel slot got its PDPT at boot, so these entries never
        // change (ADR 0006, "The kernel half is shared").
        space.share_kernel_half(&mut KernelTables, &kernel_space());
        Some(UserSpace(space))
    }

    /// The PML4's physical address, for `CR3`.
    pub(crate) fn root(&self) -> u64 {
        self.0.root()
    }

    /// Map a new page at `virt` that starts with `contents` and is zero
    /// after it. The contents are written before the page is mapped, so no
    /// executable page is ever written.
    #[allow(unsafe_code)]
    pub(crate) fn map(
        &self,
        virt: u64,
        flags: Flags,
        contents: &[u8],
    ) -> Result<u64, UserMapError> {
        if !is_user_range(virt, PageSize::Size4K.bytes()) || contents.len() > 4096 {
            return Err(UserMapError::BadAddress);
        }
        let phys = frames::alloc_zeroed().ok_or(UserMapError::OutOfFrames)?;
        // SAFETY: the frame was just allocated and is not mapped.
        unsafe { frames::fill(phys, contents) };
        let flags = Flags {
            user: true,
            global: false,
            borrowed: false,
            ..flags
        };
        let guard = EDIT.lock();
        let mapped = self
            .0
            .map(&mut KernelTables, virt, phys, PageSize::Size4K, flags);
        drop(guard);
        mapped.map_err(|e| {
            // SAFETY: the frame was not mapped after all.
            unsafe { frames::free_erased(phys) };
            match e {
                Error::OutOfMemory => UserMapError::OutOfFrames,
                Error::Misaligned | Error::NonCanonical => UserMapError::BadAddress,
                e => UserMapError::Refused(e),
            }
        })?;
        Ok(phys)
    }

    /// Whether ring 3 can write every page of `[start, start + len)`, which
    /// lies in the user range.
    pub(crate) fn can_write(&self, start: u64, len: usize) -> bool {
        let page = PageSize::Size4K.bytes();
        is_user_range(start, len as u64)
            && (start / page..(start + len as u64).div_ceil(page)).all(|p| {
                self.translate(p * page)
                    .is_some_and(|m| m.flags.user && m.flags.writable)
            })
    }

    /// The page at `virt`, if it is one of a memory region that ring 3 can
    /// read and write. To be used under the capability lock, which whoever
    /// unmaps a page or ends a region holds too.
    #[allow(unsafe_code)]
    pub(crate) fn shared_page(&self, virt: u64) -> Option<frames::SharedPage> {
        if !virt.is_multiple_of(4096) || !self.can_write(virt, 4096) {
            return None;
        }
        let m = self.translate(virt).filter(|m| m.flags.borrowed)?;
        // SAFETY: this address space maps the page for ring 3. Its region
        // keeps the frame until every mapping of it is gone, for which the
        // capability lock is needed, and the caller holds that.
        Some(unsafe { frames::SharedPage::new(m.phys + (virt - m.virt)) })
    }

    /// Whether nothing is mapped in `[start, start + len)`, which is not empty
    /// and lies in the user range, as in the functions below.
    pub(crate) fn is_free(&self, start: u64, len: u64) -> bool {
        self.0
            .first_leaf(&KernelTables, start, start + len)
            .is_none()
    }

    /// How many page tables mapping that range would take.
    pub(crate) fn missing_tables(&self, start: u64, len: u64) -> u64 {
        self.0.missing_tables(&KernelTables, start, start + len)
    }

    /// Make those tables. If memory runs out, those it made stay.
    pub(crate) fn ensure_tables(&self, start: u64, len: u64) -> Result<(), Error> {
        let _guard = EDIT.lock();
        self.0.ensure_tables(&mut KernelTables, start, start + len)
    }

    /// Map that range, which is free and has its tables, to the frames of a
    /// region: `frame(n)` for the page `n`. They stay the region's.
    pub(crate) fn map_region(
        &self,
        start: u64,
        len: u64,
        flags: Flags,
        frame: impl Fn(u64) -> u64,
    ) {
        let flags = Flags {
            user: true,
            global: false,
            borrowed: true,
            ..flags
        };
        let size = PageSize::Size4K;
        let _guard = EDIT.lock();
        for n in 0..len / size.bytes() {
            let virt = start + n * size.bytes();
            self.0
                .map(&mut KernelTables, virt, frame(n), size, flags)
                .expect("checked, and its tables are there");
        }
    }

    /// Unmap whatever is in that range. The caller holds the capability lock.
    /// Frames that are not a region's are erased and freed.
    #[allow(unsafe_code)]
    pub(crate) fn unmap(&self, start: u64, len: u64) {
        let _guard = EDIT.lock();
        self.0
            .unmap_range(&mut KernelTables, start, start + len, &mut |m| {
                // If another address space is loaded, this one has nothing in
                // the TLB: loading CR3 drops all that is not global. Other
                // CPUs need a shootdown here (KOS-211).
                invlpg(m.virt);
                if !m.flags.borrowed {
                    // SAFETY: the frame was this address space's alone, no
                    // table or TLB maps it any more, and the kernel uses pages
                    // of a process (`shared_page`) only if they are a region's.
                    unsafe { frames::free_erased(m.phys) };
                }
            });
    }

    /// The mapping that covers `virt`.
    pub(crate) fn translate(&self, virt: u64) -> Option<Mapping> {
        self.0.translate(&KernelTables, virt)
    }

    /// Call `f` on every leaf, the kernel half's included.
    pub(crate) fn for_each_leaf(&self, f: &mut dyn FnMut(Mapping)) {
        let _guard = EDIT.lock();
        self.0.for_each_leaf(&KernelTables, f);
    }
}

impl Drop for UserSpace {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        assert_ne!(
            current_root(),
            self.root(),
            "an address space was destroyed while in use"
        );
        // No need for `EDIT`: these tables are this value's alone, and taking
        // them apart must not hold off other threads.
        //
        // SAFETY (both closures and the PML4): these frames belong to this
        // address space alone. No CPU has it loaded (checked above; there is
        // one CPU), no thread will load it again, because each of its threads
        // holds a reference to it, and loading another CR3 dropped its TLB
        // entries, none of which are global.
        self.0.clear_user_half(
            &mut KernelTables,
            &mut |m| {
                // `caps` unmaps regions when the process ends.
                assert!(!m.flags.borrowed, "a region is mapped in a dead process");
                // SAFETY: as above.
                unsafe { frames::free_erased(m.phys) };
            },
            &mut |table| {
                TABLES.fetch_sub(1, Relaxed);
                // SAFETY: as above.
                unsafe { frames::free_erased(table) };
            },
        );
        TABLES.fetch_sub(1, Relaxed);
        // SAFETY: as above.
        unsafe { frames::free_erased(self.root()) };
    }
}

/// The PML4 this CPU uses.
#[allow(unsafe_code)]
fn current_root() -> u64 {
    let cr3: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe { asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack, preserves_flags)) };
    cr3 & fzkml_paging::bits::ADDR
}

/// Use the address space at `root`, or the kernel's own if it is 0. Does
/// nothing if it is loaded already.
///
/// # Safety
///
/// `root` is 0 or the root of a [`UserSpace`] that lives until another one is
/// loaded.
#[allow(unsafe_code)]
pub(crate) unsafe fn activate(root: u64) {
    let root = if root == 0 { ROOT.load(Relaxed) } else { root };
    if root != current_root() {
        // SAFETY: every address space has the kernel's half, so the code and
        // stack in use stay mapped. The load drops all TLB entries but
        // global ones, which are the kernel's.
        unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags)) };
    }
}
