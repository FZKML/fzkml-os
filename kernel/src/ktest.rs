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

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

use fzkml_boot_info::{BootInfo, MemoryKind, PAGE_SIZE};
use fzkml_sync::{IrqSpinLock, LocksHeld, SpinLock, assert_no_locks_held, check_no_locks_held};

use crate::{
    EXIT_FAIL, EXIT_PASS, apic, arch, clock, devmap, frames, heap, irq, kprintln, serial, stack, vm,
};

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
        name: "boot-info.dump",
        expect: Expect::Pass,
        suite: true,
        run: boot_info_dump,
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
        name: "vm.map-unmap-round-trip",
        expect: Expect::Pass,
        suite: true,
        run: vm_map_unmap_round_trip,
    },
    Test {
        name: "vm.wx-walk",
        expect: Expect::Pass,
        suite: true,
        run: vm_wx_walk,
    },
    Test {
        name: "vm.guard-page-faults",
        expect: Expect::Fault(14),
        suite: false,
        run: vm_guard_page_faults,
    },
    Test {
        name: "vm.write-text-faults",
        expect: Expect::Fault(14),
        suite: false,
        run: vm_write_text_faults,
    },
    Test {
        name: "vm.exec-data-faults",
        expect: Expect::Fault(14),
        suite: false,
        run: vm_exec_data_faults,
    },
    Test {
        name: "heap.stress",
        expect: Expect::Pass,
        suite: true,
        run: heap_stress,
    },
    Test {
        name: "heap.cap-and-recovery",
        expect: Expect::Pass,
        suite: true,
        run: heap_cap_and_recovery,
    },
    Test {
        name: "heap.alloc-types",
        expect: Expect::Pass,
        suite: true,
        run: heap_alloc_types,
    },
    Test {
        name: "heap.overrun-faults",
        expect: Expect::Fault(14),
        suite: false,
        run: heap_overrun_faults,
    },
    Test {
        name: "heap.box-out-of-memory-panics",
        expect: Expect::Panic,
        suite: false,
        run: heap_box_out_of_memory,
    },
    Test {
        name: "heap.alloc-in-handler-panics",
        expect: Expect::Panic,
        suite: false,
        run: heap_alloc_in_handler,
    },
    Test {
        name: "devmap.reuses-pages",
        expect: Expect::Pass,
        suite: true,
        run: devmap_reuses_pages,
    },
    Test {
        name: "platform.registers-are-not-in-ram",
        expect: Expect::Pass,
        suite: true,
        run: registers_not_in_ram,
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
        name: "sync.held-locks-counted",
        expect: Expect::Pass,
        suite: true,
        run: held_locks_counted,
    },
    Test {
        name: "sync.lock-held-across-switch",
        expect: Expect::Panic,
        suite: false,
        run: lock_held_across_switch,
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

/// Print BootInfo in the canonical text form (KOS-110). `os-kernel` compares
/// the dumps of the two boot paths with `tools/ci/bootinfo_diff.py`. Serial
/// only: the dump is for that tool, not for the screen.
fn boot_info_dump(info: &BootInfo<'_>) -> Result<(), &'static str> {
    fzkml_boot_info::dump(info, &mut serial::Serial).map_err(|_| "writing the dump failed")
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
fn frames_exhaustion(info: &BootInfo<'_>) -> Result<(), &'static str> {
    let physmap = info.header().physmap_virt_base.get();
    crate::frames::with(|f| {
        let start = f.alloc.stats();
        let blocks_before = f.alloc.free_block_counts();
        kprintln!("ktest: frames before: {start}");
        check(start.free_frames > 0, "no free frames at start")?;
        // The kernel's own tables and stacks (KOS-205) hold frames by now,
        // so freeing every frame of every region is no longer right. The
        // test records what it allocates in a shadow bitmap, one bit per
        // frame of the span, taken from the allocator itself; that also
        // catches a frame handed out twice.
        let span = f.alloc.span();
        let bytes = span.frames().div_ceil(8).next_multiple_of(PAGE_SIZE);
        let order = (0..=fzkml_memory::MAX_ORDER)
            .find(|&o| fzkml_memory::block_bytes(o) >= bytes)
            .ok_or("span too large for the test's shadow bitmap")?;
        let shadow_phys = f.alloc.allocate(order).map_err(|_| "no shadow bitmap")?;
        let shadow = shadow_bitmap(physmap + shadow_phys, bytes);
        shadow.fill(0);
        let shadow_frames = fzkml_memory::block_bytes(order) / PAGE_SIZE;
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
            let i = ((p - span.start()) / PAGE_SIZE) as usize;
            check(
                shadow[i / 8] & (1 << (i % 8)) == 0,
                "frame handed out twice",
            )?;
            shadow[i / 8] |= 1 << (i % 8);
            count += 1;
        }
        let empty = f.alloc.stats();
        kprintln!("ktest: frames exhausted after {count}: {empty}");
        check(
            count + shadow_frames == start.free_frames,
            "allocated count differs from free count",
        )?;
        check(
            empty.free_frames == 0 && empty.largest_free_order.is_none(),
            "allocator not empty at exhaustion",
        )?;
        for (byte, &bits) in shadow.iter().enumerate() {
            for bit in (0..8).filter(|b| bits & (1 << b) != 0) {
                let p = span.start() + (byte * 8 + bit) as u64 * PAGE_SIZE;
                f.alloc
                    .free(p, 0)
                    .map_err(|_| "freeing an allocated frame failed")?;
            }
        }
        f.alloc
            .free(shadow_phys, order)
            .map_err(|_| "freeing the shadow bitmap failed")?;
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

/// The exhaustion test's shadow bitmap: `bytes` bytes at `virt`.
#[allow(unsafe_code)]
fn shadow_bitmap<'a>(virt: u64, bytes: u64) -> &'a mut [u8] {
    // SAFETY: `virt` is the physmap address of a block the test just took
    // from the frame allocator, at least `bytes` long, so it is `Usable`
    // RAM mapped read/write that nothing else references; the test frees
    // the block only after its last use of the slice, and every bit
    // pattern is a valid `u8`.
    unsafe { core::slice::from_raw_parts_mut(virt as *mut u8, bytes as usize) }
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

/// The held-lock counter in the kernel (KOS-208): zero with no lock held,
/// one per live guard of either lock type, and back to zero, so the check
/// before a context switch passes once every guard is gone.
fn held_locks_counted(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let irq_lock = IrqSpinLock::new(());
    let lock = SpinLock::new(());
    check(check_no_locks_held().is_ok(), "a lock is held already")?;
    let outer = irq_lock.lock();
    let inner = lock.lock();
    let both = check_no_locks_held();
    drop(inner);
    let one = check_no_locks_held();
    drop(outer);
    check(
        both == Err(LocksHeld { count: 2 }),
        "two held locks not counted",
    )?;
    check(
        one == Err(LocksHeld { count: 1 }),
        "one held lock not counted",
    )?;
    assert_no_locks_held();
    Ok(())
}

/// Holding a spinlock where the scheduler would switch context panics. There
/// is no scheduler yet, so this calls the check it will make immediately
/// before each switch (KOS-209).
fn lock_held_across_switch(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let lock = SpinLock::new(());
    let _guard = lock.lock();
    assert_no_locks_held();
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

/// NX and write-protect are on, as ADR 0003 requires of the loader, and
/// each of SMEP, SMAP and UMIP is on exactly when CPUID reports it (ADR
/// 0006). QEMU's default CPU reports none of them, so os-kernel.sh boots the
/// suite again on a CPU model that has all three.
fn protection_features(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let f = crate::cpu::features();
    check(f.nx, "EFER.NXE is off")?;
    check(f.wp, "CR0.WP is off")?;
    let (supported, enabled) = (crate::cpu::supported_cr4(), crate::cpu::enabled_cr4());
    kprintln!("ktest: cr4 protection bits: cpuid {supported:#x}, enabled {enabled:#x}");
    check(
        enabled == supported,
        "CR4 does not match the features CPUID reports",
    )
}

/// Unbounded recursion on a guarded kernel stack (KOS-205): the push that
/// reaches the guard page faults, the page-fault frame cannot be pushed
/// either, and the CPU raises a double fault, which runs on IST1, itself a
/// guarded stack.
fn stack_overflow_double_fault(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let st = stack::alloc(4)?;
    check(
        vm::translate(st.guard()).is_none(),
        "the guard page is mapped",
    )?;
    stack::run_on(st, overflow, 0)
}

extern "sysv64" fn overflow(_: u64) -> ! {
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

/// What the check on register addresses from ACPI calls RAM: every byte of
/// each RAM range of the memory map, and not the I/O APIC's usual page.
fn registers_not_in_ram(info: &BootInfo<'_>) -> Result<(), &'static str> {
    let ram = |phys, len| crate::platform::overlaps_ram(info, phys, len);
    for e in info.memory_map() {
        if e.memory_kind().is_some_and(|k| k.is_ram()) {
            let start = e.phys_start.get();
            check(ram(start, 1), "the first byte is not RAM")?;
            check(ram(e.end() as u64 - 1, 4096), "the last byte is not RAM")?;
        }
    }
    check(!ram(0xFEC0_0000, 4096), "the I/O APIC is RAM")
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

// --- KOS-205: kernel page tables -------------------------------------------

/// A free page of the heap slot, for the round trip (nothing else maps the
/// heap until KOS-207).
const TEST_VIRT: u64 = 0xFFFF_E000_0000_0000 + 0x7_0000;

/// Map a fresh frame, write through the mapping, read it back through the
/// physmap, unmap it, and leave the frame counters as they were.
#[allow(unsafe_code)]
fn vm_map_unmap_round_trip(info: &BootInfo<'_>) -> Result<(), &'static str> {
    // Nothing else is mapped near TEST_VIRT, so this also makes and frees
    // page tables.
    let (before, tables) = (frames::stats(), vm::tables_in_use());

    let phys = frames::alloc_zeroed().ok_or("no frame")?;
    vm::map_4k(TEST_VIRT, phys, fzkml_paging::Flags::READ_WRITE).map_err(|_| "map failed")?;
    check(vm::tables_in_use() > tables, "no page table was needed")?;
    let m = vm::translate(TEST_VIRT).ok_or("mapping not visible")?;
    check(
        m.phys == phys && m.flags.writable && !m.flags.executable,
        "wrong mapping",
    )?;
    let p = (TEST_VIRT + 56) as *mut u64;
    // SAFETY: TEST_VIRT was just mapped read/write to a frame only this
    // test uses; the word is inside that page and aligned.
    unsafe { p.write_volatile(0xF2C3_205A) };
    let alias = (info.header().physmap_virt_base.get() + phys + 56) as *const u64;
    // SAFETY: the frame is usable RAM, mapped in the physmap; the same word.
    let seen = unsafe { alias.read_volatile() };
    check(seen == 0xF2C3_205A, "physmap alias does not see the write")?;
    check(
        vm::unmap_4k(TEST_VIRT) == Ok(phys),
        "unmap returned another frame",
    )?;
    check(
        vm::translate(TEST_VIRT).is_none(),
        "still mapped after unmap",
    )?;
    frames::free(phys, 0);
    let after = frames::stats();
    kprintln!(
        "ktest: round trip at {TEST_VIRT:#x} via frame {phys:#x}; free frames {} -> {}",
        before.free_frames,
        after.free_frames
    );
    check(vm::tables_in_use() == tables, "empty page tables kept")?;
    check(after == before, "frame counters changed")
}

/// ADR 0006 W^X walk: no leaf of the kernel's tables is writable and
/// executable, and only the image's text is executable.
fn vm_wx_walk(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let (text_start, text_end) = vm::text();
    let (mut leaves, mut wx, mut exec_outside) = (0u64, 0u64, 0u64);
    vm::for_each_leaf(&mut |m| {
        leaves += 1;
        if m.flags.writable && m.flags.executable {
            wx += 1;
        }
        if m.flags.executable && !(m.virt >= text_start && m.virt + m.size.bytes() <= text_end) {
            exec_outside += 1;
        }
    });
    kprintln!(
        "ktest: {leaves} leaves; {wx} writable+executable; {exec_outside} executable outside text"
    );
    check(wx == 0, "a leaf is writable and executable")?;
    check(
        exec_outside == 0,
        "a leaf outside kernel text is executable",
    )
}

/// A write just below a guarded kernel stack hits the guard page.
#[allow(unsafe_code)]
fn vm_guard_page_faults(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let st = stack::alloc(4)?;
    let p = (st.bottom - 8) as *mut u64;
    // SAFETY: meant to fault: the page below the stack is unmapped, so the
    // write never completes and the page-fault handler ends the run.
    unsafe { p.write_volatile(1) };
    Err("the write to the guard page did not fault")
}

/// Kernel text is read-only: writing to a function faults.
#[allow(unsafe_code)]
fn vm_write_text_faults(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let p = vm_write_text_faults as *const () as *mut u8;
    // SAFETY: meant to fault: kernel text is mapped read-execute and
    // CR0.WP is set, so the write never completes.
    unsafe { p.write_volatile(0xCC) };
    Err("the write to kernel text did not fault")
}

/// A `ret` instruction in writable data, which is mapped NX.
static DATA_RET: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0xC3);

/// Executing data faults: call into `.data`.
#[allow(unsafe_code)]
fn vm_exec_data_faults(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let target = &raw const DATA_RET as *const ();
    // SAFETY: meant to fault: the byte is a `ret`, but its page is mapped
    // NX, so the instruction fetch faults before it runs. Were it to run,
    // `ret` would return here and the test would report failure.
    let f: extern "sysv64" fn() = unsafe { core::mem::transmute(target) };
    f();
    Err("executing data did not fault")
}

/// A live block of the stress test: where it is, its layout, its stamp.
type Block = (NonNull<u8>, Layout, u8);

/// Fill the block with its stamp.
#[allow(unsafe_code)]
fn stamp_block(&(ptr, layout, stamp): &Block) {
    // SAFETY: the block is a live allocation of `layout.size()` bytes that
    // only this test uses.
    unsafe { ptr.as_ptr().write_bytes(stamp, layout.size()) };
}

/// Check the block's stamp, then free it.
#[allow(unsafe_code)]
fn free_block((ptr, layout, stamp): Block) -> Result<(), &'static str> {
    // SAFETY: as in `stamp_block`, which initialised every byte.
    let bytes = unsafe { core::slice::from_raw_parts(ptr.as_ptr(), layout.size()) };
    let intact = bytes.iter().all(|&b| b == stamp);
    // SAFETY: the block came from `heap::alloc` with this layout, and
    // neither `bytes` nor `ptr` is used again.
    unsafe { heap::free(ptr, layout) };
    check(intact, "an allocation was overwritten by another")
}

/// One round of the stress test: `STRESS_OPS` random allocations and frees
/// of 1 byte to 5 pages over up to 128 live blocks, then free the rest.
/// The same seed gives the same round. Returns the most blocks live.
fn stress_round() -> Result<usize, &'static str> {
    const STRESS_OPS: u32 = 4000;
    let mut blocks: [Option<Block>; 128] = [None; 128];
    let (mut live, mut peak) = (0, 0);
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut random = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..STRESS_OPS {
        let r = random();
        let slot = &mut blocks[(r % 128) as usize];
        if let Some(b) = slot.take() {
            free_block(b)?;
            live -= 1;
            continue;
        }
        // Mostly small, as kernel objects are; one in eight is large.
        let limit = if r >> 8 & 7 == 0 { 5 * PAGE_SIZE } else { 2048 };
        let size = (r >> 16) % limit + 1;
        let align = 1 << (r >> 40 & 7);
        let layout =
            Layout::from_size_align(size as usize, align).map_err(|_| "bad test layout")?;
        let ptr = heap::alloc(layout).map_err(|_| "allocation failed")?;
        check(
            (ptr.as_ptr() as usize).is_multiple_of(align),
            "allocation not aligned",
        )?;
        let b = (ptr, layout, (r >> 48) as u8);
        stamp_block(&b);
        *slot = Some(b);
        live += 1;
        peak = peak.max(live);
    }
    for b in blocks.into_iter().flatten() {
        free_block(b)?;
    }
    Ok(peak)
}

/// KOS-207's acceptance test: mixed sizes, ending with nothing live and
/// the starting frame count.
/// The first round starts with no page tables for the heap's areas and must
/// give back every one it needs; the second shows nothing depends on what
/// the first left behind.
fn heap_stress(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let heap_before = heap::stats();
    for round in 1..=2 {
        let (free, tables) = (frames::stats(), vm::tables_in_use());
        let peak = stress_round()?;
        let s = heap::stats();
        let (free_after, tables_after) = (frames::stats(), vm::tables_in_use());
        kprintln!(
            "ktest: heap stress round {round}: peak {peak} live; free frames {} -> {}, page tables {tables} -> {tables_after}; {s}",
            free.free_frames,
            free_after.free_frames
        );
        check(
            s.live == 0 && s.live_bytes == 0 && s.mapped == 0,
            "allocations left at the end",
        )?;
        check(s == heap_before, "heap counters changed")?;
        check(tables_after == tables, "empty page tables kept")?;
        check(free_after == free, "not the starting frame counters")?;
    }
    Ok(())
}

/// Fill the heap to its cap: the next request fails, without a panic, and
/// after everything is freed the heap works and the frames are back.
fn heap_cap_and_recovery(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let free = frames::stats();
    let before = heap::stats();
    check(before.cap >= 16 << 20, "cap below 16 MiB")?;
    let mut blocks: Vec<Vec<u8>> = Vec::new();
    let full = loop {
        let mut one: Vec<u8> = Vec::new();
        if blocks.try_reserve(1).is_err() || one.try_reserve_exact(65536).is_err() {
            break heap::stats();
        }
        blocks.push(one);
    };
    kprintln!("ktest: heap full after {} blocks: {full}", blocks.len());
    check(
        full.mapped <= full.cap && full.mapped + 65536 > full.cap,
        "did not stop at the cap",
    )?;
    check(
        full.failures == before.failures + 1,
        "the failure was not counted once",
    )?;
    drop(blocks);
    drop(Box::new(1u64));
    let after = heap::stats();
    check(after.live == 0 && after.mapped == 0, "blocks left mapped")?;
    check(frames::stats() == free, "not the starting frame counters")
}

/// The standard collections work on the kernel heap, growing included.
fn heap_alloc_types(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let live = heap::stats().live;
    let mut v = Vec::new();
    let mut m = BTreeMap::new();
    for i in 0..3000u64 {
        v.push(i * i);
        m.insert(i ^ 0x2AA, i);
    }
    check(
        v.iter().enumerate().all(|(i, &x)| x == (i * i) as u64),
        "vector contents wrong",
    )?;
    check(
        m.len() == 3000 && m.iter().all(|(k, v)| k ^ 0x2AA == *v),
        "map contents wrong",
    )?;
    check(heap::stats().live > live, "the collections used no heap")?;
    drop((v, m));
    check(heap::stats().live == live, "the collections leaked")
}

/// Writing past a large allocation hits the unmapped page after it.
#[allow(unsafe_code)]
fn heap_overrun_faults(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let layout = Layout::from_size_align(2 * PAGE_SIZE as usize, 16).map_err(|_| "bad layout")?;
    let ptr = heap::alloc(layout).map_err(|_| "allocation failed")?;
    stamp_block(&(ptr, layout, 0x5A));
    let past = ptr.as_ptr().wrapping_add(layout.size());
    kprintln!("ktest: writing past a large allocation at {past:p}");
    // SAFETY: deliberately not: the byte is outside the allocation. The
    // page is unmapped, so this raises a page fault, which ends the test.
    unsafe { past.write_volatile(1) };
    Err("the write past the allocation did not fault")
}

/// An infallible allocation above the cap panics.
fn heap_box_out_of_memory(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let v: Vec<u8> = Vec::with_capacity(heap::stats().cap as usize + 1);
    core::hint::black_box(&v);
    Err("an allocation above the cap succeeded")
}

/// The vector [`heap_alloc_in_handler`] raises; no device uses it.
pub(crate) const HANDLER_VECTOR: u8 = 0xE0;

/// Called by the interrupt dispatcher for [`HANDLER_VECTOR`].
pub(crate) fn in_handler() {
    kprintln!("ktest: allocating in an interrupt handler");
    drop(Box::new(1u64));
}

/// Allocating in an interrupt handler panics in debug builds (ADR 0006),
/// although the same allocation is fine outside it.
#[allow(unsafe_code)]
fn heap_alloc_in_handler(_: &BootInfo<'_>) -> Result<(), &'static str> {
    drop(Box::new(1u64));
    // SAFETY: the IDT has a gate for every vector; this one runs
    // `in_handler` and returns with all registers restored.
    unsafe { core::arch::asm!("int {v}", v = const HANDLER_VECTOR) };
    Err("the allocation in the handler did not panic")
}
