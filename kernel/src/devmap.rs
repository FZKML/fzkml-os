//! The kernel device window (ADR 0006, PML4 slot 472): uncached mappings
//! of the kernel's own MMIO (local APIC, I/O APIC, HPET) and of firmware
//! tables outside the physmap (KOS-206).
//!
//! Until KOS-205 builds the kernel's own page tables, this edits the
//! loader's, as the framebuffer window does: one PDPT, one page directory
//! and one page table, all static in the kernel image, give the window's
//! first 2 MiB (512 pages). KOS-205 carries the slot over to its tables.
//! Pages are handed out in order and never unmapped; asking again for pages
//! already mapped returns the same addresses.
//!
//! Every page is mapped read/write, no-execute and uncached (PCD and PWT:
//! PAT entry 3, UC, in the power-on PAT).

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use fzkml_boot_info::BootInfo;

use crate::cpu;

/// Base of PML4 slot 472.
pub(crate) const WINDOW: u64 = 0xFFFF_EC00_0000_0000;
const SLOT: u64 = 472;
const PAGES: usize = 512;

const PRESENT: u64 = 1;
const WRITABLE: u64 = 1 << 1;
const WRITE_THROUGH: u64 = 1 << 3;
const CACHE_DISABLE: u64 = 1 << 4;
const ACCESSED: u64 = 1 << 5;
const DIRTY: u64 = 1 << 6;
const NO_EXECUTE: u64 = 1 << 63;
const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

#[repr(C, align(4096))]
struct Table([AtomicU64; 512]);

static PDPT: Table = Table([const { AtomicU64::new(0) }; 512]);
static PD: Table = Table([const { AtomicU64::new(0) }; 512]);
static PT: Table = Table([const { AtomicU64::new(0) }; 512]);
/// Page-table entries handed out so far.
static USED: AtomicUsize = AtomicUsize::new(0);
/// Leaf flags; set by [`init`].
static LEAF: AtomicU64 = AtomicU64::new(0);

/// Physical address of a static in the kernel image (ADR 0003: one
/// contiguous copy, so the offset is the same for every byte).
fn image_phys(info: &BootInfo<'_>, virt: u64) -> u64 {
    let h = info.header();
    virt - h.kernel_virt_start.get() + h.kernel_phys_start.get()
}

/// Install the window in the loader's PML4. Called once, before anything
/// is mapped, with interrupts masked.
#[allow(unsafe_code)]
pub(crate) fn init(info: &BootInfo<'_>) -> Result<(), &'static str> {
    let h = info.header();
    let pml4e = (h.physmap_virt_base.get() + h.page_table_root_phys.get() + SLOT * 8) as *mut u64;
    // SAFETY: the root page-table page is RAM in a `BootStructures` range,
    // mapped read/write in the physmap (ADR 0003), and only this CPU runs.
    let old = unsafe { pml4e.read_volatile() };
    if old != 0 {
        return Err("PML4 slot 472 is already in use");
    }
    let nx = if cpu::features().nx { NO_EXECUTE } else { 0 };
    LEAF.store(
        PRESENT | WRITABLE | WRITE_THROUGH | CACHE_DISABLE | nx,
        Relaxed,
    );
    let link = PRESENT | WRITABLE;
    PD.0[0].store(image_phys(info, &raw const PT as u64) | link, Relaxed);
    PDPT.0[0].store(image_phys(info, &raw const PD as u64) | link, Relaxed);
    let pdpt = image_phys(info, &raw const PDPT as u64) | link;
    // SAFETY: as above. The entry was empty, so no translation changes;
    // the tables it points at are static, page aligned and zero but for
    // the links just written.
    unsafe { pml4e.write_volatile(pdpt) };
    Ok(())
}

/// Map the physical range `[phys, phys + len)` and return the virtual
/// address of `phys`. Fails when the window is full or not installed.
pub(crate) fn map(phys: u64, len: u64) -> Result<u64, &'static str> {
    let leaf = LEAF.load(Relaxed);
    if leaf == 0 {
        return Err("device window not installed");
    }
    let first = phys & ADDR_MASK;
    let end = phys.checked_add(len.max(1)).ok_or("range wraps")?;
    let pages = (end - first).div_ceil(4096) as usize;
    let used = USED.load(Relaxed);
    // Already mapped as one run?
    // The CPU sets the accessed and dirty bits in entries it has used.
    let maps = |i: usize, p: usize| {
        PT.0[i + p].load(Relaxed) & !(ACCESSED | DIRTY) == (first + 4096 * p as u64) | leaf
    };
    if let Some(i) = (0..used.saturating_sub(pages - 1)).find(|&i| (0..pages).all(|p| maps(i, p))) {
        return Ok(WINDOW + 4096 * i as u64 + (phys - first));
    }
    if used + pages > PAGES {
        return Err("device window is full");
    }
    for p in 0..pages {
        // The entries were never present, so there is no stale TLB entry
        // to flush.
        PT.0[used + p].store((first + 4096 * p as u64) | leaf, Relaxed);
    }
    USED.store(used + pages, Relaxed);
    Ok(WINDOW + 4096 * used as u64 + (phys - first))
}

/// Pages mapped so far, for the boot log.
pub(crate) fn pages_used() -> usize {
    USED.load(Relaxed)
}
