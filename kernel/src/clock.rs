//! Time (KOS-206): the HPET or the PIT as the reference, the local APIC
//! timer and the TSC calibrated against it, and a monotonic clock in
//! nanoseconds since [`init`].
//!
//! The clock's source, in order of preference:
//!
//! 1. the TSC, when CPUID reports it invariant (leaf 0x8000_0007, EDX bit
//!    8): it runs at a constant rate through P- and C-states;
//! 2. the HPET main counter, when the HPET is present and 64 bits wide;
//! 3. the TSC without the invariant flag, as a last resort, logged as such.
//!
//! [`now_ns`] converts ticks with a 32.32 fixed-point multiplier and never
//! returns less than it returned before: it keeps the largest value handed
//! out and returns that if the source steps back.
//!
//! The reference used for calibration is the HPET when there is one, else
//! PIT channel 2 in one-shot mode, gated through port 0x61.

// Parts of this are for the in-kernel tests and for drivers to come.
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use core::arch::x86_64::{__cpuid, _rdtsc};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};

use crate::arch::Pit;
use crate::{apic, devmap};

/// The calibration interval.
pub(crate) const CALIBRATION_MS: u64 = 50;
const PIT_HZ: u64 = 1_193_182;

const SOURCE_NONE: u8 = 0;
const SOURCE_TSC: u8 = 1;
const SOURCE_HPET: u8 = 2;

static SOURCE: AtomicU8 = AtomicU8::new(SOURCE_NONE);
static HPET_VIRT: AtomicU64 = AtomicU64::new(0);
static HPET_HZ: AtomicU64 = AtomicU64::new(0);
/// The HPET main counter is 64 bits wide (capabilities bit 13).
static HPET_64: AtomicBool = AtomicBool::new(false);
static TSC_HZ: AtomicU64 = AtomicU64::new(0);
static LAPIC_TIMER_HZ: AtomicU64 = AtomicU64::new(0);
/// Source ticks at [`init`].
static BASE: AtomicU64 = AtomicU64::new(0);
/// Nanoseconds per tick, as 32.32 fixed point.
static MULT: AtomicU64 = AtomicU64::new(0);
/// The largest value [`now_ns`] has returned.
static LAST: AtomicU64 = AtomicU64::new(0);

#[allow(unsafe_code)]
fn hpet_read(reg: u64) -> u64 {
    // SAFETY: `HPET_VIRT` is the HPET register page `devmap::map` mapped
    // uncached; the callers read 8-byte aligned registers, which has no
    // side effects.
    unsafe { ((HPET_VIRT.load(Relaxed) + reg) as *const u64).read_volatile() }
}

#[allow(unsafe_code)]
fn hpet_write(reg: u64, value: u64) {
    // SAFETY: as in `hpet_read`; the only write is the general
    // configuration register, to start the main counter.
    unsafe { ((HPET_VIRT.load(Relaxed) + reg) as *mut u64).write_volatile(value) }
}

#[allow(unsafe_code)]
pub(crate) fn rdtsc() -> u64 {
    // SAFETY: every x86-64 CPU has RDTSC, and CR4.TSD is clear, so it does
    // not fault in ring 0.
    unsafe { _rdtsc() }
}

fn hpet_counter() -> u64 {
    hpet_read(0xF0)
}

/// HPET ticks from `start` to `now`, two reads of the main counter, which
/// is 64 bits wide if `wide` and 32 bits wide otherwise. A 32-bit counter
/// wraps every 2^32 ticks (about 43 s at 100 MHz, 5 min at 14.318 MHz), and
/// a 64-bit read of it has an upper half that is zero or undefined, so only
/// the low 32 bits of the difference count. Without the mask, a wrap during
/// calibration reads as about 2^64 ticks: the wait ends at once and the TSC
/// and local APIC timer rates come out wrong.
pub(crate) fn hpet_ticks_between(start: u64, now: u64, wide: bool) -> u64 {
    let ticks = now.wrapping_sub(start);
    if wide { ticks } else { ticks & 0xFFFF_FFFF }
}

/// What [`init`] measured, for the boot log and the tests.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Summary {
    pub(crate) source: &'static str,
    pub(crate) reference: &'static str,
    pub(crate) hpet_hz: u64,
    pub(crate) tsc_hz: u64,
    pub(crate) tsc_invariant: bool,
    pub(crate) lapic_timer_hz: u64,
}

/// Start the HPET at `phys`, if given, then calibrate the TSC and, once
/// the local APIC is up, its timer, and start the clock.
pub(crate) fn init(hpet_phys: Option<u64>) -> Result<Summary, &'static str> {
    let mut hpet_64 = false;
    if let Some(phys) = hpet_phys {
        HPET_VIRT.store(devmap::map(phys, 1024)?, Relaxed);
        let caps = hpet_read(0);
        let period_fs = caps >> 32;
        // The specification caps the period at 100 ns.
        if period_fs == 0 || period_fs > 100_000_000 {
            return Err("HPET reports an invalid period");
        }
        HPET_HZ.store(1_000_000_000_000_000 / period_fs, Relaxed);
        hpet_64 = caps & (1 << 13) != 0;
        HPET_64.store(hpet_64, Relaxed);
        // Main counter on, legacy replacement routing off.
        let config = hpet_read(0x10);
        hpet_write(0x10, (config & !2) | 1);
    }
    let reference = if HPET_HZ.load(Relaxed) != 0 {
        "hpet"
    } else {
        "pit"
    };

    // Measure the TSC and the local APIC timer over the same interval.
    if apic::ready() {
        apic::timer_start_masked(u32::MAX);
    }
    let lapic_before = if apic::ready() {
        apic::timer_current()
    } else {
        0
    };
    let tsc_before = rdtsc();
    let elapsed_ns = wait_reference(CALIBRATION_MS);
    let tsc_after = rdtsc();
    let lapic_after = if apic::ready() {
        apic::timer_current()
    } else {
        0
    };
    if apic::ready() {
        apic::timer_stop();
    }
    let per_second =
        |ticks: u64| (u128::from(ticks) * 1_000_000_000 / u128::from(elapsed_ns)) as u64;
    let tsc_hz = per_second(tsc_after.wrapping_sub(tsc_before));
    TSC_HZ.store(tsc_hz, Relaxed);
    if apic::ready() {
        LAPIC_TIMER_HZ.store(per_second(u64::from(lapic_before - lapic_after)), Relaxed);
    }

    let ext = __cpuid(0x8000_0000).eax;
    let tsc_invariant = ext >= 0x8000_0007 && __cpuid(0x8000_0007).edx & (1 << 8) != 0;
    let (source, hz, name) = if tsc_invariant && tsc_hz != 0 {
        (SOURCE_TSC, tsc_hz, "tsc (invariant)")
    } else if hpet_64 {
        (SOURCE_HPET, HPET_HZ.load(Relaxed), "hpet")
    } else if tsc_hz != 0 {
        (SOURCE_TSC, tsc_hz, "tsc (not invariant)")
    } else {
        return Err("no clock source");
    };
    MULT.store(((1_000_000_000u128 << 32) / u128::from(hz)) as u64, Relaxed);
    SOURCE.store(source, Relaxed);
    BASE.store(raw(), Relaxed);
    LAST.store(0, Relaxed);
    Ok(Summary {
        source: name,
        reference,
        hpet_hz: HPET_HZ.load(Relaxed),
        tsc_hz,
        tsc_invariant,
        lapic_timer_hz: LAPIC_TIMER_HZ.load(Relaxed),
    })
}

/// Busy-wait about `ms` milliseconds on the reference and return how many
/// nanoseconds it measured.
fn wait_reference(ms: u64) -> u64 {
    let hpet_hz = HPET_HZ.load(Relaxed);
    if hpet_hz != 0 {
        let wide = HPET_64.load(Relaxed);
        let ticks = hpet_hz * ms / 1000;
        let start = hpet_counter();
        let mut elapsed = 0;
        while elapsed < ticks {
            core::hint::spin_loop();
            elapsed = hpet_ticks_between(start, hpet_counter(), wide);
        }
        return (u128::from(elapsed) * 1_000_000_000 / u128::from(hpet_hz)) as u64;
    }
    pit_wait_ms(ms)
}

/// Busy-wait about `ms` milliseconds (at most 54) on PIT channel 2 and
/// return the nanoseconds that is. Independent of the clock's source, so
/// the tests use it to check the clock.
pub(crate) fn pit_wait_ms(ms: u64) -> u64 {
    // PIT channel 2, mode 0, gate on, speaker off. The count is at most
    // 65535 ticks (about 54.9 ms).
    let ticks = (PIT_HZ * ms / 1000).min(0xFFFF);
    let gate = Pit::Gate.read();
    Pit::Gate.write((gate & !0x02) | 0x01);
    Pit::Command.write(0xB0); // channel 2, low then high byte, mode 0
    Pit::Channel2.write(ticks as u8);
    Pit::Channel2.write((ticks >> 8) as u8);
    // Restart the count by pulsing the gate.
    let g = Pit::Gate.read();
    Pit::Gate.write(g & !0x01);
    Pit::Gate.write(g | 0x01);
    while Pit::Gate.read() & 0x20 == 0 {
        core::hint::spin_loop();
    }
    Pit::Gate.write(gate);
    ticks * 1_000_000_000 / PIT_HZ
}

fn raw() -> u64 {
    match SOURCE.load(Relaxed) {
        SOURCE_TSC => rdtsc(),
        SOURCE_HPET => hpet_counter(),
        _ => 0,
    }
}

/// Nanoseconds since [`init`] straight from the source, without the
/// never-decreases guard of [`now_ns`]; the tests check the source with it.
pub(crate) fn source_ns() -> u64 {
    let ticks = raw().wrapping_sub(BASE.load(Relaxed));
    ((u128::from(ticks) * u128::from(MULT.load(Relaxed))) >> 32) as u64
}

/// Nanoseconds since [`init`]; 0 before it. Never decreases.
pub(crate) fn now_ns() -> u64 {
    let ns = source_ns();
    let last = LAST.fetch_max(ns, Relaxed);
    ns.max(last)
}

/// The time stamp counter's calibrated rate, in Hz; 0 if it was not
/// calibrated.
#[cfg(feature = "qemu-test")]
pub(crate) fn tsc_hz() -> u64 {
    TSC_HZ.load(Relaxed)
}

/// The local APIC timer's calibrated rate at divide-by-16, in Hz; 0 if it
/// was not calibrated.
pub(crate) fn lapic_timer_hz() -> u64 {
    LAPIC_TIMER_HZ.load(Relaxed)
}
