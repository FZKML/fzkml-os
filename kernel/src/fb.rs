//! Early framebuffer console (KOS-108).
//!
//! When BootInfo describes a framebuffer, the kernel maps it uncached at a
//! fixed window, outside the physmap (ADR 0003: the physmap never covers
//! the framebuffer), and draws `kprintln!` output on it with the 5×7 font
//! scaled 2×. Without a framebuffer, or with one this console cannot use,
//! output stays on serial only and nothing is reported as an error.
//!
//! The console wraps to the top when it reaches the bottom, clearing each
//! line before it is written, instead of scrolling: scrolling reads the
//! framebuffer back, which is slow on uncached memory.
//!
//! Page tables: the window's PDPT, PD and up to two edge page tables come
//! from a pool in the kernel's own `.bss`, whose physical address follows
//! from BootInfo's kernel range. The PML4 is edited through the physmap,
//! where ADR 0003 maps the `BootStructures` range read/write.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use fzkml_boot_info::{BootInfo, FB_FORMAT_BGRX, FB_FORMAT_RGBX, FLAG_FRAMEBUFFER};

use crate::arch;
use crate::font;

/// Virtual base of the framebuffer window: PML4 slot 508, which the
/// physmap (slots 256 up) does not reach below 126 TiB of RAM, and the
/// kernel image (slot 511) does not use.
const WINDOW: u64 = 0xFFFF_FE00_0000_0000;
/// Largest framebuffer the window maps (one page directory).
const MAX_BYTES: u64 = 1 << 30;
const LARGE: u64 = 2 << 20;
const PAGE: u64 = 4096;

const PRESENT: u64 = 1;
const WRITABLE: u64 = 1 << 1;
const WRITE_THROUGH: u64 = 1 << 3;
const CACHE_DISABLE: u64 = 1 << 4;
const HUGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const DEVICE: u64 = PRESENT | WRITABLE | WRITE_THROUGH | CACHE_DISABLE | NO_EXECUTE;

const SCALE: usize = 2;
const CELL_W: usize = (font::WIDTH + 1) * SCALE;
const CELL_H: usize = (font::HEIGHT + 1) * SCALE;
const FOREGROUND: u32 = 0x00D0_D0D0;
const BACKGROUND: u32 = 0x0010_1820;

/// PDPT, PD and two page tables, page-aligned.
#[repr(C, align(4096))]
struct TablePool([[u64; 512]; 4]);

static mut TABLES: TablePool = TablePool([[0; 512]; 4]);

static ACTIVE: AtomicBool = AtomicBool::new(false);
static BASE: AtomicUsize = AtomicUsize::new(0);
static WIDTH: AtomicUsize = AtomicUsize::new(0);
static HEIGHT: AtomicUsize = AtomicUsize::new(0);
static STRIDE: AtomicUsize = AtomicUsize::new(0);
static BLUE_LOW: AtomicBool = AtomicBool::new(true);
static COL: AtomicUsize = AtomicUsize::new(0);
static ROW: AtomicUsize = AtomicUsize::new(0);

/// Why the console stayed off.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Absent {
    NoFramebuffer,
    UnsupportedFormat,
    TooLarge,
    WindowInUse,
}

impl core::fmt::Display for Absent {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Absent::NoFramebuffer => "none",
            Absent::UnsupportedFormat => "unsupported pixel format",
            Absent::TooLarge => "larger than the 1 GiB window",
            Absent::WindowInUse => "window slot already mapped",
        })
    }
}

/// Map the framebuffer BootInfo describes and clear it. Call once, after
/// validation, before anything else uses the window.
pub(crate) fn init(info: &BootInfo<'_>) -> Result<(), Absent> {
    let h = info.header();
    if h.flags.get() & FLAG_FRAMEBUFFER == 0 {
        return Err(Absent::NoFramebuffer);
    }
    let blue_low = match h.fb_format.get() {
        FB_FORMAT_BGRX => true,
        FB_FORMAT_RGBX => false,
        _ => return Err(Absent::UnsupportedFormat),
    };
    let (phys, stride, width, height) = (
        h.fb_phys.get(),
        u64::from(h.fb_stride.get()),
        h.fb_width.get() as usize,
        h.fb_height.get() as usize,
    );
    // Only the visible part is mapped; validation checked fb_size covers it.
    let bytes = stride * height as u64;
    let offset = phys % LARGE;
    if offset + bytes > MAX_BYTES {
        return Err(Absent::TooLarge);
    }
    map_window(info, phys - offset, offset + bytes)?;

    BLUE_LOW.store(blue_low, Relaxed);
    BASE.store((WINDOW + offset) as usize, Relaxed);
    WIDTH.store(width, Relaxed);
    HEIGHT.store(height, Relaxed);
    STRIDE.store(stride as usize, Relaxed);
    fill(0, 0, width, height, BACKGROUND);
    ACTIVE.store(true, Relaxed);
    Ok(())
}

/// Whether the console is drawing.
pub(crate) fn active() -> bool {
    ACTIVE.load(Relaxed)
}

/// `(width, height)` in pixels, when active.
pub(crate) fn size() -> Option<(usize, usize)> {
    active().then(|| (WIDTH.load(Relaxed), HEIGHT.load(Relaxed)))
}

/// Map physical `start..start + len` (start 2 MiB-aligned) at `WINDOW`.
#[allow(unsafe_code)]
fn map_window(info: &BootInfo<'_>, start: u64, len: u64) -> Result<(), Absent> {
    let h = info.header();
    let physmap = h.physmap_virt_base.get();
    let kernel_phys = h.kernel_phys_start.get();
    let kernel_virt = h.kernel_virt_start.get();
    let pool = (&raw mut TABLES).cast::<[u64; 512]>();
    // The pool is in the kernel image, so its physical address is the
    // image's physical start plus its offset in the image.
    let phys_of = |table: *mut [u64; 512]| kernel_phys + (table as u64 - kernel_virt);
    let pml4 = (physmap + h.page_table_root_phys.get()) as *mut u64;
    let slot = ((WINDOW >> 39) & 0x1FF) as usize;

    // SAFETY: the root table is in a `BootStructures` range, which ADR 0003
    // maps read/write in the physmap at this address; this CPU is the only
    // one running and nothing else is editing the tables. Slot 508 is
    // checked to be unused before it is written.
    let pml4_entry = unsafe { &mut *pml4.wrapping_add(slot) };
    if *pml4_entry & PRESENT != 0 {
        return Err(Absent::WindowInUse);
    }
    // SAFETY: `pool` points at the four page-sized tables of TABLES, which
    // only this function uses, and only once (init is called once).
    let tables = unsafe { &mut *core::ptr::slice_from_raw_parts_mut(pool, 4) };
    let (pdpt, rest) = tables.split_at_mut(1);
    let (pd, pts) = rest.split_at_mut(1);
    let (pdpt, pd) = (&mut pdpt[0], &mut pd[0]);
    let mut next_pt = 0;

    let mut p = start;
    while p < start + len {
        let v = WINDOW + (p - start);
        let pd_index = ((v >> 21) & 0x1FF) as usize;
        if p.is_multiple_of(LARGE) && start + len - p >= LARGE {
            pd[pd_index] = p | DEVICE | HUGE;
            p += LARGE;
        } else {
            // A partial 2 MiB block: only at the end, as `start` is aligned.
            let pt = pts.get_mut(next_pt).ok_or(Absent::TooLarge)?;
            next_pt += 1;
            let block_end = (p + LARGE).min(start + len);
            let mut q = p;
            while q < block_end {
                pt[((q >> 12) & 0x1FF) as usize] = q | DEVICE;
                q += PAGE;
            }
            pd[pd_index] = phys_of(pt) | PRESENT | WRITABLE;
            p += LARGE;
        }
    }
    pdpt[0] = phys_of(pd) | PRESENT | WRITABLE;
    *pml4_entry = phys_of(pdpt) | PRESENT | WRITABLE;
    arch::flush_tlb();
    Ok(())
}

fn pixel(colour: u32) -> u32 {
    if BLUE_LOW.load(Relaxed) {
        colour
    } else {
        // RGBX: red in the lowest byte.
        (colour & 0x0000_FF00) | ((colour >> 16) & 0xFF) | ((colour & 0xFF) << 16)
    }
}

/// Fill a rectangle, clipped to the screen.
#[allow(unsafe_code)]
fn fill(x: usize, y: usize, w: usize, h: usize, colour: u32) {
    let (base, width, height, stride) = (
        BASE.load(Relaxed),
        WIDTH.load(Relaxed),
        HEIGHT.load(Relaxed),
        STRIDE.load(Relaxed),
    );
    let value = pixel(colour);
    for row in y..(y + h).min(height) {
        for col in x..(x + w).min(width) {
            let at = (base + row * stride + col * 4) as *mut u32;
            // SAFETY: `row < height` and `col < width`, so the address is
            // inside the visible framebuffer, which `map_window` mapped
            // uncached and writable at `base`.
            unsafe { at.write_volatile(value) };
        }
    }
}

fn draw_char(c: u8, col: usize, row: usize) {
    let (x0, y0) = (col * CELL_W, row * CELL_H);
    fill(x0, y0, CELL_W, CELL_H, BACKGROUND);
    for (dy, bits) in font::glyph(c).iter().enumerate() {
        for dx in 0..font::WIDTH {
            if bits & (1 << (font::WIDTH - 1 - dx)) != 0 {
                fill(
                    x0 + SCALE + dx * SCALE,
                    y0 + SCALE + dy * SCALE,
                    SCALE,
                    SCALE,
                    FOREGROUND,
                );
            }
        }
    }
}

fn newline() {
    let rows = HEIGHT.load(Relaxed) / CELL_H;
    let row = (ROW.load(Relaxed) + 1) % rows.max(1);
    ROW.store(row, Relaxed);
    COL.store(0, Relaxed);
    fill(0, row * CELL_H, WIDTH.load(Relaxed), CELL_H, BACKGROUND);
}

/// Draw text at the cursor. Does nothing while the console is off.
pub(crate) fn write_str(s: &str) {
    if !active() {
        return;
    }
    let cols = WIDTH.load(Relaxed) / CELL_W;
    for b in s.bytes() {
        match b {
            b'\n' => newline(),
            b'\r' => COL.store(0, Relaxed),
            _ => {
                if COL.load(Relaxed) >= cols {
                    newline();
                }
                draw_char(b, COL.load(Relaxed), ROW.load(Relaxed));
                COL.store(COL.load(Relaxed) + 1, Relaxed);
            }
        }
    }
}

/// The framebuffer console as a `core::fmt::Write` sink.
#[derive(Debug)]
pub(crate) struct Console;

impl core::fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        write_str(s);
        Ok(())
    }
}
