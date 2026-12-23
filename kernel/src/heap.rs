//! The kernel heap (KOS-207, ADR 0006 "Kernel object allocator").
//!
//! `fzkml-allocator` decides which addresses to hand out and keeps the
//! books; it is host-tested and has no `unsafe` code. This module gives it
//! what only the kernel can: frames, mappings in PML4 slot 448, and access
//! to the words of free objects. It also makes the heap Rust's global
//! allocator, so the kernel can use `alloc`.
//!
//! - **Fallible by default.** [`alloc`] returns an error at the cap or when
//!   frames run out. The global allocator turns that into null, so
//!   `try_reserve` fails cleanly and `Box::new` panics; the panic handler
//!   then prints what was asked for and the heap's counters
//!   ([`report_failure`]).
//! - **A bad free or a damaged free object is a kernel bug** and panics.
//! - **Never in a handler.** Both entry points assert it in debug builds.
//! - **Layout of the slot.** The first 1 GiB is left to the in-kernel
//!   tests. The heap's books follow, in pages of their own that are never
//!   unmapped, then the heap's areas.
//! - **Page tables stay.** Unmapping a page does not free the page table
//!   that held it, so the slot keeps the tables of every area it has ever
//!   used. Slots are reused before new ones are taken, which keeps that
//!   small.

// The kernel's own code starts allocating with the scheduler (KOS-209).
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use fzkml_allocator::{
    AllocError, Backing, Config, Heap, OutOfFrames, PAGE, Stats, class_of, metadata_words,
};
use fzkml_paging::{Error, Flags, slot_base};
use fzkml_sync::SpinLock;

use crate::{exceptions, frames, vm};

const MIB: u64 = 1 << 20;
/// Smallest and largest cap (ADR 0006, M2).
const CAP_RANGE: (u64, u64) = (16 * MIB, 1024 * MIB);
/// Where the heap's books start in its slot.
const START: u64 = slot_base(vm::HEAP_SLOT) + 1024 * MIB;
/// End of the slot.
const END: u64 = slot_base(vm::HEAP_SLOT) + (1 << 39);

// lock-order: 2. Held while the heap maps and unmaps pages, so it comes
// before the page tables (5) and the frame allocator (10). Never taken in
// interrupt context (ADR 0006).
static HEAP: SpinLock<Option<Heap<'static, KernelPages>>> = SpinLock::new(None);

/// The last request that failed, for the panic handler.
static FAILED_SIZE: AtomicU64 = AtomicU64::new(0);
static FAILED_ALIGN: AtomicU64 = AtomicU64::new(0);

/// The heap's pages: frames from the frame allocator, mapped by `vm`.
#[derive(Debug)]
struct KernelPages;

/// Map the frame `phys` at `virt`. Only running out of frames for a page
/// table is an ordinary failure.
fn map(virt: u64, phys: u64) -> Result<(), OutOfFrames> {
    match vm::map_4k(virt, phys, Flags::READ_WRITE) {
        Ok(()) => Ok(()),
        Err(Error::OutOfMemory) => Err(OutOfFrames),
        Err(e) => panic!("heap mapping at {virt:#x}: {e:?}"),
    }
}

fn unmap(virt: u64) -> u64 {
    match vm::unmap_4k(virt) {
        Ok(phys) => phys,
        Err(e) => panic!("heap unmapping at {virt:#x}: {e:?}"),
    }
}

impl Backing for KernelPages {
    fn map_slab(&mut self, virt: u64, order: u8) -> Result<(), OutOfFrames> {
        let phys = frames::with(|f| f.alloc.allocate(order).ok())
            .flatten()
            .ok_or(OutOfFrames)?;
        for i in 0..1 << order {
            if let Err(e) = map(virt + i * PAGE, phys + i * PAGE) {
                for j in 0..i {
                    unmap(virt + j * PAGE);
                }
                frames::free(phys, order);
                return Err(e);
            }
        }
        Ok(())
    }

    fn unmap_slab(&mut self, virt: u64, order: u8) {
        let phys = unmap(virt);
        for i in 1..1 << order {
            unmap(virt + i * PAGE);
        }
        frames::free(phys, order);
    }

    fn map_pages(&mut self, virt: u64, pages: u64) -> Result<(), OutOfFrames> {
        for i in 0..pages {
            let mapped = match frames::with(|f| f.alloc.allocate(0).ok()).flatten() {
                Some(phys) => map(virt + i * PAGE, phys).inspect_err(|_| frames::free(phys, 0)),
                None => Err(OutOfFrames),
            };
            if let Err(e) = mapped {
                self.unmap_pages(virt, i);
                return Err(e);
            }
        }
        Ok(())
    }

    fn unmap_pages(&mut self, virt: u64, pages: u64) {
        for i in 0..pages {
            frames::free(unmap(virt + i * PAGE), 0);
        }
    }

    #[allow(unsafe_code)]
    fn read(&self, addr: u64) -> u64 {
        // SAFETY: the heap only passes 8-aligned words of free objects, in
        // slabs it has mapped read/write. A free object belongs to the
        // heap, and `HEAP` is locked, so nothing else accesses the word.
        unsafe { (addr as *const u64).read() }
    }

    #[allow(unsafe_code)]
    fn write(&mut self, addr: u64, value: u64) {
        // SAFETY: as in `read`; the object was just freed, so its former
        // owner no longer uses it.
        unsafe { (addr as *mut u64).write(value) }
    }
}

/// The heap's books: `words` words, on pages mapped here for good.
#[allow(unsafe_code)]
fn map_books(words: usize) -> Result<&'static mut [u64], &'static str> {
    for virt in (START..START + words as u64 * 8).step_by(PAGE as usize) {
        let phys = frames::alloc_zeroed().ok_or("out of frames for the heap's books")?;
        // Fails if anything is mapped here already, so a second call
        // cannot get as far as making a second slice.
        vm::map_4k(virt, phys, Flags::READ_WRITE).map_err(|_| "mapping the heap's books failed")?;
    }
    // SAFETY: the pages were just mapped read/write, to zeroed frames that
    // nothing else uses, and are never unmapped. `START` is page-aligned and
    // the range is inside one PML4 slot. The mapping above succeeds once
    // per boot, so this is the only reference to them.
    Ok(unsafe { core::slice::from_raw_parts_mut(START as *mut u64, words) })
}

/// Build the heap. Called once at boot, when the kernel has its own page
/// tables. The cap is a sixteenth of usable memory, within [`CAP_RANGE`].
pub(crate) fn init() -> Result<Stats, &'static str> {
    let cap = (frames::stats().total_bytes() / 16).clamp(CAP_RANGE.0, CAP_RANGE.1) / PAGE * PAGE;
    let words = metadata_words(cap).ok_or("bad heap cap")?;
    let base = (START + words as u64 * 8).next_multiple_of(PAGE);
    let config = Config {
        base,
        span: END - base,
        cap,
        checks: cfg!(debug_assertions),
    };
    let books = map_books(words)?;
    let heap = Heap::new(config, books, KernelPages).map_err(|_| "bad heap layout")?;
    let stats = heap.stats();
    *HEAP.lock() = Some(heap);
    Ok(stats)
}

/// Allocate memory for `layout`. The contents are not initialised.
pub(crate) fn alloc(layout: Layout) -> Result<NonNull<u8>, AllocError> {
    exceptions::assert_not_in_handler("heap allocation");
    let (size, align) = (layout.size() as u64, layout.align() as u64);
    let result = match HEAP.lock().as_mut() {
        Some(heap) => heap.alloc(size, align),
        None => Err(AllocError::OutOfFrames),
    };
    match result {
        Ok(addr) => NonNull::new(addr as *mut u8).ok_or(AllocError::NoAddressSpace),
        Err(AllocError::Corrupt { addr }) => {
            panic!("heap: freed object at {addr:#x} was written to")
        }
        Err(e) => {
            FAILED_SIZE.store(size, Relaxed);
            FAILED_ALIGN.store(align, Relaxed);
            Err(e)
        }
    }
}

/// Free memory [`alloc`] returned for the same `layout`.
///
/// # Safety
///
/// Nothing may use the memory afterwards. The heap itself catches a wrong
/// address or layout, and in debug builds a double free, and panics.
#[allow(unsafe_code)]
pub(crate) unsafe fn free(ptr: NonNull<u8>, layout: Layout) {
    exceptions::assert_not_in_handler("heap free");
    let addr = ptr.as_ptr() as u64;
    let result = HEAP
        .lock()
        .as_mut()
        .map(|heap| heap.free(addr, layout.size() as u64, layout.align() as u64));
    match result {
        Some(Ok(())) => {}
        Some(Err(e)) => panic!("bad heap free {addr:#x} ({layout:?}): {e:?}"),
        None => panic!("heap free before the heap exists"),
    }
}

/// The heap's counters; zero before [`init`].
pub(crate) fn stats() -> Stats {
    HEAP.lock().as_ref().map(Heap::stats).unwrap_or_default()
}

/// For the panic handler: if an allocation has failed, print the last
/// failed request and the counters. Takes the lock only if it is free,
/// because the panic may have come from code that holds it.
pub(crate) fn report_failure() {
    let (size, align) = (FAILED_SIZE.load(Relaxed), FAILED_ALIGN.load(Relaxed));
    if align == 0 {
        return;
    }
    let class = class_of(size, align).map(|c| fzkml_allocator::CLASSES[c]);
    crate::kprintln!("heap: last failed request {size} bytes align {align}, class {class:?}");
    if let Some(Some(heap)) = HEAP.try_lock().as_deref() {
        crate::kprintln!("{}", heap.stats());
    }
}

/// Rust's global allocator, on top of [`alloc`] and [`free`].
#[derive(Debug)]
struct Global;

#[cfg_attr(target_os = "none", global_allocator)]
static GLOBAL: Global = Global;

// SAFETY: `alloc` returns memory of at least the layout's size and
// alignment that no other live allocation overlaps, or null, and does not
// unwind (the kernel aborts on panic). `dealloc` passes on the caller's
// promise that the block came from here with this layout.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Global {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        alloc(layout).map_or(core::ptr::null_mut(), NonNull::as_ptr)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if let Some(ptr) = NonNull::new(ptr) {
            // SAFETY: the caller promises `ptr` came from `alloc` with
            // `layout` and is not used again.
            unsafe { free(ptr, layout) }
        }
    }
}
