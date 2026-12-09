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
        name: "frames.exhaustion",
        expect: Expect::Pass,
        suite: true,
        run: frames_exhaustion,
    },
    Test {
        name: "frames.below-4g",
        expect: Expect::Pass,
        suite: true,
        run: frames_below_4g,
    },
    Test {
        name: "frames.bad-free-refused",
        expect: Expect::Pass,
        suite: true,
        run: frames_bad_free_refused,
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

/// KOS-203's acceptance test: allocate single frames until the allocator
/// is empty, then free every frame of every region, and end with the
/// starting statistics and free blocks.
///
/// Holding the allocated addresses would need memory. Instead: the number
/// allocated must equal the starting free count, and then each frame of the
/// boot regions must free successfully exactly once. Together these show
/// that every frame was handed out exactly once.
fn frames_exhaustion(_: &BootInfo<'_>) -> Result<(), &'static str> {
    crate::frames::with(|f| {
        let start = f.alloc.stats();
        let blocks_before = f.alloc.free_block_counts();
        kprintln!("ktest: frames before: {start}");
        check(start.free_frames > 0, "no free frames at start")?;
        check(
            start.free_frames == start.total_frames,
            "frames allocated before the test",
        )?;
        let mut count = 0u64;
        while let Ok(p) = f.alloc.allocate(0) {
            check(
                f.regions
                    .as_slice()
                    .iter()
                    .any(|r| r.start() <= p && p + PAGE_SIZE <= r.end()),
                "frame outside the boot regions",
            )?;
            check(
                !(f.storage.start() <= p && p < f.storage.end()),
                "frame inside the allocator's own bitmap",
            )?;
            count += 1;
        }
        let empty = f.alloc.stats();
        kprintln!("ktest: frames exhausted after {count}: {empty}");
        check(
            count == start.free_frames,
            "allocated count differs from free count",
        )?;
        check(
            empty.free_frames == 0 && empty.largest_free_order.is_none(),
            "allocator not empty at exhaustion",
        )?;
        for r in f.regions.as_slice() {
            for p in (r.start()..r.end()).step_by(PAGE_SIZE as usize) {
                f.alloc
                    .free(p, 0)
                    .map_err(|_| "freeing an allocated frame failed")?;
            }
        }
        let end = f.alloc.stats();
        kprintln!("ktest: frames after: {end}");
        check(end == start, "statistics differ from the start")?;
        check(
            f.alloc.free_block_counts() == blocks_before,
            "free blocks differ from the start",
        )
    })
    .unwrap_or(Err("frame allocator not initialised"))
}

/// An address-limited allocation (ADR 0006, DMA region policy) ends below
/// the limit, is aligned, and frees back to the start.
fn frames_below_4g(_: &BootInfo<'_>) -> Result<(), &'static str> {
    const LIMIT: u64 = 1 << 32;
    const ORDER: u8 = 4;
    crate::frames::with(|f| {
        let start = f.alloc.stats();
        let p = f
            .alloc
            .allocate_below(ORDER, LIMIT)
            .map_err(|_| "no 64 KiB block below 4 GiB")?;
        let size = fzkml_memory::block_bytes(ORDER);
        check(p.is_multiple_of(size), "block not aligned to its size")?;
        check(p + size <= LIMIT, "block ends above the limit")?;
        check(
            p >= fzkml_memory::LOW_MEMORY_END,
            "block below 1 MiB handed out",
        )?;
        f.alloc.free(p, ORDER).map_err(|_| "free failed")?;
        check(f.alloc.stats() == start, "statistics differ after free")
    })
    .unwrap_or(Err("frame allocator not initialised"))
}

/// Frees the allocator must refuse, in the kernel build: a double free,
/// memory below 1 MiB, and the allocator's own bitmap. None changes the
/// statistics.
fn frames_bad_free_refused(_: &BootInfo<'_>) -> Result<(), &'static str> {
    crate::frames::with(|f| {
        let start = f.alloc.stats();
        let p = f.alloc.allocate(0).map_err(|_| "no free frame")?;
        f.alloc.free(p, 0).map_err(|_| "free failed")?;
        check(f.alloc.free(p, 0).is_err(), "double free accepted")?;
        check(f.alloc.free(0, 0).is_err(), "free of physical 0 accepted")?;
        check(
            f.alloc.free(f.storage.start(), 0).is_err(),
            "free of the bitmap storage accepted",
        )?;
        check(f.alloc.stats() == start, "statistics changed")
    })
    .unwrap_or(Err("frame allocator not initialised"))
}

fn selftest_should_panic(_: &BootInfo<'_>) -> Result<(), &'static str> {
    panic!("selftest.should-panic panics on purpose");
}

fn selftest_fail(_: &BootInfo<'_>) -> Result<(), &'static str> {
    Err("fails on purpose, to show a failing test turns the run red")
}
