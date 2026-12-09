//! The kernel's physical frame allocator (ADR 0006): `fzkml-memory`'s buddy
//! allocator over the `Usable` memory BootInfo reports, behind one lock.
//!
//! The allocator's bitmaps live in the top of the highest usable region
//! large enough for them, taken out of the free list first, and reached
//! through the physmap. Reclaiming the loader's memory kinds is later work
//! (ADR 0006, "Building the region list", step 3).
//!
//! No frame is allocated or freed in interrupt context (ADR 0006), so the
//! lock is a plain spinlock (fzkml-sync rule 2).

// Unmapping, translating and freeing have no users outside the in-kernel
// tests until the heap (KOS-207) and the scheduler (KOS-209).
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use fzkml_boot_info::BootInfo;
use fzkml_memory::{FrameAllocator, PAGE_SIZE, RegionList, Stats};
use fzkml_sync::SpinLock;

/// Regions the boot map can turn into. Usable memory on a PC is a handful
/// of ranges; firmware with a fragmented map still fits.
const MAX_REGIONS: usize = 128;

// lock-order: 20. Taken by page-table code (vm.rs) while it holds no lock,
// and never in interrupt context.
static FRAMES: SpinLock<Option<FrameAllocator<'static>>> = SpinLock::new(None);
static PHYSMAP: AtomicU64 = AtomicU64::new(0);

/// Build the allocator from BootInfo. Called once at boot.
#[allow(unsafe_code)]
pub(crate) fn init(info: &BootInfo<'_>) -> Result<Stats, &'static str> {
    let map = info.memory_map();
    let physmap = info.header().physmap_virt_base.get();
    PHYSMAP.store(physmap, Relaxed);
    let span = RegionList::<MAX_REGIONS>::ram_span(map).ok_or("no RAM in the memory map")?;
    let mut regions = RegionList::<MAX_REGIONS>::usable(map)
        .map_err(|_| "memory map has too many usable ranges")?;
    let words = FrameAllocator::storage_words(span);
    let bytes = (words as u64 * 8).div_ceil(PAGE_SIZE) * PAGE_SIZE;
    let storage_region = regions
        .take_top(bytes)
        .map_err(|_| "no usable region holds the allocator's bitmaps")?;
    let ptr = (physmap + storage_region.start()) as *mut u64;
    // SAFETY: `storage_region` was usable RAM, so the physmap maps it
    // read/write (ADR 0003), and it was just removed from the free list, so
    // nothing else will ever be given it. It is 4 KiB aligned and holds
    // `bytes / 8 >= words` u64s. Built once, it is borrowed for the rest of
    // the kernel's life.
    let storage: &'static mut [u64] = unsafe { core::slice::from_raw_parts_mut(ptr, words) };
    let allocator = FrameAllocator::from_regions(regions.as_slice(), storage)
        .map_err(|_| "building the frame allocator failed")?;
    let stats = allocator.stats();
    *FRAMES.lock() = Some(allocator);
    STORAGE.store(storage_region.start(), Relaxed);
    STORAGE_LEN.store(storage_region.len(), Relaxed);
    Ok(stats)
}

static STORAGE: AtomicU64 = AtomicU64::new(0);
static STORAGE_LEN: AtomicU64 = AtomicU64::new(0);

/// Where the bitmaps are, as (physical start, bytes), for the boot log.
pub(crate) fn storage() -> (u64, u64) {
    (STORAGE.load(Relaxed), STORAGE_LEN.load(Relaxed))
}

/// A block of `2^order` frames, or `None` when none is free.
pub(crate) fn alloc(order: u8) -> Option<u64> {
    FRAMES.lock().as_mut()?.allocate(order).ok()
}

/// One frame, zeroed through the physmap.
#[allow(unsafe_code)]
pub(crate) fn alloc_zeroed() -> Option<u64> {
    let phys = alloc(0)?;
    let virt = (PHYSMAP.load(Relaxed) + phys) as *mut u8;
    // SAFETY: the frame was usable RAM, so the physmap maps it read/write,
    // and it was just allocated, so nothing else uses it.
    unsafe { core::ptr::write_bytes(virt, 0, PAGE_SIZE as usize) };
    Some(phys)
}

/// Free a block [`alloc`] returned. A bad free is a kernel bug (ADR 0006).
pub(crate) fn free(phys: u64, order: u8) {
    let mut frames = FRAMES.lock();
    let Some(a) = frames.as_mut() else {
        panic!("frame free before the allocator exists");
    };
    if let Err(e) = a.free(phys, order) {
        drop(frames);
        panic!("bad frame free {phys:#x} order {order}: {e:?}");
    }
}

/// The allocator's counters; zero before [`init`].
pub(crate) fn stats() -> Stats {
    FRAMES
        .lock()
        .as_ref()
        .map(|a| a.stats())
        .unwrap_or_default()
}
