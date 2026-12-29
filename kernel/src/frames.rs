//! The physical frame allocator in the kernel (KOS-203, ADR 0006,
//! "Physical frame allocator").
//!
//! The allocator itself is `fzkml-memory`, which is host-tested and has no
//! `unsafe` code. This module gives it what only the kernel can:
//!
//! 1. the region list: `Usable` entries of the validated BootInfo map, minus
//!    memory below 1 MiB, clipped at 64 TiB ([`RegionList::usable`]);
//! 2. bitmap storage: the top of usable memory, taken out of the region list
//!    so it is never handed out, and reached through the physmap. Turning
//!    that range into a slice is this module's one `unsafe` block.
//!
//! The span covers every RAM-set entry, not only `Usable`, so the
//! reclaimable kinds can be added later (ADR 0006) without rebuilding.
//! Nothing is reclaimed yet.
//!
//! The allocator lives behind a plain [`SpinLock`]: ADR 0006 forbids
//! allocation in interrupt context, so no handler ever takes this lock.
//! [`with`] asserts that in debug builds (KOS-207).

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use fzkml_boot_info::BootInfo;
use fzkml_memory::{BuildError, FrameAllocator, PAGE_SIZE, Region, RegionError, RegionList, Stats};
use fzkml_sync::SpinLock;

/// Capacity of the region list. A canonical BootInfo map has at most 1024
/// entries, and two `Usable` entries are never adjacent, so at most 512 of
/// them are `Usable`. The 1 MiB exclusion can split one more.
const MAX_REGIONS: usize = 520;

/// The allocator and what it was built from. Everything lives in the
/// static and is filled in place: the region list is about 8 KiB, and
/// moving it by value in a debug build overflowed the 64 KiB boot stack on
/// the BIOS path, where the stack sits right above the kernel image.
#[derive(Debug)]
struct State {
    /// The free regions added at boot.
    regions: RegionList<MAX_REGIONS>,
    /// Set by [`init`] on its first call, success or not.
    attempted: bool,
    /// Set by [`init`] on success.
    ready: Option<Ready>,
}

#[derive(Debug)]
struct Ready {
    alloc: FrameAllocator<'static>,
    /// Where the bitmaps are.
    storage: Region,
}

/// What [`with`] lends: the allocator, and for checks, the regions it was
/// built from and where its bitmaps are.
// Only the in-kernel tests look at the regions and the storage.
#[cfg_attr(not(feature = "qemu-test"), allow(dead_code))]
#[derive(Debug)]
pub(crate) struct Frames<'a> {
    pub(crate) alloc: &'a mut FrameAllocator<'static>,
    pub(crate) regions: &'a RegionList<MAX_REGIONS>,
    pub(crate) storage: Region,
}

// lock-order: 10. The frame allocator is a leaf: nothing else is locked
// while it is held, and it is never taken in interrupt context (ADR 0006).
/// The physmap base, for zeroing frames; set by [`init`].
static PHYSMAP: AtomicU64 = AtomicU64::new(0);

static FRAMES: SpinLock<State> = SpinLock::new(State {
    regions: RegionList::new(),
    attempted: false,
    ready: None,
});

/// Why the allocator could not be built.
#[derive(Debug)]
pub(crate) enum InitError {
    AlreadyInitialised,
    NoRam,
    Regions(RegionError),
    Build(BuildError),
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyInitialised => f.write_str("already initialised"),
            Self::NoRam => f.write_str("no RAM below 64 TiB"),
            Self::Regions(e) => write!(f, "region list: {e}"),
            Self::Build(e) => write!(f, "build: {e}"),
        }
    }
}

/// Build the allocator from a validated BootInfo and print its statistics.
/// Call once, after the kernel has checked that no loader reservation
/// overlaps usable memory (KOS-107), and before anything allocates.
pub(crate) fn init(info: &BootInfo<'_>) -> Result<Stats, InitError> {
    let mut state = FRAMES.lock();
    let State {
        regions,
        attempted,
        ready,
    } = &mut *state;
    if core::mem::replace(attempted, true) {
        return Err(InitError::AlreadyInitialised);
    }
    let map = info.memory_map();
    regions.add_usable(map).map_err(InitError::Regions)?;
    let span = RegionList::<MAX_REGIONS>::ram_span(map).ok_or(InitError::NoRam)?;
    let words = FrameAllocator::storage_words(span);
    let storage = regions
        .take_top(words as u64 * 8)
        .map_err(InitError::Regions)?;
    let physmap = info.header().physmap_virt_base.get();
    PHYSMAP.store(physmap, Relaxed);
    let bitmap = physmap_words(physmap, storage, words);
    let alloc = &mut ready
        .insert(Ready {
            alloc: FrameAllocator::new(span, bitmap).map_err(InitError::Build)?,
            storage,
        })
        .alloc;
    for &r in regions.as_slice() {
        alloc
            .add_region(r)
            .map_err(|e| InitError::Build(BuildError::Add(e)))?;
    }
    let stats = alloc.stats();
    crate::kprintln!(
        "frames: span {:#x}-{:#x}, bitmap {} KiB at {:#x}, {} regions, {} KiB above 64 TiB ignored",
        alloc.span().start(),
        alloc.span().end(),
        storage.len() / 1024,
        storage.start(),
        regions.len(),
        regions.clipped_bytes() / 1024,
    );
    crate::kprintln!("{stats}");
    Ok(stats)
}

/// Run `f` with the allocator, or return `None` before [`init`]. Never call
/// this from an interrupt or exception handler (ADR 0006).
pub(crate) fn with<R>(f: impl FnOnce(&mut Frames<'_>) -> R) -> Option<R> {
    crate::exceptions::assert_not_in_handler("frame allocator use");
    let mut state = FRAMES.lock();
    let State { regions, ready, .. } = &mut *state;
    let ready = ready.as_mut()?;
    Some(f(&mut Frames {
        alloc: &mut ready.alloc,
        regions,
        storage: ready.storage,
    }))
}

/// One 4 KiB frame, zeroed through the physmap, for page tables and stacks
/// (KOS-205). `None` before [`init`] or when memory is exhausted.
pub(crate) fn alloc_zeroed() -> Option<u64> {
    alloc_block_zeroed(0)
}

/// `2^order` adjacent frames, zeroed. The lock is not held while they are.
#[allow(unsafe_code)]
pub(crate) fn alloc_block_zeroed(order: u8) -> Option<u64> {
    let phys = with(|f| f.alloc.allocate(order).ok())??;
    for i in 0..1 << order {
        // SAFETY: the block was just allocated, so nothing else uses it.
        unsafe { zero(phys + i * PAGE_SIZE) };
    }
    Some(phys)
}

/// Zero the frame at `phys` through the physmap.
///
/// # Safety
///
/// The caller owns the frame, which the allocator handed out, and nothing
/// uses its contents.
#[allow(unsafe_code)]
unsafe fn zero(phys: u64) {
    let virt = (PHYSMAP.load(Relaxed) + phys) as *mut u8;
    // SAFETY: the allocator hands out only `Usable` RAM, which the physmap
    // maps read/write; `virt` is page-aligned with a whole page behind it,
    // and the caller owns the frame.
    unsafe { core::ptr::write_bytes(virt, 0, PAGE_SIZE as usize) };
}

/// Free one frame that held a process's data, or a thread's kernel stack,
/// and erase it first (ADR 0008, teardown).
///
/// # Safety
///
/// As for [`free`], and nothing may use the frame's contents any more: no
/// mapping of it but the physmap's is in use.
#[allow(unsafe_code)]
pub(crate) unsafe fn free_erased(phys: u64) {
    // SAFETY: as this function's.
    unsafe { free_block_erased(phys, 0) };
}

/// [`free_erased`] for a block of `2^order` frames.
///
/// # Safety
///
/// As for [`free_erased`].
#[allow(unsafe_code)]
pub(crate) unsafe fn free_block_erased(phys: u64, order: u8) {
    for i in 0..1 << order {
        // SAFETY: the caller owns the block and is done with it.
        unsafe { zero(phys + i * PAGE_SIZE) };
    }
    free(phys, order);
}

/// Copy `bytes` to the start of the frame at `phys`, which must have been
/// allocated and not be mapped anywhere yet, through the physmap.
///
/// # Safety
///
/// The caller owns the frame, and nothing else uses its contents.
#[allow(unsafe_code)]
pub(crate) unsafe fn fill(phys: u64, bytes: &[u8]) {
    assert!(bytes.len() <= PAGE_SIZE as usize);
    let virt = (PHYSMAP.load(Relaxed) + phys) as *mut u8;
    // SAFETY: as in `zero`; the length is at most the page, and `bytes` is
    // not in a frame that only the caller owns.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), virt, bytes.len()) };
}

/// A page of ring 3's memory, reached through the physmap, a word at a time.
/// User threads may write to it meanwhile, so what is read twice may differ.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SharedPage(*mut u64);

impl SharedPage {
    pub(crate) const WORDS: usize = PAGE_SIZE as usize / 8;

    /// The frame at `phys`.
    ///
    /// # Safety
    ///
    /// It is a frame of RAM that a user address space maps, and it stays
    /// allocated for as long as this is used.
    #[allow(unsafe_code)]
    pub(crate) unsafe fn new(phys: u64) -> SharedPage {
        SharedPage((PHYSMAP.load(Relaxed) + phys) as *mut u64)
    }

    #[allow(unsafe_code)]
    pub(crate) fn read(self, word: usize) -> u64 {
        assert!(word < Self::WORDS);
        // SAFETY: inside the page, which `new`'s caller vouched for and the
        // physmap maps. Volatile, because no Rust reference to it exists and
        // user code may write it at any time.
        unsafe { self.0.wrapping_add(word).read_volatile() }
    }

    #[allow(unsafe_code)]
    pub(crate) fn write(self, word: usize, value: u64) {
        assert!(word < Self::WORDS);
        // SAFETY: as for `read`; the frame holds only user data.
        unsafe { self.0.wrapping_add(word).write_volatile(value) };
    }
}

/// Free a block an allocation returned. A bad free is a kernel bug
/// (ADR 0006), so it panics, after the lock is released.
#[cfg_attr(not(feature = "qemu-test"), allow(dead_code))]
pub(crate) fn free(phys: u64, order: u8) {
    match with(|f| f.alloc.free(phys, order)) {
        Some(Ok(())) => {}
        None => panic!("frame free before the allocator exists"),
        Some(Err(e)) => panic!("bad frame free {phys:#x} order {order}: {e:?}"),
    }
}

/// The allocator's counters; zero before [`init`].
pub(crate) fn stats() -> Stats {
    with(|f| f.alloc.stats()).unwrap_or_default()
}

/// The bitmap storage: `words` words at physical `storage`, through the
/// physmap.
#[allow(unsafe_code)]
fn physmap_words(physmap: u64, storage: Region, words: usize) -> &'static mut [u64] {
    assert!(words as u64 * 8 <= storage.len() && storage.start().is_multiple_of(PAGE_SIZE));
    let ptr = (physmap + storage.start()) as *mut u64;
    // SAFETY: `storage` is page-aligned (so 8-aligned) and lies inside a
    // `Usable` entry of the validated memory map, which the loader maps
    // read/write in the physmap (ADR 0003). It was removed from the region
    // list before the allocator was built, so the allocator never hands it
    // out, and nothing else in the kernel uses `Usable` memory: the kernel
    // runs from its image, boot stack, BootInfo and loader page tables, all
    // of other kinds (KOS-107 checks they do not overlap `Usable`), and the
    // framebuffer tables are in the kernel's .bss. `init` calls this once,
    // under the lock, and only on the first call (`attempted`), so no second
    // reference to these words ever exists. Every bit pattern is a valid
    // `u64`, and `FrameAllocator::new` overwrites them all before reading.
    unsafe { core::slice::from_raw_parts_mut(ptr, words) }
}
