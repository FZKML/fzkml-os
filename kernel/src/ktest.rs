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

use crate::{EXIT_FAIL, EXIT_PASS, arch, kprintln};

/// What a test must do to pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Expect {
    /// Return `Ok(())`.
    Pass,
    /// Panic.
    Panic,
    /// Raise this CPU exception (KOS-204 reports it through [`on_fault`]).
    #[allow(dead_code)] // the first such tests come with KOS-204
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

/// For the exception handlers (KOS-204): if a test is running, report
/// exception `vector` and end the run. Returns if no test is running.
#[allow(dead_code)] // called by the KOS-204 exception handlers
pub(crate) fn on_fault(vector: u8) {
    let i = CURRENT.swap(NONE, Ordering::SeqCst);
    let Some(t) = TESTS.get(i) else {
        return;
    };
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
