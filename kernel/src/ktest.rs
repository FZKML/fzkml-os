//! In-kernel tests (KOS-202), in the `qemu-test` build only.
//!
//! The registry is the explicit [`TESTS`] table rather than
//! `custom_test_frameworks`, so it builds on the pinned stable toolchain. A
//! test is a plain function that returns `Err(why)` or panics to fail.
//!
//! Two command-line words select what runs:
//!
//! - `fzkml.test=ktest`: every test marked `suite`, in table order, in one
//!   boot. Each prints `fzkml-test: ktest.<name> pass` or `... fail`, which
//!   the QEMU harness records (ADR 0005); the run exits 0x10 if all passed
//!   and 0x11 otherwise. A test that panics ends the boot: it is reported
//!   as failed and the run exits 0x11.
//! - `fzkml.ktest=<name>`: that one test, alone in its boot. This is how
//!   tests that must panic or fault run (`Expect::Panic`, `Expect::Fault`):
//!   the expected panic or fault is the pass, and returning normally is the
//!   failure. A name not in the table is a failure.
//!
//! A test that is expected to panic does not print the `fzkml-panic:`
//! marker, which the harness treats as a failure in any run: the panic
//! handler asks [`on_panic`] first.

use core::sync::atomic::{AtomicUsize, Ordering};

use fzkml_boot_info::{BootInfo, MemoryKind, PAGE_SIZE};

use crate::{EXIT_FAIL, EXIT_PASS, apic, arch, clock, devmap, irq, kprintln, serial};

/// What a test must do to pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Expect {
    /// Return `Ok(())`.
    Pass,
    /// Panic.
    Panic,
    /// Raise this CPU exception (reported through [`on_fault`]).
    Fault(u8),
}

/// One registered test.
#[derive(Debug)]
pub(crate) struct Test {
    /// Reported as `ktest.<name>`: lowercase letters, digits, `.`, `-`.
    pub(crate) name: &'static str,
    pub(crate) expect: Expect,
    /// Run by `fzkml.test=ktest`. Tests that must panic or fault, and the
    /// deliberately failing self-test, run only in a boot of their own.
    pub(crate) suite: bool,
    pub(crate) run: fn(&BootInfo<'_>) -> Result<(), &'static str>,
}

/// The registry. Add a test by adding a row.
pub(crate) static TESTS: &[Test] = &[
    Test {
        name: "boot-info.map-sorted",
        expect: Expect::Pass,
        suite: true,
        run: map_sorted,
    },
    Test {
        name: "boot-info.reservations-in-map",
        expect: Expect::Pass,
        suite: true,
        run: reservations_in_map,
    },
    Test {
        name: "boot-info.cmdline-selects-ktest",
        expect: Expect::Pass,
        suite: true,
        run: cmdline_selects_ktest,
    },
    Test {
        name: "arch.pit-wait",
        expect: Expect::Pass,
        suite: true,
        run: pit_wait,
    },
    Test {
        name: "cpu.breakpoint-returns",
        expect: Expect::Pass,
        suite: true,
        run: breakpoint_returns,
    },
    Test {
        name: "cpu.protection-features",
        expect: Expect::Pass,
        suite: true,
        run: protection_features,
    },
    Test {
        name: "devmap.reuses-pages",
        expect: Expect::Pass,
        suite: true,
        run: devmap_reuses_pages,
    },
    Test {
        name: "apic.serial-irq",
        expect: Expect::Pass,
        suite: true,
        run: serial_irq,
    },
    Test {
        name: "clock.calibrated",
        expect: Expect::Pass,
        suite: true,
        run: clock_calibrated,
    },
    Test {
        name: "clock.monotonic",
        expect: Expect::Pass,
        suite: true,
        run: clock_monotonic,
    },
    Test {
        name: "clock.hpet-wrap",
        expect: Expect::Pass,
        suite: true,
        run: clock_hpet_wrap,
    },
    Test {
        name: "timer.tick-rate",
        expect: Expect::Pass,
        suite: true,
        run: timer_tick_rate,
    },
    Test {
        name: "cpu.stack-overflow-double-fault",
        expect: Expect::Fault(8),
        suite: false,
        run: stack_overflow_double_fault,
    },
    Test {
        name: "cpu.write-read-only-faults",
        expect: Expect::Fault(14),
        suite: false,
        run: write_read_only_faults,
    },
    Test {
        name: "diag.nested-fault-backtrace",
        expect: Expect::Fault(14),
        suite: false,
        run: nested_fault_backtrace,
    },
    Test {
        name: "selftest.should-panic",
        expect: Expect::Panic,
        suite: false,
        run: selftest_should_panic,
    },
    // Fails on purpose: the workflow boots it alone and expects a failure
    // naming it, which shows a failing test turns the run red.
    Test {
        name: "selftest.fail",
        expect: Expect::Pass,
        suite: false,
        run: selftest_fail,
    },
];

const NONE: usize = usize::MAX;
/// Index in [`TESTS`] of the test running now, or `NONE`.
static CURRENT: AtomicUsize = AtomicUsize::new(NONE);

/// Run what the command line selects, if it selects tests; otherwise
/// return.
pub(crate) fn run_selected(info: &BootInfo<'_>) {
    let words = || info.cmdline().split(' ');
    if let Some(name) = words().find_map(|w| w.strip_prefix("fzkml.ktest=")) {
        run_one(info, name);
    }
    if words().any(|w| w == "fzkml.test=ktest") {
        run_suite(info);
    }
}

fn run_suite(info: &BootInfo<'_>) -> ! {
    let (mut passed, mut failed) = (0, 0);
    for (i, t) in TESTS.iter().enumerate().filter(|(_, t)| t.suite) {
        kprintln!("ktest: run {}", t.name);
        CURRENT.store(i, Ordering::SeqCst);
        let result = (t.run)(info);
        CURRENT.store(NONE, Ordering::SeqCst);
        match result {
            Ok(()) => {
                kprintln!("fzkml-test: ktest.{} pass", t.name);
                passed += 1;
            }
            Err(why) => {
                kprintln!("ktest: {} failed: {why}", t.name);
                kprintln!("fzkml-test: ktest.{} fail", t.name);
                failed += 1;
            }
        }
    }
    kprintln!("ktest: {passed} passed, {failed} failed");
    arch::exit_qemu(if failed == 0 { EXIT_PASS } else { EXIT_FAIL })
}

fn run_one(info: &BootInfo<'_>, name: &str) -> ! {
    let Some((i, t)) = TESTS.iter().enumerate().find(|(_, t)| t.name == name) else {
        kprintln!("ktest: no test named {name:?}");
        arch::exit_qemu(EXIT_FAIL)
    };
    kprintln!("ktest: run {} alone, expecting {:?}", t.name, t.expect);
    CURRENT.store(i, Ordering::SeqCst);
    let result = (t.run)(info);
    CURRENT.store(NONE, Ordering::SeqCst);
    match (t.expect, result) {
        (Expect::Pass, Ok(())) => {
            kprintln!("fzkml-test: ktest.{} pass", t.name);
            arch::exit_qemu(EXIT_PASS)
        }
        (Expect::Pass, Err(why)) => {
            kprintln!("ktest: {} failed: {why}", t.name);
            kprintln!("fzkml-test: ktest.{} fail", t.name);
            arch::exit_qemu(EXIT_FAIL)
        }
        (expect, _) => {
            kprintln!("ktest: {} returned; expected {expect:?}", t.name);
            kprintln!("fzkml-test: ktest.{} fail", t.name);
            arch::exit_qemu(EXIT_FAIL)
        }
    }
}

/// Called by the panic handler first. If a test is running, report it and
/// end the run: an expected panic passes, any other fails. Returns if no
/// test is running.
pub(crate) fn on_panic(message: &dyn core::fmt::Display) {
    let i = CURRENT.swap(NONE, Ordering::SeqCst);
    let Some(t) = TESTS.get(i) else {
        return;
    };
    if t.expect == Expect::Panic {
        kprintln!("ktest: {} panicked as expected: {message}", t.name);
        kprintln!("fzkml-test: ktest.{} pass", t.name);
        arch::exit_qemu(EXIT_PASS)
    }
    kprintln!("ktest: {} panicked: {message}", t.name);
    kprintln!("fzkml-test: ktest.{} fail", t.name);
    arch::exit_qemu(EXIT_FAIL)
}

/// Called by the exception handler: if a test is running, report exception
/// `vector` and end the run. The expected vector passes unless the handler
/// found a `problem` with how it was delivered (such as the wrong stack).
/// Returns if no test is running.
pub(crate) fn on_fault(vector: u8, problem: Option<&'static str>) {
    let i = CURRENT.swap(NONE, Ordering::SeqCst);
    let Some(t) = TESTS.get(i) else {
        return;
    };
    if let Some(why) = problem {
        kprintln!("ktest: {} raised vector {vector}, but {why}", t.name);
        kprintln!("fzkml-test: ktest.{} fail", t.name);
        arch::exit_qemu(EXIT_FAIL)
    }
    if t.expect == Expect::Fault(vector) {
        kprintln!("ktest: {} raised vector {vector} as expected", t.name);
        kprintln!("fzkml-test: ktest.{} pass", t.name);
        arch::exit_qemu(EXIT_PASS)
    }
    kprintln!("ktest: {} raised vector {vector}", t.name);
    kprintln!("fzkml-test: ktest.{} fail", t.name);
    arch::exit_qemu(EXIT_FAIL)
}

fn check(ok: bool, why: &'static str) -> Result<(), &'static str> {
    if ok { Ok(()) } else { Err(why) }
}

// --- Tests -------------------------------------------------------------------

/// The map the kernel received is sorted, page-aligned and without
/// overlaps, checked here independently of the validator.
fn map_sorted(info: &BootInfo<'_>) -> Result<(), &'static str> {
    let map = info.memory_map();
    check(!map.is_empty(), "empty memory map")?;
    for e in map {
        check(
            e.phys_start.get().is_multiple_of(PAGE_SIZE)
                && e.length.get().is_multiple_of(PAGE_SIZE),
            "entry not page-aligned",
        )?;
    }
    for w in map.windows(2) {
        check(
            w[0].end() <= u128::from(w[1].phys_start.get()),
            "entries overlap or are unsorted",
        )?;
    }
    Ok(())
}

/// Each loader reservation lies inside an entry of its own kind.
fn reservations_in_map(info: &BootInfo<'_>) -> Result<(), &'static str> {
    let h = info.header();
    let within = |start: u64, len: u64, kind: MemoryKind| {
        info.memory_map().iter().any(|e| {
            e.memory_kind() == Some(kind)
                && e.phys_start.get() <= start
                && u128::from(start) + u128::from(len) <= e.end()
        })
    };
    check(
        within(
            h.kernel_phys_start.get(),
            h.kernel_size.get(),
            MemoryKind::KernelImage,
        ),
        "kernel image not in a KernelImage entry",
    )?;
    check(
        within(
            h.stack_phys.get(),
            h.stack_size.get(),
            MemoryKind::BootStack,
        ),
        "stack not in a BootStack entry",
    )?;
    check(
        within(
            h.bootinfo_phys.get(),
            u64::from(h.total_size.get()),
            MemoryKind::BootInfo,
        ),
        "BootInfo not in a BootInfo entry",
    )
}

/// The command line reached the kernel intact enough to select this run.
fn cmdline_selects_ktest(info: &BootInfo<'_>) -> Result<(), &'static str> {
    check(
        info.cmdline()
            .split(' ')
            .any(|w| w == "fzkml.test=ktest" || w.starts_with("fzkml.ktest=")),
        "command line does not select ktest",
    )
}

/// The PIT busy-wait returns.
fn pit_wait(_: &BootInfo<'_>) -> Result<(), &'static str> {
    arch::wait_ms(60);
    Ok(())
}

fn selftest_should_panic(_: &BootInfo<'_>) -> Result<(), &'static str> {
    panic!("selftest.should-panic panics on purpose");
}

fn selftest_fail(_: &BootInfo<'_>) -> Result<(), &'static str> {
    Err("fails on purpose, to show a failing test turns the run red")
}

/// `int3` reaches the breakpoint handler, which returns here.
#[allow(unsafe_code)]
fn breakpoint_returns(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let before = crate::exceptions::BREAKPOINTS.load(Ordering::SeqCst);
    // SAFETY: the IDT's #BP gate leads to a handler that returns with all
    // registers restored.
    unsafe { core::arch::asm!("int3") };
    let after = crate::exceptions::BREAKPOINTS.load(Ordering::SeqCst);
    check(after == before + 1, "breakpoint handler did not run once")
}

/// NX and write-protect are on, as ADR 0003 requires of the loader.
fn protection_features(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let f = crate::cpu::features();
    check(f.nx, "EFER.NXE is off")?;
    check(f.wp, "CR0.WP is off")
}

/// A 16 KiB stack with an unmapped guard page below it, for the overflow
/// test. In the kernel image's `.bss`, which the loader maps with 4 KiB
/// pages.
#[repr(C, align(4096))]
struct GuardedStack {
    guard: [core::sync::atomic::AtomicU64; 512],
    stack: [core::sync::atomic::AtomicU64; 2048],
}

static OVERFLOW_STACK: GuardedStack = GuardedStack {
    guard: [const { core::sync::atomic::AtomicU64::new(0) }; 512],
    stack: [const { core::sync::atomic::AtomicU64::new(0) }; 2048],
};

/// Unbounded recursion on [`OVERFLOW_STACK`]: the push that reaches the
/// guard page faults, the page-fault frame cannot be pushed either, and
/// the CPU raises a double fault, which runs on IST1.
#[allow(unsafe_code)]
fn stack_overflow_double_fault(info: &BootInfo<'_>) -> Result<(), &'static str> {
    let guard = &raw const OVERFLOW_STACK.guard as u64;
    let top = &raw const OVERFLOW_STACK.stack as u64 + 2048 * 8;
    check(
        crate::paging::unmap_4k(info, guard),
        "guard page is not mapped by a 4 KiB page",
    )?;
    // SAFETY: switches to the test stack, whose guard page is now
    // unmapped, and recurses until it overflows. Nothing returns: the
    // double-fault handler ends the run.
    unsafe {
        core::arch::asm!(
            "mov rsp, {top}",
            "call {f}",
            "ud2",
            top = in(reg) top,
            f = sym overflow,
            options(noreturn),
        )
    }
}

extern "sysv64" fn overflow() -> ! {
    let n = recurse(0);
    panic!("recursion returned {n}");
}

#[allow(unconditional_recursion)]
#[inline(never)]
fn recurse(depth: u64) -> u64 {
    let pad = [depth; 16];
    core::hint::black_box(&pad);
    recurse(depth + 1).wrapping_add(pad[1])
}

/// Read-only data in the kernel image (`.rodata`, mapped without
/// WRITABLE).
static READ_ONLY: u64 = 0x5A5A;

/// A write to a read-only page faults with CR0.WP set.
#[allow(unsafe_code)]
fn write_read_only_faults(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let p = (&raw const READ_ONLY).cast_mut();
    // SAFETY: the write is meant to fault: `READ_ONLY` is in a read-only
    // page and CR0.WP is set, so it never completes, and the page-fault
    // handler ends the run. If it did complete, the test reports failure.
    unsafe { p.write_volatile(1) };
    Err("the write to a read-only page did not fault")
}

/// A page fault three calls deep, for the backtrace (KOS-210): the
/// exception path prints `fzkml-backtrace:` lines, and os-kernel.sh checks
/// that `tools/symbolize` names `diag_inner`, `diag_middle` and
/// `diag_outer` in that order.
fn nested_fault_backtrace(_: &BootInfo<'_>) -> Result<(), &'static str> {
    diag_outer(1)?;
    Err("the nested write to a read-only page did not fault")
}

#[inline(never)]
fn diag_outer(x: u64) -> Result<(), &'static str> {
    diag_middle(core::hint::black_box(x + 1))?;
    core::hint::black_box(());
    Ok(())
}

#[inline(never)]
fn diag_middle(x: u64) -> Result<(), &'static str> {
    diag_inner(core::hint::black_box(x + 1))?;
    core::hint::black_box(());
    Ok(())
}

#[inline(never)]
#[allow(unsafe_code)]
fn diag_inner(x: u64) -> Result<(), &'static str> {
    let p = (&raw const READ_ONLY).cast_mut();
    // SAFETY: as in `write_read_only_faults`: the write faults and the
    // page-fault handler ends the run.
    unsafe { p.write_volatile(x) };
    Ok(())
}

// --- KOS-206: interrupts, timer and clock -------------------------------------

/// The timer test's rate and interval, and the tolerance it allows on the
/// measured rate (documented in tests/README.md). Under QEMU without KVM
/// the emulated timer drops a periodic tick whenever the host runs its
/// callback a whole period late; at 100 Hz that takes a 10 ms stall, which
/// keeps the loss well inside the tolerance on a loaded CI runner.
const TICK_HZ: u64 = 100;
const TICK_WINDOW_NS: u64 = 1_000_000_000;
const TICK_TOLERANCE_PERCENT: u64 = 10;

/// Mapping a page the device window already maps, even after the CPU has
/// used it (setting its accessed bit), returns the same address and takes
/// no new page.
fn devmap_reuses_pages(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let before = devmap::pages_used();
    check(before > 0, "nothing mapped in the device window")?;
    // The local APIC page, mapped and read at boot.
    let a = devmap::map(0xFEE0_0000, 4)?;
    let b = devmap::map(0xFEE0_0010, 4)?;
    check(b == a + 0x10, "same page mapped at two addresses")?;
    check(
        devmap::pages_used() == before,
        "a mapped page was mapped again",
    )
}

/// COM1's IRQ reaches the CPU through the I/O APIC: route ISA IRQ 4, ask
/// the UART for a transmitter-empty interrupt, and wait up to 100 ms.
fn serial_irq(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let vector = apic::ISA_BASE + irq::COM1_IRQ;
    let before = irq::count(vector);
    let gsi = apic::route_isa(irq::COM1_IRQ)?;
    serial::request_tx_interrupt();
    let start = clock::now_ns();
    irq::enable();
    while irq::count(vector) == before && clock::now_ns() - start < 100_000_000 {
        core::hint::spin_loop();
    }
    irq::disable();
    apic::mask_isa(irq::COM1_IRQ);
    let taken = irq::count(vector) - before;
    kprintln!("ktest: com1 irq 4 -> gsi {gsi} -> vector {vector:#x}: {taken} interrupt(s)");
    check(taken > 0, "no COM1 interrupt within 100 ms")
}

/// The clock agrees with PIT channel 2, which it is not driven by when the
/// source is the HPET or the TSC, within 10 %.
fn clock_calibrated(_: &BootInfo<'_>) -> Result<(), &'static str> {
    check(
        clock::lapic_timer_hz() != 0,
        "local APIC timer not calibrated",
    )?;
    let t0 = clock::now_ns();
    let want = clock::pit_wait_ms(50);
    let got = clock::now_ns() - t0;
    kprintln!("ktest: pit says {want} ns, clock says {got} ns");
    check(
        got.abs_diff(want) * 100 <= want * TICK_TOLERANCE_PERCENT,
        "clock and PIT disagree by more than 10 %",
    )
}

/// HPET tick differences across a counter wrap: a 32-bit counter keeps
/// only the low 32 bits (whatever the upper half of the read holds), a
/// 64-bit one wraps at 2^64. QEMU's HPET is 64 bits wide, so the boot never
/// takes the 32-bit path; this checks the arithmetic the calibration uses.
fn clock_hpet_wrap(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let cases: [(u64, u64, bool, u64); 6] = [
        // 32-bit: no wrap, a wrap, a wrap with garbage in the upper half,
        // and the same reading twice.
        (0x1000, 0x1100, false, 0x100),
        (0xFFFF_FF00, 0x100, false, 0x200),
        (0xABCD_0000_FFFF_FFF0, 0x10, false, 0x20),
        (0x1234, 0x1234, false, 0),
        // 64-bit: no wrap and a wrap at 2^64.
        (0xFFFF_FF00, 0x1_0000_0100, true, 0x200),
        (u64::MAX - 0xF, 0x10, true, 0x20),
    ];
    for (start, now, wide, want) in cases {
        let got = clock::hpet_ticks_between(start, now, wide);
        if got != want {
            kprintln!("ktest: hpet {start:#x} -> {now:#x} wide {wide}: {got:#x}, want {want:#x}");
            return Err("HPET tick difference wrong across a wrap");
        }
    }
    Ok(())
}

/// 10^6 reads of the clock never go backwards, nor does the source under
/// it (so the never-decreases guard in `now_ns` hides nothing).
fn clock_monotonic(_: &BootInfo<'_>) -> Result<(), &'static str> {
    const READS: u32 = 1_000_000;
    let (mut last, mut last_source) = (clock::now_ns(), clock::source_ns());
    let (mut back, mut source_back) = (0u32, 0u32);
    let first = last;
    for _ in 0..READS {
        let now = clock::now_ns();
        let source = clock::source_ns();
        back += u32::from(now < last);
        source_back += u32::from(source < last_source);
        last = now;
        last_source = source;
    }
    kprintln!(
        "ktest: {READS} reads over {} ns; {back} backwards, source {source_back} backwards",
        last - first
    );
    check(back == 0, "clock went backwards")?;
    check(source_back == 0, "clock source went backwards")?;
    check(last > first, "clock did not advance")
}

/// The local APIC timer, programmed at 100 Hz from its calibration, fires
/// 100 times a second within the tolerance, measured on the clock over
/// one second.
fn timer_tick_rate(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let hz = clock::lapic_timer_hz();
    check(hz >= TICK_HZ, "local APIC timer not calibrated")?;
    let count = u32::try_from(hz / TICK_HZ).map_err(|_| "timer period does not fit")?;
    let before = irq::count(apic::TIMER_VECTOR);
    apic::timer_periodic(count);
    let start = clock::now_ns();
    let mut elapsed = 0;
    while elapsed < TICK_WINDOW_NS {
        irq::wait();
        elapsed = clock::now_ns() - start;
    }
    irq::disable();
    apic::timer_stop();
    let ticks = irq::count(apic::TIMER_VECTOR) - before;
    let measured = ticks * 1_000_000_000 / elapsed;
    // The same rate in hundredths of a hertz, for the log.
    let centi = ticks * 100_000_000_000 / elapsed;
    kprintln!(
        "fzkml-timer: requested {TICK_HZ} Hz (initial count {count} at {hz} Hz), {ticks} ticks in {elapsed} ns, measured {}.{:02} Hz, tolerance {TICK_TOLERANCE_PERCENT} %",
        centi / 100,
        centi % 100
    );
    check(
        measured.abs_diff(TICK_HZ) * 100 <= TICK_HZ * TICK_TOLERANCE_PERCENT,
        "timer rate outside the tolerance",
    )
}
