//! Reading and editing the loader's page tables through the physmap
//! (ADR 0003). KOS-205 replaces this with the kernel's own page-table
//! management; for now the in-kernel tests use it to unmap a guard page.

use fzkml_boot_info::BootInfo;

const PRESENT: u64 = 1;
const HUGE: u64 = 1 << 7;
const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Entry `index` of the table at physical `table`, as a pointer into the
/// physmap.
fn entry(physmap: u64, table: u64, index: u64) -> *mut u64 {
    (physmap + table + index * 8) as *mut u64
}

#[allow(unsafe_code)]
fn read(p: *mut u64) -> u64 {
    // SAFETY: `p` points into a page-table page reached from the root the
    // loader handed over; every such page is RAM in a `BootStructures`
    // range, mapped read/write in the physmap (ADR 0003), and only this
    // CPU runs.
    unsafe { p.read_volatile() }
}

/// The page-table entry that maps `virt` with a 4 KiB page, or `None` if
/// `virt` is unmapped or mapped by a large page.
fn pte(info: &BootInfo<'_>, virt: u64) -> Option<*mut u64> {
    let h = info.header();
    let physmap = h.physmap_virt_base.get();
    let mut table = h.page_table_root_phys.get();
    for level in (1..4).rev() {
        let e = read(entry(physmap, table, (virt >> (12 + 9 * level)) & 0x1FF));
        if e & PRESENT == 0 || e & HUGE != 0 {
            return None;
        }
        table = e & ADDR_MASK;
    }
    Some(entry(physmap, table, (virt >> 12) & 0x1FF))
}

/// Unmap the 4 KiB page at `virt` and flush it from the TLB. Returns
/// `false`, changing nothing, if it is not mapped by a 4 KiB page.
///
/// For tests only: the caller makes sure nothing it still needs lives in
/// that page.
#[allow(unsafe_code)]
pub(crate) fn unmap_4k(info: &BootInfo<'_>, virt: u64) -> bool {
    let Some(p) = pte(info, virt) else {
        return false;
    };
    // SAFETY: as in `read`; the entry is a 4 KiB leaf the caller has given
    // up, so clearing it only makes that page fault from now on.
    unsafe { p.write_volatile(0) };
    // SAFETY: `invlpg` only drops the TLB entry for `virt`.
    unsafe { core::arch::asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags)) };
    true
}
