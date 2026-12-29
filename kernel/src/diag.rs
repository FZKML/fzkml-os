//! Panic and fault diagnostics (KOS-210).
//!
//! On a panic or a fatal CPU exception the kernel prints, on serial and
//! the framebuffer console:
//!
//! - `fzkml-diag: build-id <hex> source <rev>`: the GNU build ID linked
//!   into the image (linker.ld) and the source revision, so a log can be
//!   matched to the exact ELF;
//! - `fzkml-diag: thread <id> <name>`: the current thread, or `thread boot`
//!   before the scheduler starts;
//! - for an exception, the vector, error code, faulting RIP, CR2 for a
//!   page fault, and the general registers (`exceptions.rs`);
//! - `fzkml-backtrace: #<n> <address>` lines: the return addresses on the
//!   frame-pointer chain, raw. `tools/symbolize` turns them into function
//!   names against the kernel ELF.
//!
//! What is printed is public-safe: addresses and register values only, and
//! no memory contents beyond the return addresses of the stack trace.
//!
//! The walk follows RBP only while it stays inside a known kernel stack
//! (the current thread's and the IST stacks), 8-byte aligned and strictly
//! increasing, and stops after [`MAX_FRAMES`], so a corrupt chain ends the
//! trace rather than faulting.

use core::ops::Range;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use crate::{SOURCE_REV, cpu, kprintln, sched};

const MAX_FRAMES: usize = 32;

static STACK_START: AtomicU64 = AtomicU64::new(0);
static STACK_END: AtomicU64 = AtomicU64::new(0);
/// Set once the exception path has printed the diagnostics, so the panic
/// that follows does not print them again.
static REPORTED: AtomicBool = AtomicBool::new(false);

/// Record the stack in use (virtual range): the boot stack, then the current
/// thread's. The walk trusts it and the IST stacks.
pub(crate) fn set_stack(start: u64, end: u64) {
    STACK_START.store(start, Relaxed);
    STACK_END.store(end, Relaxed);
}

/// The stack in use, as [`set_stack`] recorded it.
pub(crate) fn stack() -> Range<u64> {
    STACK_START.load(Relaxed)..STACK_END.load(Relaxed)
}

fn on_known_stack(addr: u64, len: u64) -> bool {
    let end = addr.saturating_add(len);
    let current = stack();
    let within = |r: &Range<u64>| r.start <= addr && end <= r.end;
    within(&current)
        || [cpu::IST_DOUBLE_FAULT, cpu::IST_NMI, cpu::IST_MACHINE_CHECK]
            .into_iter()
            .any(|i| within(&cpu::ist_stack(i)))
}

// SAFETY: linker.ld defines both symbols, as addresses in `.rodata`; only
// their addresses are taken.
#[allow(unsafe_code)]
unsafe extern "C" {
    static __build_id_start: u8;
    static __build_id_end: u8;
}

/// The build ID: the descriptor of the GNU note linker.ld places between
/// `__build_id_start` and `__build_id_end`.
#[allow(unsafe_code)]
pub(crate) fn build_id() -> &'static [u8] {
    let start = &raw const __build_id_start;
    let len = (&raw const __build_id_end as usize).saturating_sub(start as usize);
    // SAFETY: the two symbols delimit the note in `.rodata`, which is
    // mapped read-only for the kernel's lifetime.
    let note = unsafe { core::slice::from_raw_parts(start, len) };
    // Note header: namesz, descsz, type, then "GNU\0" and the descriptor.
    if note.len() < 16 || &note[12..16] != b"GNU\0" {
        return &[];
    }
    let descsz = u32::from_le_bytes([note[4], note[5], note[6], note[7]]) as usize;
    note.get(16..16 + descsz).unwrap_or(&[])
}

/// Print the build ID line.
pub(crate) fn print_build_id() {
    kprintln!(
        "fzkml-diag: build-id {} source {SOURCE_REV}",
        Hex(build_id())
    );
}

struct Hex<'a>(&'a [u8]);

impl core::fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

#[allow(unsafe_code)]
fn read_u64(addr: u64) -> u64 {
    // SAFETY: callers pass only 8-byte-aligned addresses that
    // `on_known_stack` placed inside a mapped kernel stack.
    unsafe { (addr as *const u64).read_volatile() }
}

/// The current frame pointer.
#[allow(unsafe_code)]
#[cfg_attr(not(target_os = "none"), allow(dead_code))]
pub(crate) fn current_rbp() -> u64 {
    let rbp: u64;
    // SAFETY: reads RBP; no memory access.
    unsafe {
        core::arch::asm!("mov {}, rbp", out(reg) rbp, options(nomem, nostack, preserves_flags))
    };
    rbp
}

/// Print the build ID, the thread and the backtrace. `first` is the
/// faulting RIP for an exception (printed as frame #0); the walk starts at
/// frame pointer `rbp`. Prints once: later calls do nothing.
pub(crate) fn report(first: Option<u64>, rbp: u64) {
    if REPORTED.swap(true, Relaxed) {
        return;
    }
    print_build_id();
    sched::print_current();
    let mut n = 0;
    if let Some(rip) = first {
        kprintln!("fzkml-backtrace: #{n} {rip:#018x}");
        n += 1;
    }
    let mut fp = rbp;
    let mut why = "end of chain";
    while n < MAX_FRAMES {
        if fp == 0 {
            break;
        }
        if !fp.is_multiple_of(8) || !on_known_stack(fp, 16) {
            why = "frame pointer outside the known stacks";
            break;
        }
        let ret = read_u64(fp + 8);
        if ret == 0 {
            break;
        }
        kprintln!("fzkml-backtrace: #{n} {ret:#018x}");
        n += 1;
        let next = read_u64(fp);
        if next != 0 && next <= fp {
            why = "frame pointer did not increase";
            break;
        }
        fp = next;
    }
    if n == MAX_FRAMES {
        why = "frame limit";
    }
    kprintln!("fzkml-diag: backtrace ends ({why}), {n} frames");
}
