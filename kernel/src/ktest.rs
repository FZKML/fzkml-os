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
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, Ordering::Relaxed};

use fzkml_boot_info::{BootInfo, MemoryKind, PAGE_SIZE};
use fzkml_sync::{IrqSpinLock, LocksHeld, SpinLock, assert_no_locks_held, check_no_locks_held};

use crate::{
    EXIT_FAIL, EXIT_PASS, apic, arch, caps, clock, devmap, frames, heap, irq, kprintln, process,
    sched, serial, stack, usercopy, vm,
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
        name: "entropy.firmware-seed-erased",
        expect: Expect::Pass,
        suite: true,
        run: entropy_seed_erased,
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
        name: "sched.equal-threads-progress",
        expect: Expect::Pass,
        suite: true,
        run: sched_equal_threads_progress,
    },
    Test {
        name: "sched.priority-preempts",
        expect: Expect::Pass,
        suite: true,
        run: sched_priority_preempts,
    },
    Test {
        name: "sched.set-priority",
        expect: Expect::Pass,
        suite: true,
        run: sched_set_priority,
    },
    Test {
        name: "sched.sleep-wakes-in-time",
        expect: Expect::Pass,
        suite: true,
        run: sched_sleep_wakes_in_time,
    },
    Test {
        name: "sched.park-and-wake",
        expect: Expect::Pass,
        suite: true,
        run: sched_park_and_wake,
    },
    Test {
        name: "sched.registers-survive-preemption",
        expect: Expect::Pass,
        suite: true,
        run: sched_registers_survive,
    },
    Test {
        name: "sched.switch-keeps-registers",
        expect: Expect::Pass,
        suite: true,
        run: sched_switch_keeps_registers,
    },
    Test {
        name: "sched.lock-defers-preemption",
        expect: Expect::Pass,
        suite: true,
        run: sched_lock_defers_preemption,
    },
    Test {
        name: "sched.irq-lock-release-switches",
        expect: Expect::Pass,
        suite: true,
        run: sched_irq_lock_release_switches,
    },
    Test {
        name: "sched.cleanup",
        expect: Expect::Pass,
        suite: true,
        run: sched_cleanup,
    },
    Test {
        name: "sched.spawn-in-handler-panics",
        expect: Expect::Panic,
        suite: false,
        run: sched_spawn_in_handler,
    },
    Test {
        name: "sched.block-in-handler-panics",
        expect: Expect::Panic,
        suite: false,
        run: sched_block_in_handler,
    },
    Test {
        name: "sched.thread-stack-overflow",
        expect: Expect::Fault(8),
        suite: false,
        run: sched_thread_stack_overflow,
    },
    Test {
        name: "user.faults-are-reported",
        expect: Expect::Pass,
        suite: true,
        run: user_faults_are_reported,
    },
    Test {
        name: "user.non-canonical-jump",
        expect: Expect::Pass,
        suite: true,
        run: user_non_canonical_jump,
    },
    Test {
        name: "user.entry-state",
        expect: Expect::Pass,
        suite: true,
        run: user_entry_state,
    },
    Test {
        name: "user.isolated-and-preempted",
        expect: Expect::Pass,
        suite: true,
        run: user_isolated_and_preempted,
    },
    Test {
        name: "user.copy",
        expect: Expect::Pass,
        suite: true,
        run: user_copy,
    },
    Test {
        name: "user.wx-walk",
        expect: Expect::Pass,
        suite: true,
        run: user_wx_walk,
    },
    Test {
        name: "user.teardown-erases",
        expect: Expect::Pass,
        suite: true,
        run: user_teardown_erases,
    },
    Test {
        name: "syscall.registers-and-errors",
        expect: Expect::Pass,
        suite: true,
        run: syscall_registers_and_errors,
    },
    Test {
        name: "syscall.bad-pointers",
        expect: Expect::Pass,
        suite: true,
        run: syscall_bad_pointers,
    },
    Test {
        name: "syscall.exit",
        expect: Expect::Pass,
        suite: true,
        run: syscall_exit,
    },
    Test {
        name: "syscall.preempted",
        expect: Expect::Pass,
        suite: true,
        run: syscall_preempted,
    },
    Test {
        name: "caps.calls-from-ring3",
        expect: Expect::Pass,
        suite: true,
        run: caps_calls_from_ring3,
    },
    Test {
        name: "caps.revoked-while-in-use",
        expect: Expect::Pass,
        suite: true,
        run: caps_revoked_while_in_use,
    },
    Test {
        name: "caps.threads-from-ring3",
        expect: Expect::Pass,
        suite: true,
        run: caps_threads_from_ring3,
    },
    Test {
        name: "caps.thread-control",
        expect: Expect::Pass,
        suite: true,
        run: caps_thread_control,
    },
    Test {
        name: "caps.kill-ends-threads",
        expect: Expect::Pass,
        suite: true,
        run: caps_kill_ends_threads,
    },
    Test {
        name: "caps.thread-table-full",
        expect: Expect::Pass,
        suite: true,
        run: caps_thread_table_full,
    },
    Test {
        name: "caps.teardown",
        expect: Expect::Pass,
        suite: true,
        run: caps_teardown,
    },
    Test {
        name: "ipc.calls-from-ring3",
        expect: Expect::Pass,
        suite: true,
        run: ipc_calls_from_ring3,
    },
    Test {
        name: "ipc.reports",
        expect: Expect::Pass,
        suite: true,
        run: ipc_reports,
    },
    Test {
        name: "ipc.wakeups",
        expect: Expect::Pass,
        suite: true,
        run: ipc_wakeups,
    },
    Test {
        name: "ipc.capability-transfer",
        expect: Expect::Pass,
        suite: true,
        run: ipc_capability_transfer,
    },
    Test {
        name: "ipc.message-is-read-at-the-call",
        expect: Expect::Pass,
        suite: true,
        run: ipc_message_is_read_at_the_call,
    },
    Test {
        name: "ipc.round-trips",
        expect: Expect::Pass,
        suite: true,
        run: ipc_round_trips,
    },
    Test {
        name: "ipc.million-messages",
        expect: Expect::Pass,
        suite: false,
        run: ipc_million_messages,
    },
    Test {
        name: "shm.shared-and-revoked",
        expect: Expect::Pass,
        suite: true,
        run: shm_shared_and_revoked,
    },
    Test {
        name: "shm.service-owns-the-buffer",
        expect: Expect::Pass,
        suite: true,
        run: shm_service_owns_the_buffer,
    },
    Test {
        name: "shm.unmap-without-quota",
        expect: Expect::Pass,
        suite: true,
        run: shm_unmap_without_quota,
    },
    Test {
        name: "shm.calls-from-ring3",
        expect: Expect::Pass,
        suite: true,
        run: shm_calls_from_ring3,
    },
    Test {
        name: "shm.partial-unmap",
        expect: Expect::Pass,
        suite: true,
        run: shm_partial_unmap,
    },
    Test {
        name: "shm.memory-comes-back",
        expect: Expect::Pass,
        suite: true,
        run: shm_memory_comes_back,
    },
    Test {
        name: "shm.ipc-buffer-revoked",
        expect: Expect::Pass,
        suite: true,
        run: shm_ipc_buffer_revoked,
    },
    Test {
        name: "log.record-latency",
        expect: Expect::Pass,
        suite: true,
        run: log_record_latency,
    },
    Test {
        name: "log.panic-in-a-record",
        expect: Expect::Panic,
        suite: false,
        run: log_panic_in_a_record,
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

/// A thread that gives up the CPU while it holds a spinlock panics at the
/// switch (KOS-209). There is a thread to switch to, so this is a real one.
fn lock_held_across_switch(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let lock = SpinLock::new(());
    spawn("peer", sched::BOOT_PRIORITY, |_| {}, 0)?;
    let _guard = lock.lock();
    sched::yield_now();
    Err("switched with a lock held")
}

/// How late a program that logs without a pause makes a thread of higher
/// priority. A record is printed under a spinlock, so without preemption, but
/// that thread must get its turn after the record it woke up in, not after
/// many. An emulated UART takes a byte at once; a real one needs 87 us for
/// each at 115200 baud, so this measures the kernel's part and says what the
/// wire would add.
fn log_record_latency(info: &BootInfo<'_>) -> Result<(), &'static str> {
    const ROUNDS: u64 = 100;
    let record = [0xFF; fzkml_abi::MAX_LOG_RECORD];
    // Alone, for comparison.
    let mut one = 0;
    for _ in 0..10 {
        let start = clock::now_ns();
        serial::log_write(&record);
        one = one.max(clock::now_ns() - start);
    }
    let result = scheduled(|| {
        // A record that made a switch wait must do it at its end. Here a
        // thread of higher priority wakes in the middle of most records.
        static STOP_URGENT: AtomicBool = AtomicBool::new(false);
        fn urgent(_: u64) {
            while !STOP_URGENT.load(Relaxed) {
                sched::sleep_ns(MS);
            }
        }
        STOP_URGENT.store(false, Relaxed);
        let own = sched::priority(sched::current()).map_err(|_| "no priority")?;
        let u = sched::spawn("urgent", own + 1, urgent, 0).map_err(|_| "no thread")?;
        let mut owed = 0;
        for _ in 0..ROUNDS {
            serial::log_write(&record);
            owed += u64::from(sched::owes_switch());
        }
        STOP_URGENT.store(true, Relaxed);
        sched::join(u).map_err(|_| "join refused")?;
        kprintln!("fzkml-log: {owed} of {ROUNDS} records ended with a switch still owed");
        check(owed == 0, "a record ended without the switch it held up")?;

        let (p, data) = user_process(&record)?;
        let id = caps::adopt(&p, TEST_SLOT, TEST_PROCESS).map_err(|_| "not adopted")?;
        caps::with(|c| {
            c.create_boot_object(ObjectType::KernelLog, TEST_SLOT + 2, 0, caps::Payload::None)?;
            c.grant(TEST_SLOT + 2, (id, 1), Right::Write.bit())
        })
        .map_err(|_| "no log capability")?;
        // This thread has a higher priority than the program's.
        let t = start_program(&p, 35)?;
        check(
            own > sched::priority(t).map_err(|_| "no priority")?,
            "not of higher priority",
        )?;
        let (mut total, mut worst, mut records) = (0, 0, 0);
        for _ in 0..ROUNDS {
            let (before, due) = (read_frame(info, data, 64), clock::now_ns() + MS);
            sched::sleep_ns(MS);
            let late = clock::now_ns().saturating_sub(due);
            total += late;
            worst = worst.max(late);
            records = records.max(read_frame(info, data, 64) - before);
        }
        p.kill();
        sched::join(t).map_err(|_| "join refused")?;
        // The prefix, four characters for each byte, and CR LF; ten bits each.
        let sent = fzkml_klog::USER_PREFIX.len() as u64 + 4 * record.len() as u64 + 2;
        kprintln!(
            "fzkml-log: a record of {sent} characters takes up to {} us; a thread of higher priority woke {} us late on average, {} us at worst, and {records} records at most were logged while it slept 1 ms; at 115200 baud a record takes {} us on the wire",
            one / 1000,
            total / ROUNDS / 1000,
            worst / 1000,
            sent * 10 * 1_000_000 / 115_200
        );
        check(records > 0, "the program did not log")
    });
    clear_test_slots();
    result
}

/// A panic while a program's record is being printed is the kernel's own line,
/// not the rest of that record, which the harness skips.
fn log_panic_in_a_record(_: &BootInfo<'_>) -> Result<(), &'static str> {
    use core::fmt::Write as _;
    let mut line = serial::line();
    let _ = write!(line, "{}half of a record", fzkml_klog::USER_PREFIX);
    panic!("in the middle of a record");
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
#[allow(unsafe_code)]
fn stack_overflow_double_fault(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let st = stack::alloc(4)?;
    check(
        vm::translate(st.guard()).is_none(),
        "the guard page is mapped",
    )?;
    // SAFETY: `st` was just allocated, is never freed, and nobody else has it.
    // No lock is held.
    unsafe { stack::run_on(st, overflow, 0) }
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

/// The firmware's seed is gone once the generator has it (ADR 0003).
fn entropy_seed_erased(info: &BootInfo<'_>) -> Result<(), &'static str> {
    let h = info.header();
    let given = h.entropy_flags.get() & fzkml_boot_info::ENTROPY_FIRMWARE_SEED != 0;
    kprintln!("ktest: firmware seed given: {given}");
    check(h.entropy_seed == [0; 32], "the seed is still there")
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
        // Every counter: live and mapped bytes among them.
        check(s == heap_before, "allocations left at the end")?;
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
    let left = |s: &fzkml_allocator::Stats| (s.live, s.live_bytes, s.mapped, s.slabs, s.large);
    check(left(&after) == left(&before), "blocks left mapped")?;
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

/// The vector [`raise_handler`] raises; no device uses it.
pub(crate) const HANDLER_VECTOR: u8 = 0xE0;

/// What [`in_handler`] does: 0 allocates, 1 creates a thread, 2 sleeps.
static IN_HANDLER: AtomicUsize = AtomicUsize::new(0);

/// Called by the interrupt dispatcher for [`HANDLER_VECTOR`].
pub(crate) fn in_handler() {
    match IN_HANDLER.load(Ordering::Relaxed) {
        0 => {
            kprintln!("ktest: allocating in an interrupt handler");
            drop(Box::new(1u64));
        }
        1 => {
            kprintln!("ktest: creating a thread in an interrupt handler");
            let _ = sched::spawn("handler", 1, |_| {}, 0);
        }
        _ => {
            kprintln!("ktest: sleeping in an interrupt handler");
            sched::sleep_ns(1);
        }
    }
}

/// Run [`in_handler`] in an interrupt handler.
#[allow(unsafe_code)]
fn raise_handler(what: usize) {
    IN_HANDLER.store(what, Ordering::Relaxed);
    // SAFETY: the IDT has a gate for every vector; this one runs
    // `in_handler` and returns with all registers restored.
    unsafe { core::arch::asm!("int {v}", v = const HANDLER_VECTOR) };
}

/// Allocating in an interrupt handler panics in debug builds (ADR 0006),
/// although the same allocation is fine outside it.
fn heap_alloc_in_handler(_: &BootInfo<'_>) -> Result<(), &'static str> {
    drop(Box::new(1u64));
    raise_handler(0);
    Err("the allocation in the handler did not panic")
}

// --- KOS-209: the scheduler ------------------------------------------------

const MS: u64 = 1_000_000;
const TICK_NS: u64 = 1_000_000_000 / sched::TICK_HZ;

fn spawn(
    name: &'static str,
    priority: u8,
    entry: fn(u64),
    arg: u64,
) -> Result<fzkml_sched::ThreadId, &'static str> {
    sched::spawn(name, priority, entry, arg).map_err(|_| "no thread")
}

/// Run `f` with the timer and preemption on. The other tests run with
/// interrupts masked, so they are again when this returns, and every thread
/// that ended is reclaimed.
fn scheduled(f: impl FnOnce() -> Result<(), &'static str>) -> Result<(), &'static str> {
    sched::start()?;
    let result = f();
    sched::stop();
    sched::reclaim();
    result
}

static STOP: AtomicBool = AtomicBool::new(false);
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Count until told to stop. Never yields, so others run only if this is
/// preempted.
fn count_until_stopped(i: u64) {
    while !STOP.load(Relaxed) {
        COUNTS[i as usize].fetch_add(1, Relaxed);
    }
}

fn counts() -> [u64; 4] {
    [0, 1, 2, 3].map(|i: usize| COUNTS[i].load(Relaxed))
}

fn reset_counts() {
    STOP.store(false, Relaxed);
    for c in &COUNTS {
        c.store(0, Relaxed);
    }
}

/// KOS-209's first acceptance case: threads that never give up the CPU all
/// make progress, and get equal shares of it.
fn sched_equal_threads_progress(_: &BootInfo<'_>) -> Result<(), &'static str> {
    reset_counts();
    scheduled(|| {
        let mut threads = Vec::new();
        for i in 0..4 {
            threads.push(spawn("counter", 100, count_until_stopped, i)?);
        }
        sched::sleep_ns(400 * MS);
        STOP.store(true, Relaxed);
        let (mut least, mut most) = (u64::MAX, 0);
        for (i, t) in threads.into_iter().enumerate() {
            let c = sched::join(t)
                .map_err(|_| "join refused")?
                .ok_or("the thread was reclaimed before it was joined")?;
            kprintln!(
                "fzkml-sched: thread {t} counted to {}; {} runs, {} ticks, {} preemptions, {} ns",
                COUNTS[i].load(Relaxed),
                c.runs,
                c.ticks,
                c.preemptions,
                c.run_ns
            );
            check(COUNTS[i].load(Relaxed) > 0, "a thread made no progress")?;
            check(c.preemptions >= 2, "a thread was not preempted")?;
            least = least.min(c.ticks);
            most = most.max(c.ticks);
        }
        // Turns are counted in ticks, so the shares differ by one turn at
        // most, and a tick at each end.
        check(
            most - least <= u64::from(fzkml_sched::SLICE_TICKS) + 2,
            "the shares are not equal",
        )
    })
}

static LOW_AT_WAKE: AtomicU64 = AtomicU64::new(0);
static LOW_AT_END: AtomicU64 = AtomicU64::new(0);

/// A thread of higher priority takes the CPU from one that never yields as
/// soon as it wakes, and the other gets nothing until it blocks again.
fn sched_priority_preempts(_: &BootInfo<'_>) -> Result<(), &'static str> {
    reset_counts();
    scheduled(|| {
        let low = spawn("low", 100, count_until_stopped, 0)?;
        let high = spawn(
            "high",
            110,
            |_| {
                sched::sleep_ns(30 * MS);
                LOW_AT_WAKE.store(COUNTS[0].load(Relaxed), Relaxed);
                // Several slices long.
                let end = clock::now_ns() + 50 * MS;
                while clock::now_ns() < end {
                    core::hint::spin_loop();
                }
                LOW_AT_END.store(COUNTS[0].load(Relaxed), Relaxed);
            },
            0,
        )?;
        sched::join(high).map_err(|_| "join refused")?;
        STOP.store(true, Relaxed);
        let c = sched::join(low)
            .map_err(|_| "join refused")?
            .ok_or("the low thread was reclaimed before it was joined")?;
        let (wake, end) = (LOW_AT_WAKE.load(Relaxed), LOW_AT_END.load(Relaxed));
        kprintln!(
            "fzkml-sched: low counted to {wake} when high woke, {end} after 50 ms of high; preempted {} times",
            c.preemptions
        );
        check(wake > 0, "the low thread did not run first")?;
        check(c.preemptions >= 1, "the low thread was not preempted")?;
        check(wake == end, "the low thread ran while the high one could")
    })
}

/// Raising a waiting thread above the caller runs it at once; lowering it
/// again gives the caller the CPU back.
fn sched_set_priority(_: &BootInfo<'_>) -> Result<(), &'static str> {
    reset_counts();
    scheduled(|| {
        let t = spawn("counter", 100, count_until_stopped, 0)?;
        check(counts()[0] == 0, "a lower priority ran first")?;
        let boot = sched::current();
        // Equal to the caller, it runs when the caller yields, and is
        // preempted in favour of the caller at the end of its slice.
        sched::set_priority(t, sched::BOOT_PRIORITY).map_err(|_| "refused")?;
        sched::yield_now();
        let c = sched::counters(t).map_err(|_| "no counters")?;
        check(counts()[0] > 0 && c.runs == 1, "it did not run on a yield")?;
        sched::set_priority(t, 100).map_err(|_| "refused")?;
        let before = counts()[0];
        sched::yield_now();
        check(counts()[0] == before, "a lower priority ran on a yield")?;
        // Lowering the caller below it runs it at once, until its end.
        STOP.store(true, Relaxed);
        sched::set_priority(boot, 99).map_err(|_| "refused")?;
        let ended = sched::join(t);
        sched::set_priority(boot, sched::BOOT_PRIORITY).map_err(|_| "refused")?;
        check(ended.is_ok(), "join refused")
    })
}

/// A sleep never ends early, and ends within the tolerance while another
/// thread keeps the CPU busy. The sleeper is due at the first tick after its
/// deadline; the rest of the tolerance is for the emulator's host, which can
/// delay the timer.
fn sched_sleep_wakes_in_time(_: &BootInfo<'_>) -> Result<(), &'static str> {
    const TOLERANCE_NS: u64 = 20 * MS;
    reset_counts();
    scheduled(|| {
        let busy = spawn("busy", 100, count_until_stopped, 0)?;
        let mut late = [0; 11];
        for (i, l) in late.iter_mut().enumerate() {
            let ns = (1 + 3 * i as u64) * MS;
            let start = clock::now_ns();
            sched::sleep_ns(ns);
            let slept = clock::now_ns() - start;
            check(slept >= ns, "a sleep ended early")?;
            *l = slept - ns;
        }
        STOP.store(true, Relaxed);
        sched::join(busy).map_err(|_| "join refused")?;
        late.sort_unstable();
        let (median, worst) = (late[5], late[10]);
        kprintln!(
            "fzkml-sched: 11 sleeps of 1 to 31 ms: median {median} ns late, worst {worst} ns, tick {TICK_NS} ns, tolerance {TOLERANCE_NS} ns"
        );
        check(worst <= TOLERANCE_NS, "a sleeper woke too late")?;
        check(median <= 2 * TICK_NS, "sleepers wake later than a tick")
    })
}

static TURNS: AtomicU64 = AtomicU64::new(0);
const ROUNDS: u64 = 1000;

/// Two threads hand the CPU back and forth, and no wake is lost; a wake that
/// comes before the park counts, and a park without one times out.
fn sched_park_and_wake(_: &BootInfo<'_>) -> Result<(), &'static str> {
    use sched::Unparked;
    TURNS.store(0, Relaxed);
    scheduled(|| {
        static MAIN: SpinLock<Option<fzkml_sched::ThreadId>> = SpinLock::new(None);
        *MAIN.lock() = Some(sched::current());
        let peer = spawn(
            "peer",
            sched::BOOT_PRIORITY,
            |_| {
                let main = *MAIN.lock();
                for _ in 0..ROUNDS {
                    sched::park(None);
                    TURNS.fetch_add(1, Relaxed);
                    let _ = main.map(sched::wake);
                }
            },
            0,
        )?;
        for i in 0..ROUNDS {
            check(TURNS.load(Relaxed) == i, "the threads are out of step")?;
            sched::wake(peer).map_err(|_| "wake refused")?;
            check(sched::park(None) == Unparked::Woken, "park timed out")?;
        }
        sched::join(peer).map_err(|_| "join refused")?;
        check(TURNS.load(Relaxed) == ROUNDS, "turns were lost")?;

        sched::wake(sched::current()).map_err(|_| "wake refused")?;
        check(
            sched::park(None) == Unparked::Woken,
            "an early wake was lost",
        )?;
        let deadline = clock::now_ns() + 5 * MS;
        check(
            sched::park(Some(deadline)) == Unparked::TimedOut,
            "a park without a wake did not time out",
        )?;
        check(clock::now_ns() >= deadline, "a park timed out early")
    })
}

static BAD_REGISTERS: AtomicU64 = AtomicU64::new(0);

/// Fill every general register the compiler lets go of with values that
/// depend on `seed`, spin, and check them, until told to stop.
#[allow(unsafe_code)]
fn check_registers(seed: u64) {
    while !STOP.load(Relaxed) {
        let bad: u64;
        // SAFETY: the block changes only registers that are declared, or
        // saved and restored on this thread's own stack.
        unsafe {
            core::arch::asm!(
                "push rbx",
                "push rbp",
                "mov rbx, rax",
                "mov rbp, rax",
                "not rbp",
                "lea rdx, [rax + 1]",
                "lea rsi, [rax + 2]",
                "lea rdi, [rax + 3]",
                "lea r8, [rax + 4]",
                "lea r9, [rax + 5]",
                "lea r10, [rax + 6]",
                "lea r11, [rax + 7]",
                "lea r12, [rax + 8]",
                "lea r13, [rax + 9]",
                "lea r14, [rax + 10]",
                "lea r15, [rax + 11]",
                "mov ecx, 200000",
                "2:",
                "dec rcx",
                "jnz 2b",
                // Each difference is zero if both registers kept their value.
                "not rbp",
                "xor rbp, rbx",
                "xor rbx, rax",
                "or rbx, rbp",
                "or rcx, rbx",
                ".irp pair, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11",
                "lea rbx, [rax + \\pair]",
                ".if \\pair == 1", "xor rbx, rdx", ".endif",
                ".if \\pair == 2", "xor rbx, rsi", ".endif",
                ".if \\pair == 3", "xor rbx, rdi", ".endif",
                ".if \\pair == 4", "xor rbx, r8", ".endif",
                ".if \\pair == 5", "xor rbx, r9", ".endif",
                ".if \\pair == 6", "xor rbx, r10", ".endif",
                ".if \\pair == 7", "xor rbx, r11", ".endif",
                ".if \\pair == 8", "xor rbx, r12", ".endif",
                ".if \\pair == 9", "xor rbx, r13", ".endif",
                ".if \\pair == 10", "xor rbx, r14", ".endif",
                ".if \\pair == 11", "xor rbx, r15", ".endif",
                "or rcx, rbx",
                ".endr",
                "pop rbp",
                "pop rbx",
                inout("rax") seed => _,
                out("rcx") bad,
                out("rdx") _, out("rsi") _, out("rdi") _,
                out("r8") _, out("r9") _, out("r10") _, out("r11") _,
                out("r12") _, out("r13") _, out("r14") _, out("r15") _,
            );
        }
        BAD_REGISTERS.fetch_or(bad, Relaxed);
        COUNTS[(seed & 1) as usize].fetch_add(1, Relaxed);
    }
}

/// Preemption at any instruction leaves every general register as it was.
fn sched_registers_survive(_: &BootInfo<'_>) -> Result<(), &'static str> {
    reset_counts();
    scheduled(|| {
        let a = spawn("regs-a", 100, check_registers, 0x1111_2222_3333_4440)?;
        let b = spawn("regs-b", 100, check_registers, 0xEEEE_DDDD_CCCC_BBB1)?;
        sched::sleep_ns(200 * MS);
        STOP.store(true, Relaxed);
        let mut preemptions = 0;
        for t in [a, b] {
            let c = sched::join(t).map_err(|_| "join refused")?;
            preemptions += c.map_or(0, |c| c.preemptions);
        }
        kprintln!(
            "fzkml-sched: {} register checks, {preemptions} preemptions",
            counts()[0] + counts()[1]
        );
        check(preemptions >= 4, "the threads were not preempted")?;
        check(BAD_REGISTERS.load(Relaxed) == 0, "a register changed")
    })
}

/// Stack pointers of [`sched_switch_keeps_registers`] and its peer.
static SWITCHED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Overwrites every callee-saved register and switches back.
#[allow(unsafe_code)]
#[unsafe(naked)]
extern "sysv64" fn overwrite_and_switch_back() -> ! {
    core::arch::naked_asm!(
        "mov rax, -1",
        "mov rbx, rax",
        "mov rbp, rax",
        "mov r12, rax",
        "mov r13, rax",
        "mov r14, rax",
        "mov r15, rax",
        "lea rdi, [rip + {stacks} + 8]",
        "mov rsi, [rip + {stacks}]",
        "sub rsp, 8",
        "call {switch}",
        "ud2",
        stacks = sym SWITCHED,
        switch = sym sched::switch_stacks,
    )
}

/// The switch itself keeps the callee-saved registers. Called from assembly, because a preempted
/// thread gets its registers back from its interrupt frame, and compiled code
/// around the switch may save some of them too, which would hide a mistake.
#[allow(unsafe_code)]
fn sched_switch_keeps_registers(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let st = stack::alloc(1)?;
    SWITCHED[1].store(sched::prepare(&st, overwrite_and_switch_back), Relaxed);
    let bad: u64;
    // SAFETY: interrupts are masked in this test. The peer's stack was just
    // prepared, and it switches back to the one saved here, once. 32 bytes
    // are pushed and popped again, so the call is aligned. The registers
    // changed are declared, or saved here.
    unsafe {
        core::arch::asm!(
            "push rbx",
            "push rbp",
            "push r12",
            "sub rsp, 8",
            "mov rbx, r12",
            "lea rbp, [r12 + 1]",
            "lea r13, [r12 + 2]",
            "lea r14, [r12 + 3]",
            "lea r15, [r12 + 4]",
            "call {switch}",
            "add rsp, 8",
            "pop rcx",
            "xor r12, rcx",
            "xor rbx, rcx",
            "sub rbp, 1",
            "xor rbp, rcx",
            "sub r13, 2",
            "xor r13, rcx",
            "sub r14, 3",
            "xor r14, rcx",
            "sub r15, 4",
            "xor r15, rcx",
            "mov rax, r12",
            "or rax, rbx",
            "or rax, rbp",
            "or rax, r13",
            "or rax, r14",
            "or rax, r15",
            "pop rbp",
            "pop rbx",
            switch = sym sched::switch_stacks,
            clobber_abi("sysv64"),
            in("rdi") SWITCHED[0].as_ptr(),
            in("rsi") SWITCHED[1].load(Relaxed),
            inout("r12") 0x1111_2222_3333_4440u64 => _,
            out("r13") _, out("r14") _, out("r15") _,
            lateout("rax") bad,
        );
    }
    stack::free(st);
    check(bad == 0, "a callee-saved register changed")
}

/// A thread that holds a spinlock is not preempted, even by a higher
/// priority, and is as soon as a tick finds the lock released.
fn sched_lock_defers_preemption(_: &BootInfo<'_>) -> Result<(), &'static str> {
    reset_counts();
    scheduled(|| {
        let high = spawn(
            "high",
            sched::BOOT_PRIORITY + 1,
            |_| {
                sched::sleep_ns(5 * MS);
                COUNTS[0].store(1, Relaxed);
            },
            0,
        )?;
        let spin = |ns| {
            let end = clock::now_ns() + ns;
            while clock::now_ns() < end {
                core::hint::spin_loop();
            }
        };
        let lock = SpinLock::new(());
        let guard = lock.lock();
        spin(30 * MS);
        let while_held = COUNTS[0].load(Relaxed);
        drop(guard);
        spin(20 * MS);
        let after = COUNTS[0].load(Relaxed);
        sched::join(high).map_err(|_| "join refused")?;
        check(while_held == 0, "preempted while holding a lock")?;
        check(after == 1, "not preempted after the lock was released")
    })
}

/// An interrupt that arrived while an [`IrqSpinLock`] was held runs as soon as
/// the lock is released, and must be able to switch there and then: the lock
/// no longer counts as held.
fn sched_irq_lock_release_switches(_: &BootInfo<'_>) -> Result<(), &'static str> {
    const ROUNDS: u64 = 20;
    reset_counts();
    scheduled(|| {
        let high = spawn(
            "high",
            sched::BOOT_PRIORITY + 1,
            |_| {
                for _ in 0..ROUNDS {
                    sched::sleep_ns(MS);
                    COUNTS[0].fetch_add(1, Relaxed);
                }
            },
            0,
        )?;
        let lock = IrqSpinLock::new(());
        let mut owed = 0;
        for _ in 0..ROUNDS {
            let guard = lock.lock();
            let end = clock::now_ns() + 3 * MS;
            while clock::now_ns() < end {
                core::hint::spin_loop();
            }
            drop(guard);
            owed += u64::from(sched::owes_switch());
        }
        sched::join(high).map_err(|_| "join refused")?;
        kprintln!("fzkml-sched: {owed} of {ROUNDS} releases of an IRQ lock left a switch owed");
        check(
            owed == 0,
            "an interrupt at the release of the lock did not switch",
        )
    })
}

/// Threads leave nothing behind: more of them than the table and the stack
/// area hold, then as many at once as fit, and the frame allocator's
/// counters and the heap's are what they were.
fn sched_cleanup(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let (frames, heap, threads) = (frames::stats(), heap::stats(), sched::threads());
    TURNS.store(0, Relaxed);
    let turn = |_| {
        TURNS.fetch_add(1, Relaxed);
    };
    scheduled(|| {
        for i in 0..1000 {
            let t = spawn("short", 100, turn, 0)?;
            // Half are joined, and half reclaimed by the next `spawn` or
            // the idle thread.
            if i % 2 == 0 {
                sched::join(t).map_err(|_| "join refused")?;
            }
        }
        // They have a lower priority, so none runs until the table is full.
        let mut fit = 0;
        let refused = loop {
            match sched::spawn("many", 100, turn, 0) {
                Ok(_) => fit += 1,
                Err(e) => break e,
            }
        };
        kprintln!("fzkml-sched: {fit} more threads fit, then {refused:?}");
        check(
            refused == sched::SpawnError::TooManyThreads,
            "refused for another reason than the table",
        )?;
        check(fit > 100, "too few threads fit")?;
        // Until every one of them has run and is reclaimed.
        let end = clock::now_ns() + 5000 * MS;
        while sched::threads() > threads && clock::now_ns() < end {
            sched::sleep_ns(5 * MS);
        }
        check(
            TURNS.load(Relaxed) == 1000 + fit,
            "a thread did not run exactly once",
        )
    })?;
    kprintln!(
        "fzkml-sched: {} threads ran; free frames {} -> {}, threads {threads} -> {}",
        TURNS.load(Relaxed),
        frames.free_frames,
        frames::stats().free_frames,
        sched::threads()
    );
    check(sched::threads() == threads, "threads left in the table")?;
    check(frames::stats() == frames, "frames leaked")?;
    check(heap::stats() == heap, "the scheduler used the heap")
}

/// Creating a thread allocates, so a handler must not (ADR 0006).
fn sched_spawn_in_handler(_: &BootInfo<'_>) -> Result<(), &'static str> {
    raise_handler(1);
    Err("creating a thread in the handler did not panic")
}

/// A handler has no thread of its own to put to sleep.
fn sched_block_in_handler(_: &BootInfo<'_>) -> Result<(), &'static str> {
    raise_handler(2);
    Err("sleeping in the handler did not panic")
}

/// A thread that overflows its stack hits the guard page.
fn sched_thread_stack_overflow(_: &BootInfo<'_>) -> Result<(), &'static str> {
    sched::start()?;
    let t = spawn(
        "overflow",
        100,
        |_| {
            recurse(0);
        },
        0,
    )?;
    sched::join(t).map_err(|_| "join refused")?;
    Err("the thread survived")
}

// --- KOS-303: user address spaces ------------------------------------------

/// Where the test programs' pages are.
const USER_CODE: u64 = 0x40_0000;
const USER_DATA: u64 = 0x50_0000;
const USER_STACK: u64 = 0x7F_F000;

// SAFETY: these are bytes for the tests to copy into user pages. The kernel
// never runs them itself: they are in `.rodata`.
#[allow(unsafe_code)]
mod user_programs {
    core::arch::global_asm!(
        ".pushsection .rodata.fzkml_user, \"a\"",
        ".globl fzkml_user_start",
        ".globl fzkml_user_end",
        "fzkml_user_start:",
        // One program every 128 bytes; RDI holds the data page.
        "    mov rax, -0x80000000", // 0: read the kernel's text
        "    mov rax, [rax]",
        "    ud2",
        ".org fzkml_user_start + 1 * 128", // 1: write the physmap
        "    movabs rax, 0xffff800000100000",
        "    mov [rax], rax",
        "    ud2",
        ".org fzkml_user_start + 2 * 128", // 2: write its own text
        "    lea rax, [rip]",
        "    mov [rax], rax",
        "    ud2",
        ".org fzkml_user_start + 3 * 128", // 3: run its stack
        "    mov word ptr [rsp], 0x0b0f",
        "    jmp rsp",
        ".org fzkml_user_start + 4 * 128", // 4: run its data
        "    mov word ptr [rdi], 0x0b0f",
        "    jmp rdi",
        ".org fzkml_user_start + 5 * 128", // 5: read a null pointer
        "    mov rax, [rax]",
        "    ud2",
        ".org fzkml_user_start + 6 * 128", // 6: overflow its stack
        "    push rax",
        "    jmp fzkml_user_start + 6 * 128",
        ".org fzkml_user_start + 7 * 128", // 7: jump to the kernel
        "    mov rax, -0x80000000",
        "    jmp rax",
        ".org fzkml_user_start + 8 * 128", // 8: mask interrupts
        "    cli",
        "    ud2",
        ".org fzkml_user_start + 9 * 128", // 9: use an I/O port
        "    out 0xf4, al",
        "    ud2",
        ".org fzkml_user_start + 10 * 128", // 10: load CR3
        "    mov cr3, rax",
        "    ud2",
        ".org fzkml_user_start + 11 * 128", // 11: jump to no address at all
        "    movabs rax, 0x800000000000",
        "    jmp rax",
        ".org fzkml_user_start + 12 * 128", // 12: raise a kernel interrupt
        "    int 0xe0",
        "    ud2",
        ".org fzkml_user_start + 13 * 128", // 13: divide by zero
        "    div ecx",
        "    ud2",
        ".org fzkml_user_start + 14 * 128", // 14: undefined instruction
        "    ud2",
        ".org fzkml_user_start + 15 * 128", // 15: SSE
        "    xorps xmm0, xmm0",
        "    int 0xe0",
        ".org fzkml_user_start + 16 * 128", // 16: x87
        "    fldz",
        "    ud2",
        ".org fzkml_user_start + 17 * 128", // 17: breakpoint
        "    int3",
        "    ud2",
        ".org fzkml_user_start + 18 * 128", // 18: record the entry state
        "    or rax, rbx",
        "    or rax, rcx",
        "    or rax, rdx",
        "    or rax, rsi",
        "    or rax, rbp",
        "    or rax, r8",
        "    or rax, r9",
        "    or rax, r10",
        "    or rax, r11",
        "    or rax, r12",
        "    or rax, r13",
        "    or rax, r14",
        "    or rax, r15",
        "    mov [rdi], rax",
        "    mov [rdi + 8], rsp",
        "    pushfq",
        "    pop [rdi + 16]",
        "    mov [rdi + 24], cs",
        "    mov [rdi + 32], ss",
        "    mov eax, ds",
        "    mov ecx, es",
        "    or eax, ecx",
        "    mov ecx, fs",
        "    or eax, ecx",
        "    mov ecx, gs",
        "    or eax, ecx",
        "    mov [rdi + 40], rax",
        "    ud2",
        ".org fzkml_user_start + 20 * 128", // 20: count, with AC and segments set
        "    pushfq",
        "    or dword ptr [rsp], 0x40000",
        "    popfq",
        "    mov eax, 0x1b",
        "    mov es, eax",
        "2:  mov rax, [rdi + 8]",
        "    cmp rax, [rdi + 16]", // never written: another process's would show
        "    jne 3f",
        "    inc qword ptr [rdi]",
        "    jmp 2b",
        "3:  ud2",
        ".org fzkml_user_start + 21 * 128", // 21: make the calls in the data page
        "    mov r15, rdi",
        "    mov ebx, 0x11",
        "    mov ebp, 0x22",
        "    mov r12d, 0x33",
        "    mov r13d, 0x44",
        "    mov r14, rsp",
        "2:  mov rax, [r15]",
        "    cmp rax, -1",
        "    je 3f",
        "    mov rdi, [r15 + 8]",
        "    mov rsi, [r15 + 16]",
        "    mov rdx, [r15 + 24]",
        "    mov r10, [r15 + 32]",
        "    mov r8, [r15 + 40]",
        "    mov r9, [r15 + 48]",
        "    syscall",
        "    mov [r15], rax",
        "    mov [r15 + 8], rdi",
        "    mov [r15 + 16], rsi",
        "    mov [r15 + 24], rdx",
        "    mov [r15 + 32], r10",
        "    mov [r15 + 40], r8",
        "    mov [r15 + 48], r9",
        "    mov [r15 + 56], r11",
        "    add r15, 64",
        "    jmp 2b",
        "3:  xor ebx, 0x11", // what the kernel must keep, as one word
        "    xor ebp, 0x22",
        "    xor r12, 0x33",
        "    xor r13, 0x44",
        "    xor r14, rsp",
        "    or rbx, rbp",
        "    or rbx, r12",
        "    or rbx, r13",
        "    or rbx, r14",
        "    mov [r15 + 8], rbx",
        "    ud2",
        ".org fzkml_user_start + 24 * 128", // 24: ask for the time for ever, with AC set
        "    pushfq",
        "    or dword ptr [rsp], 0x40000",
        "    popfq",
        "    mov r15, rdi",
        "    xor ebx, ebx",
        "2:  mov eax, 72",
        "    xor edi, edi",
        "    xor esi, esi",
        "    xor edx, edx",
        "    xor r10d, r10d",
        "    xor r8d, r8d",
        "    xor r9d, r9d",
        "    syscall",
        "    test rax, rax",
        "    jne 3f",
        "    cmp rdi, rbx",
        "    jb 3f",
        "    mov rbx, rdi",
        "    inc qword ptr [r15]",
        "    jmp 2b",
        "3:  ud2",
        ".org fzkml_user_start + 26 * 128", // 26: identify slot 1 until it fails
        "    mov r15, rdi",
        "2:  mov eax, 6",
        "    mov edi, 1",
        "    xor esi, esi",
        "    xor edx, edx",
        "    xor r10d, r10d",
        "    xor r8d, r8d",
        "    xor r9d, r9d",
        "    syscall",
        "    test rax, rax",
        "    jne 3f",
        "    inc qword ptr [r15]",
        "    jmp 2b",
        "3:  mov [r15 + 8], rax",
        "    ud2",
        ".org fzkml_user_start + 27 * 128", // 27: reply to every call with its word plus one
        "    mov rbx, rdi",
        "    lea r15, [rdi + 0x1000]", // the IPC buffer
        "    mov edi, 1",
        "    mov rsi, -1",
        "    mov eax, 42",
        "2:  syscall",
        "    test rax, rax",
        "    jne 3f",
        "    inc qword ptr [rbx]",
        "    inc qword ptr [r15 + 0x100]",
        "    mov eax, 44",
        "    jmp 2b",
        "3:  mov [rbx + 8], rax",
        "    ud2",
        ".org fzkml_user_start + 28 * 128", // 28, 29: make [rdi + 24] calls and time them
        "    mov rbx, rdi",
        "    lea r15, [rdi + 0x1000]",
        "    mov edi, 1",
        "    mov rsi, -1",
        "    xor r12d, r12d",
        "    mov qword ptr [r15 + 8], 1", // one word, no capabilities
        "2:  mov [r15 + 0x100], r12",
        "    rdtsc",
        "    shl rdx, 32",
        "    lea r13, [rax + rdx]",
        "    xor edx, edx",
        "    mov eax, 41",
        "    syscall",
        "    mov r14, rax",
        "    test rax, rax",
        "    jne 3f",
        "    rdtsc",
        "    shl rdx, 32",
        "    add rax, rdx",
        "    sub rax, r13",
        "    xor edx, edx",
        "    inc r12",
        "    cmp [r15 + 0x100], r12", // the server's answer
        "    jne 3f",
        "    bsr rcx, rax", // four buckets for each power of two
        "    jz 4f",
        "    lea r9, [rcx * 4]",
        "    sub ecx, 2",
        "    jb 5f",
        "    shr rax, cl",
        "    and eax, 3",
        "    add r9, rax",
        "5:  inc qword ptr [rbx + r9 * 8 + 0x800]",
        "4:  xor r9d, r9d",
        "    cmp r12, [rbx + 24]",
        "    jne 2b",
        "3:  mov [rbx], r12",
        "    mov [rbx + 8], r14",
        "    ud2",
        ".org fzkml_user_start + 30 * 128", // 30: receive once and never reply
        "    mov rbx, rdi",
        "    mov edi, 1",
        "    mov rsi, -1",
        "    mov eax, 42",
        "    syscall",
        "    mov [rbx + 8], rax",
        "    inc qword ptr [rbx]",
        "2:  jmp 2b",
        ".org fzkml_user_start + 31 * 128", // 31: count in the shared page
        "2:  inc rax",
        "    mov [0x800000], rax",
        "    jmp 2b",
        ".org fzkml_user_start + 32 * 128", // 32: read the shared page until told to write to it
        "2:  mov rax, [0x800000]",
        "    mov [rdi], rax",
        "    cmp qword ptr [rdi + 24], 0",
        "    je 2b",
        "    mov [0x800000], rax",
        "    ud2",
        ".org fzkml_user_start + 33 * 128", // 33: call the shared page
        "    mov eax, 0x800000",
        "    call rax",
        "    mov [rdi], rax",
        "    ud2",
        ".org fzkml_user_start + 34 * 128", // 34: read the shared page, unmap it, read it again
        "    mov rbx, rdi",
        "    mov rax, [0x800000]",
        "    mov edi, 2",
        "    mov esi, 0x800000",
        "    mov edx, 1",
        "    mov eax, 33",
        "    syscall",
        "    inc rax",
        "    mov [rbx], rax",
        "    mov rax, [0x800000]",
        "    ud2",
        ".org fzkml_user_start + 35 * 128", // 35: log the data page's first 256 bytes for ever
        "    mov rbx, rdi",
        "2:  mov eax, 64",
        "    mov edi, 1",
        "    mov rsi, rbx",
        "    mov edx, 256",
        "    xor r10d, r10d",
        "    xor r8d, r8d",
        "    xor r9d, r9d",
        "    syscall",
        "    test rax, rax",
        "    jne 3f",
        "    inc qword ptr [rbx + 512]",
        "    jmp 2b",
        "3:  mov [rbx + 520], rax",
        "    ud2",
        "fzkml_user_end:",
        ".popsection",
    );
}

// SAFETY: the bounds of the programs above.
#[allow(unsafe_code)]
unsafe extern "C" {
    static fzkml_user_start: u8;
    static fzkml_user_end: u8;
}

#[allow(unsafe_code)]
fn user_code() -> &'static [u8] {
    let start = &raw const fzkml_user_start;
    let len = &raw const fzkml_user_end as usize - start as usize;
    // SAFETY: the two symbols delimit the bytes the assembly put in
    // `.rodata`, which stays mapped read-only.
    unsafe { core::slice::from_raw_parts(start, len) }
}

/// A process with its code, a data and a stack page; returns it and the frame
/// of its data page, which starts with `data`.
fn user_process(data: &[u8]) -> Result<(Arc<process::Process>, u64), &'static str> {
    use fzkml_paging::Flags;
    let space = vm::UserSpace::new().ok_or("no address space")?;
    let map = |v, f, c: &[u8]| space.map(v, f, c).map_err(|_| "user mapping failed");
    for (i, page) in user_code().chunks(PAGE_SIZE as usize).enumerate() {
        map(USER_CODE + i as u64 * PAGE_SIZE, Flags::READ_EXECUTE, page)?;
    }
    let data = map(USER_DATA, Flags::READ_WRITE, data)?;
    map(USER_STACK, Flags::READ_WRITE, &[])?;
    Ok((process::Process::new(space), data))
}

fn start_program(p: &Arc<process::Process>, n: u64) -> Result<fzkml_sched::ThreadId, &'static str> {
    start_program_with(p, n, 0)
}

fn start_program_with(
    p: &Arc<process::Process>,
    n: u64,
    ipc_buffer: u64,
) -> Result<fzkml_sched::ThreadId, &'static str> {
    p.start(
        "user",
        100,
        process::UserEntry {
            rip: USER_CODE + n * 128,
            rsp: USER_STACK + PAGE_SIZE - 8,
            rdi: USER_DATA,
        },
        ipc_buffer,
    )
    .map_err(|_| "user thread not started")
}

/// Read a word of a frame through the physmap.
#[allow(unsafe_code)]
fn read_frame(info: &BootInfo<'_>, phys: u64, word: u64) -> u64 {
    let p = (info.header().physmap_virt_base.get() + phys + 8 * word) as *const u64;
    // SAFETY: the callers pass a frame of usable RAM and a word inside it;
    // the physmap maps it. A volatile read, because a user thread may write.
    unsafe { p.read_volatile() }
}

/// KOS-303's acceptance test and more: what ring 3 must not do ends the
/// program with the right report, and the kernel goes on. After each, every
/// frame is back.
fn user_faults_are_reported(_: &BootInfo<'_>) -> Result<(), &'static str> {
    const KERNEL: u64 = 0xFFFF_FFFF_8000_0000;
    const TOP: u64 = USER_STACK + PAGE_SIZE - 8;
    // Page-fault error codes: present 1, write 2, user 4, fetch 16.
    // Program, what it does, vector, error code, CR2, RIP if not in its code.
    let cases: [(u64, &str, u64, u64, u64, u64); 17] = [
        (0, "read kernel text", 14, 5, KERNEL, 0),
        (1, "write the physmap", 14, 7, 0xFFFF_8000_0010_0000, 0),
        (2, "write its own text", 14, 7, USER_CODE + 2 * 128 + 7, 0),
        (3, "execute its stack", 14, 0x15, TOP, TOP),
        (4, "execute its data", 14, 0x15, USER_DATA, USER_DATA),
        (5, "read a null pointer", 14, 4, 0, 0),
        (6, "overflow its stack", 14, 6, USER_STACK - 8, 0),
        (7, "jump to the kernel", 14, 0x15, KERNEL, KERNEL),
        (8, "mask interrupts", 13, 0, 0, 0),
        (9, "use an I/O port", 13, 0, 0, 0),
        (10, "load CR3", 13, 0, 0, 0),
        (12, "raise a kernel interrupt", 13, 0xE0 * 8 + 2, 0, 0),
        (13, "divide by zero", 0, 0, 0, 0),
        (14, "run an undefined instruction", 6, 0, 0, 0),
        (15, "use SSE", 6, 0, 0, 0),
        (16, "use the x87", 7, 0, 0, 0),
        (17, "raise a breakpoint", 13, 3 * 8 + 2, 0, 0),
    ];
    scheduled(|| {
        for (n, what, vector, error, cr2, rip) in cases {
            sched::reclaim();
            let before = frames::stats();
            {
                let (p, _) = user_process(&[])?;
                let t = start_program(&p, n)?;
                let process::End::Fault(r) = p.wait() else {
                    return Err("ended without a fault");
                };
                sched::join(t).map_err(|_| "join refused")?;
                kprintln!(
                    "fzkml-user: {what}: cause {} vector {} error {:#x} rip {:#x} address {:#x} thread {}",
                    r[0],
                    r[1],
                    r[2],
                    r[3],
                    r[4],
                    r[5]
                );
                check(
                    p.state() == fzkml_abi::ProcessState::Faulted,
                    "the process is not Faulted",
                )?;
                check([r[0], r[5]] == [1, 0], "wrong cause or thread")?;
                check([r[1], r[2], r[4]] == [vector, error, cr2], "wrong report")?;
                let code = USER_CODE + n * 128..USER_CODE + (n + 1) * 128;
                check(
                    if rip == 0 {
                        code.contains(&r[3])
                    } else {
                        r[3] == rip
                    },
                    "wrong RIP in the report",
                )?;
                check(start_program(&p, n).is_err(), "a faulted process restarted")?;
            }
            sched::reclaim();
            // The thread may be the idle thread's to reclaim, so allow it.
            for _ in 0..100 {
                if frames::stats() == before {
                    break;
                }
                sched::sleep_ns(MS);
            }
            check(frames::stats() == before, "frames leaked")?;
        }
        Ok(())
    })
}

/// A jump to the first non-canonical address ends the program too. The CPU
/// manuals say #GP, at the jump or its target; QEMU 8.2's TCG reports a page
/// fault at the target. The test accepts either, so it shows that the kernel
/// survives, not which vector a real CPU raises.
fn user_non_canonical_jump(_: &BootInfo<'_>) -> Result<(), &'static str> {
    scheduled(|| {
        let (p, _) = user_process(&[])?;
        let t = start_program(&p, 11)?;
        let process::End::Fault(r) = p.wait() else {
            return Err("ended without a fault");
        };
        sched::join(t).map_err(|_| "join refused")?;
        kprintln!(
            "fzkml-user: jump to a non-canonical address: vector {} error {:#x} rip {:#x}",
            r[1],
            r[2],
            r[3]
        );
        check(r[1] == 13 || r[1] == 14, "wrong vector")
    })
}

/// A user thread starts in the state ADR 0008 lists.
fn user_entry_state(info: &BootInfo<'_>) -> Result<(), &'static str> {
    scheduled(|| {
        let (p, data) = user_process(&[])?;
        let t = start_program(&p, 18)?;
        p.wait();
        sched::join(t).map_err(|_| "join refused")?;
        let w = [0, 1, 2, 3, 4, 5].map(|i| read_frame(info, data, i));
        kprintln!(
            "ktest: user entry: registers {:#x} rsp {:#x} rflags {:#x} cs {:#x} ss {:#x} segments {:#x}",
            w[0],
            w[1],
            w[2],
            w[3],
            w[4],
            w[5]
        );
        check(w[0] == 0, "a register was not zero")?;
        check(w[1] == USER_STACK + PAGE_SIZE - 8, "wrong stack")?;
        // The arithmetic flags are the program's own; the rest is IF alone.
        check(w[2] & !0x8D5 == 0x202, "wrong flags")?;
        check(w[3] & 0xFFFF == 0x23 && w[4] & 0xFFFF == 0x1B, "wrong ring")?;
        check(w[5] == 0, "a data segment was not null")
    })
}

/// Two processes use the same addresses for different memory, share the CPU
/// without giving it up, and end when they are killed.
fn user_isolated_and_preempted(info: &BootInfo<'_>) -> Result<(), &'static str> {
    scheduled(|| {
        let words = |own: u64| {
            let mut b = [0; 24];
            b[8..16].copy_from_slice(&own.to_le_bytes());
            b[16..].copy_from_slice(&own.to_le_bytes());
            b
        };
        let (a, a_data) = user_process(&words(0xAAAA))?;
        let (b, b_data) = user_process(&words(0xBBBB))?;
        let (ta, tb) = (start_program(&a, 20)?, start_program(&b, 20)?);
        sched::sleep_ns(100 * MS);
        let running = fzkml_abi::ProcessState::Running;
        check(
            a.state() == running && b.state() == running,
            "a process saw the other's memory, or faulted",
        )?;
        for p in [&a, &b] {
            p.kill();
            check(p.wait() == process::End::Killed, "not killed")?;
        }
        let ca = sched::join(ta).map_err(|_| "join refused")?;
        let cb = sched::join(tb).map_err(|_| "join refused")?;
        let counts = [read_frame(info, a_data, 0), read_frame(info, b_data, 0)];
        kprintln!("fzkml-user: two processes counted to {counts:?}; {ca:?}, {cb:?}");
        check(counts[0] > 0 && counts[1] > 0, "a process did not run")?;
        check(
            ca.is_some_and(|c| c.preemptions > 1) && cb.is_some_and(|c| c.preemptions > 1),
            "not preempted in ring 3",
        )
    })
}

/// What [`user_copy`]'s thread, in the address space, found: 0 while it runs,
/// 1 for success, else the number of the check that failed.
static COPY_RESULT: AtomicU64 = AtomicU64::new(0);

/// Copies to and from user memory work, and fail without harm for every
/// address a process might pass.
fn user_copy(_: &BootInfo<'_>) -> Result<(), &'static str> {
    fn in_process(_: u64) {
        let run = || -> Result<(), u64> {
            let ok = |c: bool, n: u64| if c { Ok(()) } else { Err(n) };
            let mut buf = [0u8; 16];
            let end = USER_DATA + PAGE_SIZE;
            ok(usercopy::from_user(&mut buf[..5], USER_DATA).is_ok(), 2)?;
            ok(&buf[..5] == b"hello", 3)?;
            ok(usercopy::to_user(end - 16, &[7; 16]).is_ok(), 4)?;
            ok(usercopy::from_user(&mut buf, end - 16).is_ok(), 5)?;
            ok(buf == [7; 16], 6)?;
            // Across the end of the mapped page, unmapped, read-only.
            ok(usercopy::from_user(&mut buf, end - 8).is_err(), 7)?;
            ok(usercopy::to_user(end - 8, &buf).is_err(), 8)?;
            ok(usercopy::from_user(&mut buf, 0x1234_5000).is_err(), 9)?;
            ok(usercopy::to_user(USER_CODE, &buf).is_err(), 10)?;
            ok(usercopy::from_user(&mut buf, USER_CODE).is_ok(), 11)?;
            // Null, the kernel, around the edges, and wrapping around.
            for (n, bad) in [
                0,
                vm::USER_START - 1,
                vm::USER_END - 8,
                vm::USER_END,
                0x8000_0000_0000,
                &raw const COPY_RESULT as u64,
                u64::MAX - 7,
            ]
            .into_iter()
            .enumerate()
            {
                ok(usercopy::from_user(&mut buf, bad).is_err(), 20 + n as u64)?;
                ok(usercopy::to_user(bad, &buf).is_err(), 30 + n as u64)?;
            }
            Ok(())
        };
        COPY_RESULT.store(run().err().unwrap_or(1), Relaxed);
    }
    COPY_RESULT.store(0, Relaxed);
    scheduled(|| {
        let (p, _) = user_process(b"hello")?;
        let t = sched::create("copy", 100, in_process, 0).map_err(|_| "no thread")?;
        process::Thread::adopt(&p, t);
        sched::start_thread(t).map_err(|_| "not started")?;
        sched::join(t).map_err(|_| "join refused")?;
        let r = COPY_RESULT.load(Relaxed);
        kprintln!("ktest: user copy result {r}");
        check(r == 1, "a copy check failed; its number is above")?;
        // A kernel thread has no user memory.
        check(
            usercopy::from_user(&mut [0; 4], USER_DATA).is_err(),
            "copied without an address space",
        )
    })
}

/// ADR 0006's W^X walk over a user address space, and the refusals.
fn user_wx_walk(_: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_paging::Flags;
    let (p, _) = user_process(&[])?;
    let (mut user, mut wx, mut shared) = (0, 0, 0);
    p.space().for_each_leaf(&mut |m| {
        let low = m.virt < vm::USER_END;
        user += u64::from(low);
        wx += u64::from(m.flags.writable && m.flags.executable);
        // Exactly the lower half is for ring 3.
        shared += u64::from(m.flags.user != low);
    });
    kprintln!("ktest: {user} user leaves; {wx} writable+executable; {shared} on the wrong side");
    check(user == 4, "not four user pages")?;
    check(wx == 0, "a leaf is writable and executable")?;
    check(shared == 0, "a page is reachable from the wrong ring")?;
    let refused = |virt, flags| p.space().map(virt, flags, &[]).is_err();
    let rwx = Flags {
        executable: true,
        ..Flags::READ_WRITE
    };
    check(refused(0x60_0000, rwx), "mapped writable and executable")?;
    check(refused(USER_DATA, Flags::READ), "mapped a page twice")?;
    for v in [0, 0xF000, 0x60_0001, vm::USER_END, 0xFFFF_8000_0000_0000] {
        check(refused(v, Flags::READ), "mapped outside the user range")?;
    }
    check(
        p.space().translate(0x60_0000).is_none(),
        "a refusal left a page",
    )
}

/// Ending a process erases its frames and gives every one back.
fn user_teardown_erases(info: &BootInfo<'_>) -> Result<(), &'static str> {
    let (before, tables, heap) = (frames::stats(), vm::tables_in_use(), heap::stats());
    let secret = [0x5A; 4096];
    let (p, data) = user_process(&secret)?;
    let root = p.space().root();
    check(read_frame(info, data, 511) != 0, "the data was not there")?;
    check(
        vm::tables_in_use() >= tables + 4,
        "no page tables were made",
    )?;
    drop(p);
    for frame in [data, root] {
        check(
            (0..512).all(|w| read_frame(info, frame, w) == 0),
            "a freed frame still holds data",
        )?;
    }
    check(vm::tables_in_use() == tables, "page tables leaked")?;
    check(frames::stats() == before, "frames leaked")?;
    check(heap::stats() == heap, "heap memory leaked")
}

// --- KOS-304: system calls --------------------------------------------------

/// RAX, RDI, RSI, RDX, R10, R8, R9 before and after a call.
type CallRegs = [u64; 7];

/// Make `calls` from ring 3, one after the other; returns the registers after
/// each. The program ends with an undefined instruction.
fn user_calls(info: &BootInfo<'_>, calls: &[CallRegs]) -> Result<Vec<CallRegs>, &'static str> {
    user_calls_with(info, calls, &mut |_| Ok(()))
}

/// [`user_calls`], with each process set up by `prepare` first. The process
/// is killed after its calls.
fn user_calls_with(
    info: &BootInfo<'_>,
    calls: &[CallRegs],
    prepare: &mut dyn FnMut(&Arc<process::Process>) -> Result<(), &'static str>,
) -> Result<Vec<CallRegs>, &'static str> {
    user_calls_batches(info, calls, prepare, None)
}

/// [`user_calls_with`], by a thread with an IPC buffer. `head` gets the first
/// words of that buffer after the last batch.
fn user_calls_ipc(
    info: &BootInfo<'_>,
    calls: &[CallRegs],
    prepare: &mut dyn FnMut(&Arc<process::Process>) -> Result<(), &'static str>,
    head: Option<&mut Vec<u64>>,
) -> Result<Vec<CallRegs>, &'static str> {
    let mut unused = Vec::new();
    user_calls_batches(info, calls, prepare, Some(head.unwrap_or(&mut unused)))
}

fn user_calls_batches(
    info: &BootInfo<'_>,
    calls: &[CallRegs],
    prepare: &mut dyn FnMut(&Arc<process::Process>) -> Result<(), &'static str>,
    mut head: Option<&mut Vec<u64>>,
) -> Result<Vec<CallRegs>, &'static str> {
    let mut out = Vec::new();
    // 64 bytes a call, and one more for the end marker.
    for batch in calls.chunks(62) {
        let mut page = Vec::new();
        for c in batch {
            page.extend(c.iter().chain(&[0]).flat_map(|w| w.to_le_bytes()));
        }
        page.extend([0xFF; 8]);
        let (p, data) = user_process(&page)?;
        prepare(&p)?;
        let buffer = match &head {
            Some(_) => Some(ipc_buffer(TEST_SLOT, &[])?),
            None => None,
        };
        let t = start_program_with(&p, 21, if buffer.is_some() { USER_BUFFER } else { 0 })?;
        let process::End::Fault(r) = p.wait() else {
            return Err("the program ended early");
        };
        sched::join(t).map_err(|_| "join refused")?;
        p.kill();
        if let (Some(head), Some(buffer)) = (&mut head, buffer) {
            head.clear();
            head.extend((0..64).map(|w| read_frame(info, buffer, w)));
        }
        check(r[1] == 6, "the program faulted before its end")?;
        for i in 0..batch.len() as u64 {
            let w = |j| read_frame(info, data, 8 * i + j);
            // IF set, and nothing but arithmetic flags beside it.
            check(w(7) & !0x8D5 == 0x202, "wrong flags after a call")?;
            out.push(core::array::from_fn(|j| w(j as u64)));
        }
        let kept = read_frame(info, data, 8 * batch.len() as u64 + 1);
        check(kept == 0, "a callee-saved register or RSP changed")?;
    }
    Ok(out)
}

/// Numbers no call has fail; every call that has one fails or succeeds as
/// ADR 0008 says, with every other register kept.
fn syscall_registers_and_errors(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::{Error, Syscall};
    let mut calls: Vec<CallRegs> = Vec::new();
    let mut expect: Vec<CallRegs> = Vec::new();
    let mut add = |call: CallRegs, status: Error, results: &[u64]| {
        let mut after = call;
        after[0] = status.code();
        after[1..=results.len()].copy_from_slice(results);
        calls.push(call);
        expect.push(after);
    };
    for nr in (0..200).chain([1 << 32 | 72, u64::MAX - 1]) {
        if Syscall::from_code(nr).is_none() {
            add([nr, 1, 2, 3, 4, 5, 6], Error::InvalidSyscall, &[]);
        }
    }
    let unknown = 200 + 2 - Syscall::ALL.len();
    for &s in Syscall::ALL {
        let results = &[0; 4][..s.result_count()];
        let n = s.arg_count();
        // One unused register that is not zero.
        if n < 6 {
            let mut c = [s.code(), 0, 0, 0, 0, 0, 0];
            c[n + 1] = 1;
            add(c, Error::InvalidArgument, results);
        }
        // Slot 1, then slot 0, which nobody holds.
        let with = |slot| {
            let mut c = [s.code(), 0, 0, 0, 0, 0, 0];
            c[1..=n].fill(1);
            if n > 0 {
                c[1] = slot;
            }
            c
        };
        match s {
            Syscall::ProcExit | Syscall::EntropyGet | Syscall::TimeMonotonic => {}
            Syscall::ThreadYield => add(with(0), Error::Ok, results),
            Syscall::EntropyStatus => add(with(0), Error::Ok, &[crate::entropy::state().code()]),
            Syscall::EpReply => add(with(0), Error::NoReplyPending, results),
            _ => {
                add(with(1), Error::InvalidSlot, results);
                add(with(0), Error::EmptySlot, results);
            }
        }
    }
    scheduled(|| {
        let got = user_calls(info, &calls)?;
        for ((c, e), g) in calls.iter().zip(&expect).zip(&got) {
            if e != g {
                kprintln!("ktest: call {c:x?}: expected {e:x?}, got {g:x?}");
                return Err("a call returned the wrong registers");
            }
        }
        kprintln!(
            "fzkml-syscall: {} calls returned as ADR 0008 says, {unknown} of them unknown numbers",
            got.len()
        );
        let time = user_calls(info, &[[72, 0, 0, 0, 0, 0, 0]; 2])?;
        check(
            time[0][0] == 0 && time[0][1] > 0 && time[1][1] > time[0][1],
            "time_monotonic did not advance",
        )
    })
}

/// A pointer a process may not write, however it is wrong, is an error.
fn syscall_bad_pointers(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::{EntropyState, Error};
    let end = USER_DATA + PAGE_SIZE;
    let good = match crate::entropy::state() {
        EntropyState::NotReady | EntropyState::Unavailable => Error::NotReady,
        EntropyState::Ready | EntropyState::TestDeterministic => Error::Ok,
    };
    let cases = [
        (0, 16, Error::InvalidAddress),
        (vm::USER_START - 8, 16, Error::InvalidAddress),
        (0x1234_5000, 16, Error::InvalidAddress),
        (USER_CODE, 16, Error::InvalidAddress), // read-only
        (end - 8, 16, Error::InvalidAddress),   // runs into an unmapped page
        (vm::USER_END - 8, 16, Error::InvalidAddress),
        (0x7FFF_FFFF_FFF8, 16, Error::InvalidAddress),
        (0x8000_0000_0000, 16, Error::InvalidAddress),
        (0xFFFF_FFFF_8000_0000, 16, Error::InvalidAddress),
        (&raw const COPY_RESULT as u64, 8, Error::InvalidAddress),
        (u64::MAX - 7, 16, Error::InvalidAddress), // wraps around
        (USER_DATA, 257, Error::InvalidArgument),
        (USER_DATA, u64::MAX, Error::InvalidArgument),
        // Good pointers.
        (end - 16, 16, good),
        (USER_STACK, 256, good),
    ];
    scheduled(|| {
        let calls = cases.map(|(addr, len, _)| [74, addr, len, 0, 0, 0, 0]);
        let got = user_calls(info, &calls)?;
        for ((addr, len, want), g) in cases.iter().zip(&got) {
            let status = Error::from_code(g[0]).ok_or("not a status code")?;
            kprintln!(
                "fzkml-syscall: entropy_get({addr:#x}, {len}): {}",
                status.name()
            );
            check(status == *want, "wrong status for a pointer")?;
            check(g[1..3] == [*addr, *len], "an argument register changed")?;
        }
        Ok(())
    })
}

/// `proc_exit` ends the process with its status and does not return.
fn syscall_exit(info: &BootInfo<'_>) -> Result<(), &'static str> {
    scheduled(|| {
        let mut page = Vec::new();
        for w in [20, 0x1234_5678_9ABC, 0, 0, 0, 0, 0, 0, u64::MAX] {
            page.extend(w.to_le_bytes());
        }
        let (p, data) = user_process(&page)?;
        let t = start_program(&p, 21)?;
        check(
            p.wait() == process::End::Exited(0x1234_5678_9ABC),
            "wrong end",
        )?;
        sched::join(t).map_err(|_| "join refused")?;
        check(p.state() == fzkml_abi::ProcessState::Dead, "not Dead")?;
        p.kill();
        check(
            p.wait() == process::End::Exited(0x1234_5678_9ABC),
            "a kill changed how it ended",
        )?;
        check(read_frame(info, data, 0) == 20, "proc_exit returned")
    })
}

/// Two processes that do nothing but make calls are preempted in and between
/// them, and neither gets the other's registers or stack.
fn syscall_preempted(info: &BootInfo<'_>) -> Result<(), &'static str> {
    scheduled(|| {
        let (a, a_data) = user_process(&[])?;
        let (b, b_data) = user_process(&[])?;
        let (ta, tb) = (start_program(&a, 24)?, start_program(&b, 24)?);
        sched::sleep_ns(400 * MS);
        let running = fzkml_abi::ProcessState::Running;
        check(
            a.state() == running && b.state() == running,
            "a call returned something wrong",
        )?;
        a.kill();
        b.kill();
        let ca = sched::join(ta).map_err(|_| "join refused")?;
        let cb = sched::join(tb).map_err(|_| "join refused")?;
        let calls = [read_frame(info, a_data, 0), read_frame(info, b_data, 0)];
        kprintln!("fzkml-syscall: two processes made {calls:?} calls; {ca:?}, {cb:?}");
        check(calls[0] > 1000 && calls[1] > 1000, "too few calls")?;
        check(
            ca.is_some_and(|c| c.preemptions > 5) && cb.is_some_and(|c| c.preemptions > 5),
            "not preempted",
        )
    })
}

// --- KOS-305: capabilities --------------------------------------------------

use fzkml_abi::{ObjectType, Right};
use fzkml_cap::{KERNEL, NewProcess};

/// The kernel's slots the tests use: two for a process, then an endpoint, and
/// two for another process.
const TEST_SLOT: u32 = 900;
const TEST_PROCESS: NewProcess = NewProcess {
    quota: 1 << 20,
    slots: 32,
};

/// Destroy what the tests put in the kernel's slots.
fn clear_test_slots() {
    for slot in TEST_SLOT..TEST_SLOT + 16 {
        // Some are empty.
        let _ = caps::delete_kernel_slot(slot);
    }
    caps::with(|c| c.assert_invariants());
}

/// The status and results a call should give.
type Returned = (fzkml_abi::Error, [u64; 4]);

/// Compare what calls left in the registers with what they should have.
fn check_calls(cases: &[(CallRegs, Returned)], got: &[CallRegs]) -> Result<(), &'static str> {
    check(cases.len() == got.len(), "calls missing")?;
    for ((call, (status, results)), g) in cases.iter().zip(got) {
        let nr = fzkml_abi::Syscall::from_code(call[0]).ok_or("bad test")?;
        let mut want = *call;
        want[0] = status.code();
        let n = nr.result_count();
        want[1..=n].copy_from_slice(&results[..n]);
        kprintln!(
            "fzkml-caps: {} {:x?}: {}",
            nr.name(),
            &call[1..],
            status.name()
        );
        if *g != want {
            kprintln!("ktest: expected {want:x?}, got {g:x?}");
            return Err("a capability call returned something else");
        }
    }
    Ok(())
}

/// [`caps::adopt`] a process for a test, and give it itself in slot 1 with
/// `CREATE` and `COPY`.
fn adopt_with_self(p: &Arc<process::Process>) -> Result<fzkml_cap::ObjId, &'static str> {
    let id = caps::adopt(p, TEST_SLOT, TEST_PROCESS).map_err(|_| "not adopted")?;
    let rights = Right::Create.bit() | Right::Copy.bit();
    caps::with(|c| c.grant(TEST_SLOT, (id, 1), rights)).map_err(|_| "not granted")?;
    Ok(id)
}

/// A process uses what it holds as ADR 0007 says, and nothing it was not
/// given.
fn caps_calls_from_ring3(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::{Error, IDENTIFY_ORIGINAL};
    let bit = |r: Right| u64::from(r.bit());
    let (copy, send, recv, control) = (
        bit(Right::Copy),
        bit(Right::Send),
        bit(Right::Receive),
        bit(Right::Control),
    );
    let ep = u64::from(ObjectType::Endpoint.defined_rights());
    let own = bit(Right::Create) | copy;
    let e = |e: Error| (e, [0; 4]);
    let ok = (Error::Ok, [0; 4]);
    // The call and a0 to a5; the status and results. Slot 1 holds the
    // process itself, with CREATE and COPY.
    let cases: [(CallRegs, Returned); 35] = [
        ([6, 1, 0, 0, 0, 0, 0], (Error::Ok, [1, own, 0, 0])),
        // Slots it was never granted.
        ([6, 2, 0, 0, 0, 0, 0], e(Error::EmptySlot)),
        ([6, 32, 0, 0, 0, 0, 0], e(Error::InvalidSlot)),
        ([6, 900, 0, 0, 0, 0, 0], e(Error::InvalidSlot)),
        ([1, 2, 0, 3, copy, 0, 0], e(Error::EmptySlot)),
        ([18, 1, 0, 0, 0, 0, 0], e(Error::InsufficientRights)),
        ([1, 1, 0, 3, own | control, 0, 0], e(Error::RightsNotSubset)),
        ([1, 1, 0, 3, own | send, 0, 0], e(Error::UndefinedRights)),
        ([40, 1, 0, 0, 0, 0, 0], e(Error::WrongType)),
        // An endpoint of its own, a badged child, and a child of that.
        ([16, 1, 4, 3, 0, 0, 0], ok),
        ([16, 1, 4, 3, 0, 0, 0], e(Error::SlotOccupied)),
        ([16, 1, 11, 9, 0, 0, 0], e(Error::InvalidArgument)),
        (
            [6, 3, 0, 0, 0, 0, 0],
            (Error::Ok, [4, ep | IDENTIFY_ORIGINAL, 0, 0]),
        ),
        ([2, 3, 0, 4, send | copy, 7, 0], ok),
        ([6, 4, 0, 0, 0, 0, 0], (Error::Ok, [4, send | copy, 7, 0])),
        ([2, 4, 0, 5, send, 8, 0], e(Error::BadgeAlreadySet)),
        ([1, 4, 0, 5, send | recv, 0, 0], e(Error::RightsNotSubset)),
        ([1, 4, 0, 5, send, 0, 0], ok),
        ([1, 5, 0, 6, send, 0, 0], e(Error::InsufficientRights)),
        ([3, 5, 0, 6, 0, 0, 0], ok),
        ([6, 5, 0, 0, 0, 0, 0], e(Error::EmptySlot)),
        ([5, 3, 0, 0, 0, 0, 0], ok),
        ([6, 4, 0, 0, 0, 0, 0], e(Error::EmptySlot)),
        ([6, 6, 0, 0, 0, 0, 0], e(Error::EmptySlot)),
        // A child process, given an endpoint, killed and deleted.
        ([17, 1, 3, 7, 8, 1 << 21, 16], e(Error::QuotaExceeded)),
        ([17, 1, 3, 7, 8, 1 << 18, 16], ok),
        ([1, 3, 7, 1, send, 0, 0], ok),
        ([1, 3, 7, 1, send, 0, 0], e(Error::SlotOccupied)),
        ([19, 7, 0, 0, 0, 0, 0], (Error::Ok, [0, 0, 0, 0])),
        ([18, 7, 0, 0, 0, 0, 0], ok),
        ([19, 7, 0, 0, 0, 0, 0], (Error::Ok, [3, 2, 0, 0])),
        ([1, 3, 7, 2, send, 0, 0], e(Error::InvalidArgument)),
        ([6, 8, 0, 0, 0, 0, 0], e(Error::EmptySlot)),
        ([4, 7, 0, 0, 0, 0, 0], ok),
        ([19, 7, 0, 0, 0, 0, 0], e(Error::EmptySlot)),
    ];
    let result = scheduled(|| {
        let calls = cases.map(|c| c.0);
        let got = user_calls_with(info, &calls, &mut |p| {
            let id = caps::adopt(p, TEST_SLOT, TEST_PROCESS).map_err(|_| "not adopted")?;
            caps::with(|c| c.grant(TEST_SLOT, (id, 1), own as u32)).map_err(|_| "not granted")
        })?;
        check_calls(&cases, &got)
    });
    clear_test_slots();
    result
}

/// A process that uses a capability all the time loses it at the revocation.
fn caps_revoked_while_in_use(info: &BootInfo<'_>) -> Result<(), &'static str> {
    let result = scheduled(|| {
        let (p, data) = user_process(&[])?;
        let id = caps::adopt(&p, TEST_SLOT, TEST_PROCESS).map_err(|_| "not adopted")?;
        caps::create_kernel_queue(ObjectType::Endpoint, TEST_SLOT + 2)
            .and_then(|_| caps::with(|c| c.grant(TEST_SLOT + 2, (id, 1), Right::Send.bit())))
            .map_err(|_| "no endpoint")?;
        let t = start_program(&p, 26)?;
        // As long as it takes: a busy host is many times slower than an idle one.
        let deadline = clock::now_ns() + 5000 * MS;
        while read_frame(info, data, 0) <= 1000 && clock::now_ns() < deadline {
            sched::sleep_ns(MS);
        }
        check(
            p.state() == fzkml_abi::ProcessState::Running,
            "lost it early",
        )?;
        let (count, start) = (read_frame(info, data, 0), clock::now_ns());
        caps::revoke_kernel_slot(TEST_SLOT + 2).map_err(|_| "not revoked")?;
        let took = clock::now_ns() - start;
        // Nothing ran in between: the lock is held and there is one CPU.
        let at_return = read_frame(info, data, 0);
        p.wait();
        sched::join(t).map_err(|_| "join refused")?;
        let (after, status) = (read_frame(info, data, 0), read_frame(info, data, 1));
        kprintln!(
            "fzkml-caps: revoked in {took} ns after {count} uses; {} more until it noticed, then status {status}",
            after - at_return
        );
        check(count > 1000, "it did not use the capability")?;
        // One call may have finished before the revocation and not be counted.
        check(after - at_return <= 1, "used after the revocation returned")?;
        check(status == fzkml_abi::Error::EmptySlot.code(), "wrong error")?;
        p.kill();
        Ok(())
    });
    clear_test_slots();
    result
}

/// Killing a process takes along its table, its objects and its children, and
/// all of the kernel's memory comes back.
fn caps_teardown(info: &BootInfo<'_>) -> Result<(), &'static str> {
    clear_test_slots();
    // The list of objects grows to what the first round needs, and stays.
    for round in 0..2 {
        teardown_round(info, round > 0)?;
    }
    Ok(())
}

fn teardown_round(info: &BootInfo<'_>, exact: bool) -> Result<(), &'static str> {
    let quota = || caps::with(|c| c.quota(KERNEL));
    sched::reclaim();
    let before = (frames::stats(), heap::stats().live_bytes, quota());
    let result = scheduled(|| {
        // Ten children, each with an endpoint of the parent's.
        let mut calls: Vec<CallRegs> = Vec::new();
        calls.push([16, 1, 4, 2, 0, 0, 0]);
        for i in 0..10 {
            let slot = 3 + 2 * i;
            calls.push([17, 1, 2, slot, slot + 1, 1 << 15, 16]);
            calls.push([1, 2, slot, 5, 1 << 3, 0, 0]);
        }
        // Threads: one never started, one running, one suspended, and one in
        // a child, which faults because nothing is mapped there.
        for slot in 24..27 {
            calls.push([16, 1, 3, slot, 0, 0, 0]);
        }
        calls.push([16, 3, 3, 27, 0, 0, 0]);
        for slot in 25..28 {
            calls.push([24, slot, COUNTER, COUNTER_STACK, 0, USER_DATA + 0xF80, 0]);
            calls.push([25, slot, 0, 0, 0, 0, 0]);
        }
        calls.push([29, 0, 0, 0, 0, 0, 0]);
        calls.push([26, 26, 0, 0, 0, 0, 0]);
        let mut child = None;
        let got = user_calls_with(info, &calls, &mut |p| {
            let id = caps::adopt(p, TEST_SLOT, TEST_PROCESS).map_err(|_| "not adopted")?;
            let rights = Right::Create.bit() | Right::Copy.bit();
            child = Some(id);
            caps::with(|c| c.grant(TEST_SLOT, (id, 1), rights)).map_err(|_| "not granted")
        })?;
        check(got.iter().all(|g| g[0] == 0), "a call failed")?;
        // `user_calls_with` has killed the process.
        let id = child.ok_or("no process")?;
        caps::with(|c| {
            c.assert_invariants();
            check(c.quota(id) == Some((0, 0)), "a dead process has a quota")?;
            let (mut held, mut all) = (0, 0);
            c.for_each(&mut |(p, _), _, _| {
                held += u32::from(p == id);
                all += 1;
            });
            kprintln!("fzkml-caps: after the kill {held} of {all} capabilities are its own");
            check(held == 0, "a dead process holds something")
        })
    });
    clear_test_slots();
    result?;
    sched::reclaim();
    let after = (frames::stats(), heap::stats().live_bytes, quota());
    kprintln!("fzkml-caps: teardown: {before:?} -> {after:?}");
    check(after.2 == before.2, "quota leaked")?;
    check(!exact || after == before, "memory leaked")
}

/// Program 20, which counts at the address in RDI for ever, and a stack for
/// it below program 21's.
const COUNTER: u64 = USER_CODE + 20 * 128;
const COUNTER_STACK: u64 = USER_STACK + 0x800 - 8;

/// Thread objects from ring 3: every rule of ADR 0008, "Threads".
fn caps_threads_from_ring3(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::{Error, IDENTIFY_ORIGINAL};
    let e = |e: Error| (e, [0; 4]);
    let ok = e(Error::Ok);
    let copy = u64::from(Right::Copy.bit());
    let all = u64::from(ObjectType::Thread.defined_rights());
    let (sp, data) = (COUNTER_STACK, USER_DATA + 0xF80);
    let start = |slot| [25, slot, 0, 0, 0, 0, 0];
    let suspend = |slot| [26, slot, 0, 0, 0, 0, 0];
    let resume = |slot| [27, slot, 0, 0, 0, 0, 0];
    let configure = |slot, rip, rsp, ipc| [24, slot, rip, rsp, ipc, data, 0];
    let cases: [(CallRegs, Returned); 34] = [
        ([16, 1, 3, 3, 1, 0, 0], e(Error::InvalidArgument)),
        ([16, 1, 3, 1, 0, 0, 0], e(Error::SlotOccupied)),
        ([16, 1, 3, 3, 0, 0, 0], ok),
        (
            [6, 3, 0, 0, 0, 0, 0],
            (Error::Ok, [3, all | IDENTIFY_ORIGINAL, 0, 0]),
        ),
        // Created, and not configured.
        (start(3), e(Error::InvalidState)),
        (suspend(3), e(Error::InvalidState)),
        (resume(3), e(Error::InvalidState)),
        (configure(3, COUNTER, sp, 8), e(Error::InvalidArgument)),
        (
            configure(3, u64::MAX << 47, sp, 0),
            e(Error::InvalidAddress),
        ),
        (configure(3, COUNTER, 1 << 47, 0), e(Error::InvalidAddress)),
        (configure(3, 0, sp, 0), e(Error::InvalidAddress)),
        (configure(3, COUNTER, sp, USER_DATA), ok),
        // Slots without a thread, and a copy without CONTROL.
        (start(1), e(Error::WrongType)),
        (start(5), e(Error::EmptySlot)),
        (start(32), e(Error::InvalidSlot)),
        ([1, 3, 0, 4, copy, 0, 0], ok),
        (start(4), e(Error::InsufficientRights)),
        // The caller's own priority is 100.
        ([28, 3, 101, 0, 0, 0, 0], e(Error::InsufficientRights)),
        ([28, 3, 256, 0, 0, 0, 0], e(Error::InvalidArgument)),
        ([28, 3, 99, 0, 0, 0, 0], ok),
        ([28, 3, 100, 0, 0, 0, 0], ok),
        // Started.
        (start(3), ok),
        ([29, 0, 0, 0, 0, 0, 0], ok),
        (start(3), e(Error::InvalidState)),
        (resume(3), e(Error::InvalidState)),
        (configure(3, COUNTER, sp, 0), e(Error::InvalidState)),
        (suspend(3), ok),
        (suspend(3), e(Error::InvalidState)),
        (configure(3, COUNTER, sp, 0), ok),
        (resume(3), ok),
        ([29, 0, 0, 0, 0, 0, 0], ok),
        // Destroyed while it runs, and its copy with it.
        ([4, 3, 0, 0, 0, 0, 0], ok),
        (suspend(3), e(Error::EmptySlot)),
        (suspend(4), e(Error::EmptySlot)),
    ];
    let result = scheduled(|| {
        let calls = cases.map(|c| c.0);
        let got = user_calls_with(info, &calls, &mut |p| adopt_with_self(p).map(|_| ()))?;
        check_calls(&cases, &got)
    });
    clear_test_slots();
    result
}

/// A thread runs exactly while it is started and not suspended, starts again
/// where it is configured to, and a fault names the thread and stops them all.
fn caps_thread_control(info: &BootInfo<'_>) -> Result<(), &'static str> {
    scheduled(|| {
        let threads = sched::threads();
        let (p, data) = user_process(&[])?;
        let count = |n: u64| read_frame(info, data, 32 * n);
        // Counts in its own part of the data page, on its own part of the
        // stack page.
        let at = |program: u64, n: u64| process::UserEntry {
            rip: USER_CODE + program * 128,
            rsp: USER_STACK + 256 * (n + 1) - 8,
            rdi: USER_DATA + 256 * n,
        };
        let new = || process::Thread::new(&p, "user", 100).map_err(|_| "no thread");
        let failed = |_| "a thread call failed";
        let (a, b, c) = (new()?, new()?, new()?);
        a.configure(at(20, 0), 0).map_err(failed)?;
        b.configure(at(20, 1), 0).map_err(failed)?;
        c.configure(at(14, 2), 0).map_err(failed)?;
        a.start().map_err(failed)?;
        b.start().map_err(failed)?;
        sched::sleep_ns(60 * MS);
        check(count(0) > 0 && count(1) > 0, "a thread did not run")?;

        a.suspend().map_err(failed)?;
        let before = [count(0), count(1)];
        sched::sleep_ns(60 * MS);
        check(count(0) == before[0], "ran while suspended")?;
        check(count(1) > before[1], "the other thread stopped too")?;
        a.resume().map_err(failed)?;
        sched::sleep_ns(60 * MS);
        check(count(0) > before[0], "did not go on after the resume")?;

        a.suspend().map_err(failed)?;
        a.configure(at(20, 3), 0).map_err(failed)?;
        let before = count(0);
        a.resume().map_err(failed)?;
        sched::sleep_ns(60 * MS);
        check(count(0) == before, "went on where it was")?;
        check(count(3) > 0, "did not start where it was configured to")?;

        // One of the two is suspended when the third faults.
        a.suspend().map_err(failed)?;
        c.start().map_err(failed)?;
        let process::End::Fault(r) = p.wait() else {
            return Err("no fault report");
        };
        kprintln!("fzkml-caps: vector {} in thread {}", r[1], r[5]);
        check(r[1] == 6 && r[5] == 2, "wrong thread in the report")?;
        let before = [count(1), count(3)];
        sched::sleep_ns(60 * MS);
        check([count(1), count(3)] == before, "ran on after the fault")?;
        check(a.resume().is_err(), "resumed in a faulted process")?;
        for t in [a, b, c] {
            t.end();
        }
        sched::sleep_ns(20 * MS);
        sched::reclaim();
        check(sched::threads() == threads, "threads left")
    })
}

/// When a kill returns, every thread the process had is gone, whatever it was
/// doing.
fn caps_kill_ends_threads(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let result = scheduled(|| {
        sched::reclaim();
        let threads = sched::threads();
        let (p, _) = user_process(&[])?;
        adopt_with_self(&p)?;
        let mut made = Vec::new();
        for i in 0..3u64 {
            let t = process::Thread::new(&p, "user", 100).map_err(|_| "no thread")?;
            let (payload, slot) = (
                caps::Payload::Thread(Arc::clone(&t)),
                TEST_SLOT + 2 + i as u32,
            );
            caps::with(|c| c.create(KERNEL, TEST_SLOT, ObjectType::Thread, slot, 0, payload))
                .map_err(|_| "no thread object")?;
            let entry = process::UserEntry {
                rip: COUNTER,
                rsp: USER_STACK + 256 * (i + 1) - 8,
                rdi: USER_DATA + 256 * i,
            };
            t.configure(entry, 0).map_err(|_| "not configured")?;
            made.push(t);
        }
        // One runs, one is suspended, and one was never started.
        for t in &made[..2] {
            t.start().map_err(|_| "not started")?;
        }
        sched::sleep_ns(30 * MS);
        made[1].suspend().map_err(|_| "not suspended")?;
        sched::sleep_ns(30 * MS);
        check(sched::threads() == threads + 3, "a thread ended early")?;
        p.kill();
        let left = sched::threads() - threads;
        kprintln!("fzkml-caps: {left} of 3 threads left when the kill returned");
        check(left == 0, "a thread outlived the kill")
    });
    clear_test_slots();
    result
}

/// With no room for another thread, creating one fails and changes nothing.
fn caps_thread_table_full(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::Error;
    let cases: [(CallRegs, Returned); 2] = [
        ([16, 1, 3, 3, 0, 0, 0], (Error::QuotaExceeded, [0; 4])),
        ([6, 3, 0, 0, 0, 0, 0], (Error::EmptySlot, [0; 4])),
    ];
    let result = scheduled(|| {
        let mut others = Vec::new();
        let got = user_calls_with(info, &cases.map(|c| c.0), &mut |p| {
            adopt_with_self(p)?;
            let (other, _) = user_process(&[])?;
            while let Ok(t) = process::Thread::new(&other, "user", 1) {
                others.push(t);
            }
            // Room for the caller's own.
            others.pop().ok_or("no thread at all")?.end();
            Ok(())
        });
        kprintln!("ktest: {} more threads filled the table", others.len());
        for t in &others {
            t.end();
        }
        check(others.len() > 200, "full too early")?;
        check_calls(&cases, &got?)
    });
    clear_test_slots();
    result
}

// --- KOS-306: IPC -----------------------------------------------------------

/// The IPC buffer of the threads the tests start, one page above the data.
const USER_BUFFER: u64 = USER_DATA + PAGE_SIZE;

/// A process with an IPC buffer, and what its frames are.
struct Peer {
    process: Arc<process::Process>,
    id: fzkml_cap::ObjId,
    data: u64,
    buffer: u64,
}

/// Map an IPC buffer with these contents into the process whose original is in
/// the kernel's `slot`. Its region is in `slot + 8`. Returns its frame.
#[allow(unsafe_code)]
fn ipc_buffer(slot: u32, contents: &[u8]) -> Result<u64, &'static str> {
    let region = slot + 8;
    // A test before may have left one.
    let _ = caps::delete_kernel_slot(region);
    let frame = caps::create_kernel_region(region, 1).map_err(|_| "no region")?;
    // SAFETY: the region is new, and nothing maps it yet.
    unsafe { frames::fill(frame, contents) };
    let a = [slot + 1, region, USER_BUFFER as u32, 0, 1, 3].map(u64::from);
    caps::call_as(KERNEL, fzkml_abi::Syscall::AsMap, &a).map_err(|_| "no IPC buffer")?;
    Ok(frame)
}

/// A process with a table, charged to the kernel, with its original in `slot`,
/// a copy of the endpoint in the kernel's slot `TEST_SLOT + 4` in its slot 1,
/// and `word` in the fourth word of its data.
fn ipc_peer(slot: u32, rights: u32, word: u64) -> Result<Peer, &'static str> {
    let mut page = [0; 32];
    page[24..].copy_from_slice(&word.to_le_bytes());
    ipc_peer_with(slot, rights, &page, &[])
}

/// [`ipc_peer`], with these contents of its data page and IPC buffer.
fn ipc_peer_with(
    slot: u32,
    rights: u32,
    page: &[u8],
    message: &[u8],
) -> Result<Peer, &'static str> {
    let (process, data) = user_process(page)?;
    let id = caps::adopt(&process, slot, TEST_PROCESS).map_err(|_| "not adopted")?;
    let buffer = ipc_buffer(slot, message)?;
    caps::with(|c| c.grant(TEST_SLOT + 4, (id, 1), rights)).map_err(|_| "not granted")?;
    Ok(Peer {
        process,
        id,
        data,
        buffer,
    })
}

impl Peer {
    /// Start program `n` in a new thread with the IPC buffer.
    fn run(&self, n: u64) -> Result<Arc<process::Thread>, &'static str> {
        let t = process::Thread::new(&self.process, "user", 100).map_err(|_| "no thread")?;
        let entry = process::UserEntry {
            rip: USER_CODE + n * 128,
            rsp: USER_STACK + PAGE_SIZE - 8,
            rdi: USER_DATA,
        };
        t.configure(entry, USER_BUFFER)
            .and_then(|()| t.start())
            .map_err(|_| "not started")?;
        Ok(t)
    }
}

/// `n` calls with timeouts, transfers and notifications in one process, and
/// the last message it received.
fn ipc_calls_from_ring3(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::Error;
    const MS5: u64 = 5 * MS;
    let e = |e: Error| (e, [0; 4]);
    let ok = e(Error::Ok);
    let bit = |r: Right| u64::from(r.bit());
    let cases: [(CallRegs, Returned); 26] = [
        ([16, 1, 4, 3, 0, 0, 0], ok),
        ([16, 1, 5, 4, 0, 0, 0], ok),
        // Nobody is there: at once, and after a while.
        ([40, 3, 0, 0, 0, 0, 0], e(Error::WouldBlock)),
        ([41, 3, 0, 0, 0, 0, 0], e(Error::WouldBlock)),
        ([42, 3, 0, 0, 0, 0, 0], e(Error::WouldBlock)),
        ([44, 3, 0, 0, 0, 0, 0], e(Error::WouldBlock)),
        ([40, 3, MS5, 0, 0, 0, 0], e(Error::Timeout)),
        ([41, 3, MS5, 0, 0, 0, 0], e(Error::Timeout)),
        ([42, 3, MS5, 0, 0, 0, 0], e(Error::Timeout)),
        ([43, 0, 0, 0, 0, 0, 0], e(Error::NoReplyPending)),
        // Rights and types.
        ([1, 3, 0, 5, bit(Right::Receive), 0, 0], ok),
        ([40, 5, 0, 0, 0, 0, 0], e(Error::InsufficientRights)),
        ([42, 4, 0, 0, 0, 0, 0], e(Error::WrongType)),
        ([48, 3, 0, 0, 0, 0, 0], e(Error::WrongType)),
        ([40, 9, 0, 0, 0, 0, 0], e(Error::EmptySlot)),
        // Notifications: joined, cleared, and waited for.
        ([50, 4, 0, 0, 0, 0, 0], ok),
        ([49, 4, 0, 0, 0, 0, 0], e(Error::WouldBlock)),
        ([49, 4, MS5, 0, 0, 0, 0], e(Error::Timeout)),
        ([2, 4, 0, 6, bit(Right::Send), 6, 0], ok),
        ([48, 6, 0, 0, 0, 0, 0], ok),
        ([48, 4, 0, 0, 0, 0, 0], ok),
        ([50, 4, 0, 0, 0, 0, 0], (Error::Ok, [7, 0, 0, 0])),
        ([48, 6, 0, 0, 0, 0, 0], ok),
        ([49, 4, u64::MAX, 0, 0, 0, 0], (Error::Ok, [6, 0, 0, 0])),
        ([49, 6, 0, 0, 0, 0, 0], e(Error::InsufficientRights)),
        ([50, 4, 0, 0, 0, 0, 0], ok),
    ];
    let result = scheduled(|| {
        let calls = cases.map(|c| c.0);
        let got = user_calls_ipc(info, &calls, &mut |p| adopt_with_self(p).map(|_| ()), None)?;
        check_calls(&cases, &got)?;
        clear_test_slots();
        // The same without an IPC buffer.
        let got = user_calls_with(info, &[calls[0], calls[2], calls[4]], &mut |p| {
            adopt_with_self(p).map(|_| ())
        })?;
        let want = [Error::Ok, Error::InvalidAddress, Error::InvalidAddress];
        check(
            got.iter().zip(want).all(|(g, e)| g[0] == e.code()),
            "IPC without a buffer",
        )
    });
    clear_test_slots();
    result
}

/// The FAULT and EXIT reports of a child arrive on its fault endpoint.
fn ipc_reports(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::{MSG_FLAG_KERNEL, ReportLabel};
    // An endpoint, a badged copy, a child that reports to that, and a thread
    // in the child, where nothing is mapped.
    const RIP: u64 = 0x40_0000;
    let setup: [CallRegs; 7] = [
        [16, 1, 4, 3, 0, 0, 0],
        [2, 3, 0, 4, 1 << 3 | 1 << 6, 77, 0],
        [17, 1, 4, 7, 8, 1 << 17, 16],
        [16, 7, 3, 9, 0, 0, 0],
        [24, 9, RIP, USER_STACK, 0, 0, 0],
        [25, 9, 0, 0, 0, 0, 0],
        [42, 3, u64::MAX, 0, 0, 0, 0],
    ];
    let again = [42, 3, u64::MAX, 0, 0, 0, 0];
    let fault: &[u64] = &[1, 14, 0x14, RIP, RIP, 0];
    // What more the parent does, and the last report it gets.
    let cases: [(&str, &[CallRegs], ReportLabel, &[u64]); 4] = [
        ("fault", &[], ReportLabel::Fault, fault),
        (
            "killed",
            &[[18, 7, 0, 0, 0, 0, 0], again],
            ReportLabel::Exit,
            &[2, 0],
        ),
        (
            "destroyed",
            &[[4, 7, 0, 0, 0, 0, 0], again],
            ReportLabel::Exit,
            &[3, 0],
        ),
        // The report of the kill is not replaced by the destruction.
        (
            "killed and destroyed",
            &[[18, 7, 0, 0, 0, 0, 0], [4, 7, 0, 0, 0, 0, 0], again],
            ReportLabel::Exit,
            &[2, 0],
        ),
    ];
    let result = scheduled(|| {
        for (name, more, label, words) in cases {
            let mut calls = setup.to_vec();
            calls.extend_from_slice(more);
            let mut head = Vec::new();
            let got = user_calls_ipc(
                info,
                &calls,
                &mut |p| adopt_with_self(p).map(|_| ()),
                Some(&mut head),
            )?;
            if let Some(i) = got.iter().position(|g| g[0] != 0) {
                kprintln!("ktest: {name}: call {i} gave {:x?}", got[i]);
                return Err("a call failed");
            }
            clear_test_slots();
            kprintln!(
                "fzkml-ipc: {name}: label {} words {:x?}",
                head[0],
                &head[32..38]
            );
            check(head[0] == label as u64, "wrong label")?;
            check(head[1] == words.len() as u64, "wrong counts")?;
            check(head[8] == 77, "wrong badge")?;
            check(head[9] == u64::from(MSG_FLAG_KERNEL), "wrong flags")?;
            check(&head[32..32 + words.len()] == words, "wrong words")?;
        }
        Ok(())
    });
    clear_test_slots();
    result
}

/// A client is woken with the right error, whatever ends its wait.
fn ipc_wakeups(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::Error;
    let ep = ObjectType::Endpoint.defined_rights();
    let run = |name: &str,
               received: bool,
               end: &dyn Fn(&Peer, &Peer, &process::Thread) -> Result<(), &'static str>,
               want: Error|
     -> Result<(), &'static str> {
        caps::create_kernel_queue(ObjectType::Endpoint, TEST_SLOT + 4)
            .map_err(|_| "no endpoint")?;
        let server = ipc_peer(TEST_SLOT, ep, 0)?;
        let client = ipc_peer(TEST_SLOT + 2, ep, 1)?;
        let mut threads = Vec::new();
        if received {
            threads.push(server.run(30)?);
        }
        let t = client.run(28)?;
        sched::sleep_ns(20 * MS);
        check(
            read_frame(info, server.data, 0) == u64::from(received),
            "the server did not receive the call",
        )?;
        check(
            client.process.state() == fzkml_abi::ProcessState::Running,
            "the client did not wait",
        )?;
        let start = clock::now_ns();
        end(&server, &client, &t)?;
        let process::End::Fault(r) = client.process.wait() else {
            return Err("the client ended early");
        };
        let took = clock::now_ns() - start;
        let status = read_frame(info, client.data, 1);
        kprintln!("fzkml-ipc: {name}: the client's call returned {status} in {took} ns");
        threads.push(t);
        for t in &threads {
            t.end();
        }
        server.process.kill();
        client.process.kill();
        clear_test_slots();
        check(r[1] == 6 && status == want.code(), "wrong error")
    };
    let failed = |_| "refused";
    let result = scheduled(|| {
        let kill = |s: &Peer, _: &Peer, _: &process::Thread| {
            s.process.kill();
            Ok(())
        };
        run("server killed", true, &kill, Error::ObjectDestroyed)?;
        let revoke = |_: &Peer, _: &Peer, _: &process::Thread| {
            caps::revoke_kernel_slot(TEST_SLOT + 4).map_err(failed)
        };
        run("capability revoked", false, &revoke, Error::Revoked)?;
        let destroy = |_: &Peer, _: &Peer, _: &process::Thread| {
            caps::delete_kernel_slot(TEST_SLOT + 4).map_err(failed)
        };
        run(
            "endpoint destroyed",
            false,
            &destroy,
            Error::ObjectDestroyed,
        )?;
        // `caps` cancels the wait of a thread it suspends.
        let suspend = |_: &Peer, c: &Peer, t: &process::Thread| {
            caps::suspend(t).map_err(failed)?;
            sched::sleep_ns(20 * MS);
            let s = c.process.state();
            check(
                s == fzkml_abi::ProcessState::Running,
                "went on while suspended",
            )?;
            t.resume().map_err(failed)
        };
        run("suspended while queued", false, &suspend, Error::Cancelled)?;
        run("suspended while served", true, &suspend, Error::Cancelled)
    });
    clear_test_slots();
    result
}

/// A shorter [`ipc_million_messages`] for the suite, whose kernel is not
/// optimised.
fn ipc_round_trips(info: &BootInfo<'_>) -> Result<(), &'static str> {
    ipc_exchange(info, 10_000)
}

/// KOS-306's acceptance test: two processes exchange a million messages each
/// way without losing one, and the latencies are recorded.
fn ipc_million_messages(info: &BootInfo<'_>) -> Result<(), &'static str> {
    ipc_exchange(info, 1_000_000)
}

/// Make `calls` calls, each a message there and one back.
fn ipc_exchange(info: &BootInfo<'_>, calls: u64) -> Result<(), &'static str> {
    let ep = ObjectType::Endpoint.defined_rights();
    let result = scheduled(|| {
        caps::create_kernel_queue(ObjectType::Endpoint, TEST_SLOT + 4)
            .map_err(|_| "no endpoint")?;
        let server = ipc_peer(TEST_SLOT, ep, 0)?;
        let client = ipc_peer(TEST_SLOT + 2, ep, calls)?;
        let start = clock::now_ns();
        let threads = [server.run(27)?, client.run(28)?];
        client.process.wait();
        let took = clock::now_ns() - start;
        let (made, status) = (
            read_frame(info, client.data, 0),
            read_frame(info, client.data, 1),
        );
        let served = read_frame(info, server.data, 0);
        kprintln!(
            "fzkml-ipc: {made} calls answered, {served} served, last status {status}, {} ns each",
            took / calls
        );
        check(made == calls && status == 0, "a call failed")?;
        check(served == calls, "a message was lost or doubled")?;
        check(read_frame(info, client.buffer, 32) == calls, "wrong answer")?;
        ipc_latency(info, client.data);
        for t in &threads {
            t.end();
        }
        check(caps::with(|c| c.exists(server.id)), "the server is gone")?;
        server.process.kill();
        client.process.kill();
        Ok(())
    });
    clear_test_slots();
    result
}

/// Print the latencies program 28 counted: bucket `4 b + q` is for those with
/// `b` as the highest set bit and `q` as the two below it.
fn ipc_latency(info: &BootInfo<'_>, data: u64) {
    let ns = |cycles: u64| cycles.saturating_mul(1_000_000) / (clock::tsc_hz() / 1000).max(1);
    let limit = |i: u64| (5 + i % 4) << (i / 4) >> 2;
    let counts: [u64; 256] = core::array::from_fn(|i| read_frame(info, data, 256 + i as u64));
    let total: u64 = counts.iter().sum();
    let mut seen = 0;
    let mut marks = [
        (500, "p50"),
        (900, "p90"),
        (990, "p99"),
        (999, "p99.9"),
        (1000, "max"),
    ]
    .into_iter()
    .peekable();
    for (i, n) in counts.iter().enumerate().filter(|(_, n)| **n > 0) {
        let below = ns(limit(i as u64));
        kprintln!("fzkml-ipc: latency below {below} ns: {n}");
        seen += n;
        while let Some((_, name)) = marks.next_if(|(m, _)| seen * 1000 >= total * m) {
            kprintln!("fzkml-ipc: {name} below {below} ns");
        }
    }
}

/// What a thread sends is fixed when it makes the call: what another thread
/// writes into its buffer while it waits does not arrive.
fn ipc_message_is_read_at_the_call(info: &BootInfo<'_>) -> Result<(), &'static str> {
    let bytes = |words: &[u64]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };
    let forever = u64::MAX;
    // One word of data, behind the 32 words of the header.
    let mut message = [0; 33];
    (message[0], message[1], message[32]) = (0xAB, 1, 1111);
    let result = scheduled(|| {
        caps::create_kernel_queue(ObjectType::Endpoint, TEST_SLOT + 4)
            .map_err(|_| "no endpoint")?;
        let ep = ObjectType::Endpoint.defined_rights();
        let send = bytes(&[40, 1, forever, 0, 0, 0, 0, 0, forever]);
        let sender = ipc_peer_with(TEST_SLOT, ep, &send, &bytes(&message))?;
        let s = sender.run(21)?;
        sched::sleep_ns(20 * MS);
        check(
            sender.process.state() == fzkml_abi::ProcessState::Running,
            "the sender did not wait",
        )?;
        let page = sender
            .process
            .space()
            .shared_page(USER_BUFFER)
            .ok_or("no buffer")?;
        page.write(0, 0xCD);
        page.write(32, 2222);

        let receive = bytes(&[42, 1, forever, 0, 0, 0, 0, 0, forever]);
        let receiver = ipc_peer_with(TEST_SLOT + 2, ep, &receive, &[])?;
        let r = receiver.run(21)?;
        for p in [&sender, &receiver] {
            p.process.wait();
            check(read_frame(info, p.data, 0) == 0, "a call failed")?;
        }
        let got = [0, 1, 32].map(|i| read_frame(info, receiver.buffer, i));
        kprintln!("fzkml-ipc: changed while it waited; arrived: {got:?}");
        for t in [&s, &r] {
            t.end();
        }
        sender.process.kill();
        receiver.process.kill();
        check(got == [0xAB, 1, 1111], "the later bytes arrived")
    });
    clear_test_slots();
    result
}

/// A capability goes from one process to another with a message, which arrives
/// whole and changes nothing else in the receiver's buffer.
fn ipc_capability_transfer(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::{Error, TRANSFER_COPY, TRANSFER_MOVE};
    let table = |calls: &[CallRegs]| -> Vec<u8> {
        let words = calls.iter().flat_map(|c| c.iter().copied().chain([0]));
        words.chain([u64::MAX]).flat_map(u64::to_le_bytes).collect()
    };
    let bytes = |words: &[u64]| -> Vec<u8> { words.iter().flat_map(|w| w.to_le_bytes()).collect() };
    // Label, counts, four capabilities, two words of offered slots.
    let mut message = [0; 96];
    message[0] = 0xAB;
    message[1] = 64 | 2 << 32;
    message[2] = 1 | u64::from(TRANSFER_COPY) << 32;
    message[3] = 2 | u64::from(TRANSFER_MOVE) << 32;
    for (i, w) in message[32..].iter_mut().enumerate() {
        *w = i as u64 * 3;
    }
    let mut offer = [u64::MAX; 97];
    offer[6] = 5 | 7 << 32;
    let forever = u64::MAX;
    let result = scheduled(|| {
        caps::create_kernel_queue(ObjectType::Endpoint, TEST_SLOT + 4)
            .map_err(|_| "no endpoint")?;
        let ep = ObjectType::Endpoint.defined_rights();
        let identify = |slot| [6, slot, 0, 0, 0, 0, 0];
        let calls = [[42, 1, forever, 0, 0, 0, 0], identify(5), identify(7)];
        let receiver = ipc_peer_with(TEST_SLOT, ep, &table(&calls), &bytes(&offer))?;
        let calls = [[40, 1, forever, 0, 0, 0, 0], identify(1), identify(2)];
        let sender = ipc_peer_with(TEST_SLOT + 2, ep, &table(&calls), &bytes(&message))?;
        // In slot 2, the sender's own process, with CONTROL alone.
        caps::with(|c| c.grant(TEST_SLOT + 2, (sender.id, 2), Right::Control.bit()))
            .map_err(|_| "not granted")?;
        let threads = [receiver.run(21)?, sender.run(21)?];
        for p in [&receiver, &sender] {
            p.process.wait();
        }
        let r = |i| read_frame(info, receiver.data, i);
        let s = |i| read_frame(info, sender.data, i);
        let result =
            |f: &dyn Fn(u64) -> u64, call: u64| [f(8 * call), f(8 * call + 1), f(8 * call + 2)];
        let (endpoint, process) = (ObjectType::Endpoint as u64, ObjectType::Process as u64);
        check(r(0) == 0 && s(0) == 0, "a call failed")?;
        check(
            result(&r, 1) == [0, endpoint, u64::from(ep)]
                && result(&r, 2) == [0, process, u64::from(Right::Control.bit())],
            "the receiver does not hold them",
        )?;
        check(
            result(&s, 1) == [0, endpoint, u64::from(ep)] && s(16) == Error::EmptySlot.code(),
            "copy or move did the other's",
        )?;
        let b = |i| read_frame(info, receiver.buffer, i);
        check(b(0) == 0xAB && b(1) == message[1], "wrong label or counts")?;
        check([b(2), b(3), b(4), b(5)] == [5, 7, 0, 0], "wrong slots")?;
        check(b(6) == offer[6] && b(7) == forever, "the offer changed")?;
        check(b(8) == 0 && b(9) == 0, "wrong badge or flags")?;
        // The reserved words, the data, and what is free for the thread.
        check((10..32).all(|i| b(i) == forever), "reserved words changed")?;
        check((32..96).all(|i| b(i) == message[i as usize]), "wrong data")?;
        check(b(96) == forever, "wrote past the data")?;
        kprintln!("fzkml-ipc: 64 words and 2 capabilities arrived");
        for t in &threads {
            t.end();
        }
        receiver.process.kill();
        sender.process.kill();
        Ok(())
    });
    clear_test_slots();
    result
}

// --- KOS-307: shared memory ------------------------------------------------

/// Where the tests map shared memory; programs 31 to 33 use it.
const USER_SHARED: u64 = 0x80_0000;

/// A process with a table, with its original in the kernel's `slot`, that
/// holds its own address space in slot 2 and, in slot 1, the region in the
/// kernel's slot `TEST_SLOT + 4` with `rights`.
fn shm_peer(slot: u32, rights: u32) -> Result<Peer, &'static str> {
    let (process, data) = user_process(&[])?;
    let id = caps::adopt(&process, slot, TEST_PROCESS).map_err(|_| "not adopted")?;
    let control = Right::Control.bit();
    caps::with(|c| c.grant(TEST_SLOT + 4, (id, 1), rights)).map_err(|_| "region not granted")?;
    caps::with(|c| c.grant(slot + 1, (id, 2), control)).map_err(|_| "space not granted")?;
    Ok(Peer {
        process,
        id,
        data,
        buffer: 0,
    })
}

impl Peer {
    /// `as_map` with what the process holds: page `offset` and on, of the
    /// region in slot 1.
    fn map(&self, virt: u64, offset: u64, pages: u64, access: u32) -> Result<(), fzkml_abi::Error> {
        let a = [2, 1, virt, offset, pages, u64::from(access)];
        caps::call_as(self.id, fzkml_abi::Syscall::AsMap, &a).map(|_| ())
    }

    fn unmap(&self, virt: u64, pages: u64) -> Result<(), fzkml_abi::Error> {
        let a = [2, virt, pages, 0, 0, 0];
        caps::call_as(self.id, fzkml_abi::Syscall::AsUnmap, &a).map(|_| ())
    }

    fn maps(&self, virt: u64) -> bool {
        self.process.space().translate(virt).is_some()
    }

    /// Wait for the process to fault; its vector, error code and CR2.
    fn faulted(&self) -> Result<[u64; 3], &'static str> {
        match self.process.wait() {
            process::End::Fault(r) => Ok([r[1], r[2], r[4]]),
            _ => Err("the process did not fault"),
        }
    }
}

const R: u32 = Right::Read.bit();
const W: u32 = Right::Write.bit();
const X: u32 = Right::Execute.bit();

/// KOS-307's acceptance test: a writer and a reader share a region, the
/// reader's write faults, and after a revocation both mappings fault.
fn shm_shared_and_revoked(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::Error;
    // Page faults: present 1, write 2, user 4.
    let page_fault = |error| [14, error, USER_SHARED];
    let result = scheduled(|| {
        let region = TEST_SLOT + 4;
        let frame = caps::create_kernel_region(region, 1).map_err(|_| "no region")?;
        let writer = shm_peer(TEST_SLOT, R | W)?;
        let reader = shm_peer(TEST_SLOT + 2, R)?;
        let bold = shm_peer(TEST_SLOT + 5, R)?;
        for (p, access) in [(&writer, R | W), (&reader, R), (&bold, R)] {
            p.map(USER_SHARED, 0, 1, access).map_err(|_| "not mapped")?;
        }
        let refused = reader.map(USER_SHARED + PAGE_SIZE, 0, 1, R | W);
        check(
            refused == Err(Error::InsufficientRights),
            "a reader may map it writable",
        )?;
        let threads = [
            start_program(&writer.process, 31)?,
            start_program(&reader.process, 32)?,
            start_program(&bold.process, 32)?,
        ];
        sched::sleep_ns(100 * MS);
        let (wrote, read) = (read_frame(info, frame, 0), read_frame(info, reader.data, 0));
        kprintln!("fzkml-shm: the writer counted to {wrote}, the reader saw {read}");
        check(wrote > 0 && read > 0 && read <= wrote, "nothing was shared")?;

        // The bold one writes, and only that one ends.
        let page = reader_flag(&bold)?;
        page.write(3, 1);
        let r = bold.faulted()?;
        kprintln!("fzkml-shm: the reader's write: {r:x?}");
        check(r == page_fault(7), "wrong fault for the reader's write")?;
        let before = read_frame(info, reader.data, 0);
        sched::sleep_ns(100 * MS);
        check(
            read_frame(info, reader.data, 0) > before,
            "the others stopped",
        )?;

        caps::revoke_kernel_slot(region).map_err(|_| "not revoked")?;
        let last = read_frame(info, frame, 0);
        let (w, r) = (writer.faulted()?, reader.faulted()?);
        kprintln!("fzkml-shm: after revocation: writer {w:x?}, reader {r:x?}");
        check(w == page_fault(6), "wrong fault for the writer")?;
        check(r == page_fault(4), "wrong fault for the reader")?;
        check(
            read_frame(info, frame, 0) == last,
            "written to after the revocation",
        )?;
        check(
            [&writer, &reader, &bold]
                .iter()
                .all(|p| !p.maps(USER_SHARED)),
            "still mapped",
        )?;
        for p in [&writer, &reader, &bold] {
            p.process.kill();
        }
        for t in threads {
            sched::join(t).map_err(|_| "join refused")?;
        }
        Ok(())
    });
    clear_test_slots();
    result
}

/// The data page of a peer, for the test to write to.
#[allow(unsafe_code)]
fn reader_flag(p: &Peer) -> Result<frames::SharedPage, &'static str> {
    check(
        p.process.space().translate(USER_DATA).map(|m| m.phys) == Some(p.data),
        "the data page moved",
    )?;
    // SAFETY: a frame of the process, which `p` keeps.
    Ok(unsafe { frames::SharedPage::new(p.data) })
}

/// A region of `owner`'s own, in its slot 4, mapped by it, and a copy of it in
/// slot 4 of another process. Returns its frame. `slot` and `to` are the
/// kernel's slots with the two processes.
fn shm_lend(slot: u32, owner: &Peer, to: u32) -> Result<u64, &'static str> {
    use fzkml_abi::Syscall;
    caps::with(|c| {
        c.grant(slot, (owner.id, 3), Right::Create.bit())?;
        c.grant(to, (owner.id, 5), Right::Control.bit())
    })
    .map_err(|_| "process not granted")?;
    let call = |call, a: [u64; 6]| {
        caps::call_as(owner.id, call, &a).map_err(|e| {
            kprintln!("ktest: {call:?}: {e:?}");
            "refused"
        })
    };
    call(Syscall::ObjCreate, [3, 6, 4, 1, 0, 0])?;
    let access = u64::from(R | W);
    call(Syscall::AsMap, [2, 4, USER_SHARED, 0, 1, access])?;
    call(Syscall::CapCopy, [4, 5, 4, access, 0, 0])?;
    let m = owner.process.space().translate(USER_SHARED);
    Ok(m.ok_or("not mapped")?.phys)
}

/// How ADR 0008 has a service take a large message: the service owns the
/// buffer, and takes it back from the client before it reads. Then what the
/// rule is for: with a buffer of the client's, the client's end is a fault in
/// the service.
fn shm_service_owns_the_buffer(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::Syscall;
    const SERVICE: u32 = TEST_SLOT;
    const CLIENT: u32 = TEST_SLOT + 2;
    let result = scheduled(|| {
        let failed = |_| "refused";
        // `shm_peer` wants a region to grant; nothing here uses it.
        caps::create_kernel_region(TEST_SLOT + 4, 1).map_err(failed)?;
        let map = |p: &Peer| {
            let a = [2, 4, USER_SHARED, 0, 1, u64::from(R | W)];
            caps::call_as(p.id, Syscall::AsMap, &a).map_err(|_| "not mapped")
        };

        let (service, client) = (shm_peer(SERVICE, R)?, shm_peer(CLIENT, R)?);
        let used = |p: &Peer| caps::with(|c| c.quota(p.id)).map(|(_, used)| used);
        let before = (used(&service), used(&client));
        let frame = shm_lend(SERVICE, &service, CLIENT)?;
        let lent = (used(&service), used(&client));
        map(&client)?;
        kprintln!(
            "fzkml-shm: quota used by service and client: {before:?}, lent {lent:?}, mapped {:?}",
            used(&client)
        );
        // The client pays only for its own page tables, once it maps it.
        check(
            lent.1 == before.1 && lent.0 >= before.0.map(|b| b + PAGE_SIZE),
            "the service does not pay for its buffer",
        )?;
        // The client writes for ever; the service must get a stable view.
        let writer = start_program(&client.process, 31)?;
        sched::sleep_ns(50 * MS);
        check(read_frame(info, frame, 0) > 0, "the client did not write")?;
        caps::call_as(service.id, Syscall::CapRevoke, &[4, 0, 0, 0, 0, 0]).map_err(failed)?;
        let taken = read_frame(info, frame, 0);
        let end = client.faulted()?;
        kprintln!("fzkml-shm: service's buffer: taken back at {taken}, then the client: {end:x?}");
        check(end == [14, 6, USER_SHARED], "wrong fault for the client")?;
        check(
            map(&client).is_err() && !client.maps(USER_SHARED),
            "the client can map it again",
        )?;
        // The service reads what it took, also when the client is gone.
        let reader = start_program(&service.process, 32)?;
        client.process.kill();
        sched::sleep_ns(50 * MS);
        check(
            service.process.state() == fzkml_abi::ProcessState::Running,
            "the client's end reached the service",
        )?;
        check(
            read_frame(info, service.data, 0) == taken && read_frame(info, frame, 0) == taken,
            "changed after it was taken back",
        )?;
        service.process.kill();
        for t in [writer, reader] {
            sched::join(t).map_err(|_| "join refused")?;
        }
        clear_test_slots();

        // The other way round, which the ADR forbids to services.
        caps::create_kernel_region(TEST_SLOT + 4, 1).map_err(failed)?;
        let (service, client) = (shm_peer(SERVICE, R)?, shm_peer(CLIENT, R)?);
        shm_lend(CLIENT, &client, SERVICE)?;
        map(&service)?;
        let reader = start_program(&service.process, 32)?;
        sched::sleep_ns(20 * MS);
        check(
            service.process.state() == fzkml_abi::ProcessState::Running,
            "the service ended early",
        )?;
        client.process.kill();
        let end = service.faulted()?;
        kprintln!("fzkml-shm: client's buffer: the client ends, then the service: {end:x?}");
        check(end == [14, 4, USER_SHARED], "wrong fault for the service")?;
        service.process.kill();
        sched::join(reader).map_err(|_| "join refused")?;
        Ok(())
    });
    clear_test_slots();
    result
}

/// A hole in a mapping needs a record more. Without quota for it, `as_unmap`
/// fails and unmaps nothing; from an end, it needs none and works.
fn shm_unmap_without_quota(_: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::{Error, Syscall};
    const PAGES: u64 = 9;
    let result = scheduled(|| {
        let failed = |_| "refused";
        caps::create_kernel_region(TEST_SLOT + 4, PAGES).map_err(failed)?;
        let p = shm_peer(TEST_SLOT, R | W)?;
        caps::with(|c| c.grant(TEST_SLOT, (p.id, 3), Right::Create.bit())).map_err(failed)?;
        p.map(USER_SHARED, 0, PAGES, R | W).map_err(failed)?;
        // Leave little: pages first, then endpoints.
        let left = || caps::with(|c| c.quota(p.id)).map_or(0, |(all, used)| all - used);
        let region = [3, 6, 4, left() / PAGE_SIZE - 1, 0, 0];
        caps::call_as(p.id, Syscall::ObjCreate, &region).map_err(failed)?;
        let mut slot = 5;
        while caps::call_as(p.id, Syscall::ObjCreate, &[3, 4, slot, 0, 0, 0]).is_ok() {
            slot += 1;
        }
        // An endpoint costs more than a record, so some holes may still fit.
        let there = || -> Vec<bool> {
            let page = |i| p.maps(USER_SHARED + i * PAGE_SIZE);
            (0..PAGES).map(page).collect()
        };
        let mut expect = there();
        let mut refused = false;
        for hole in (1..PAGES - 1).step_by(2) {
            let before = left();
            match p.unmap(USER_SHARED + hole * PAGE_SIZE, 1) {
                Ok(()) => expect[hole as usize] = false,
                Err(Error::QuotaExceeded) => {
                    kprintln!("fzkml-shm: {before} bytes of quota left: no hole at page {hole}");
                    check(left() == before, "the refusal cost something")?;
                    refused = true;
                    break;
                }
                Err(_) => return Err("another error"),
            }
        }
        check(refused, "never refused")?;
        check(there() == expect, "the refusal unmapped something")?;
        let last = PAGES as usize - 1;
        p.unmap(USER_SHARED + (PAGES - 1) * PAGE_SIZE, 1)
            .map_err(|_| "refused from the end")?;
        expect[last] = false;
        check(there() == expect, "wrong pages left")?;
        p.process.kill();
        Ok(())
    });
    clear_test_slots();
    result
}

/// `obj_create`, `as_map` and `as_unmap` from ring 3, with what each refuses.
fn shm_calls_from_ring3(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::Error;
    const A: u64 = USER_SHARED;
    const TOP: u64 = 0x7FFF_FFFF_F000;
    let e = |e: Error| (e, [0; 4]);
    let ok = e(Error::Ok);
    let (r, w, x) = (u64::from(R), u64::from(W), u64::from(X));
    let copy = u64::from(Right::Copy.bit());
    let map = |region, virt, offset, n, access| [32, 2, region, virt, offset, n, access];
    // Slot 1 is the process, 2 its address space.
    let cases: [(CallRegs, Returned); 32] = [
        ([16, 1, 6, 3, 0, 0, 0], e(Error::InvalidArgument)),
        ([16, 1, 6, 3, 1 << 40, 0, 0], e(Error::QuotaExceeded)),
        ([16, 1, 6, 3, u64::MAX, 0, 0], e(Error::QuotaExceeded)),
        ([16, 1, 6, 3, 4, 0, 0], ok),
        (
            [6, 3, 0, 0, 0, 0, 0],
            (Error::Ok, [6, 0x47 | 1 << 32, 0, 4]),
        ),
        // Pages 1 and 2 of it, without WRITE and EXECUTE.
        ([2, 3, 0, 4, r | copy, 1, 2], ok),
        (map(9, A, 0, 1, r), e(Error::EmptySlot)),
        (map(1, A, 0, 1, r), e(Error::WrongType)),
        ([32, 3, 3, A, 0, 1, r], e(Error::WrongType)),
        (map(4, A, 0, 1, r | w), e(Error::InsufficientRights)),
        (map(4, A, 0, 1, r | x), e(Error::InsufficientRights)),
        (map(4, A, 0, 3, r), e(Error::WindowNotSubset)),
        (map(4, A, 1, u64::MAX, r), e(Error::WindowNotSubset)),
        (map(4, A, 0, 0, r), e(Error::WindowNotSubset)),
        (map(3, A, 0, 1, r | w | x), e(Error::InvalidArgument)),
        (map(3, A, 0, 1, w), e(Error::InvalidArgument)),
        (map(3, A, 0, 1, 0), e(Error::InvalidArgument)),
        (map(3, A, 0, 1, r | 8), e(Error::InvalidArgument)),
        (map(3, A + 8, 0, 1, r), e(Error::InvalidArgument)),
        (map(3, 0, 0, 1, r), e(Error::InvalidArgument)),
        (map(3, TOP - 4096, 0, 2, r), e(Error::InvalidArgument)),
        (
            map(3, 0xFFFF_8000_0000_0000, 0, 1, r),
            e(Error::InvalidArgument),
        ),
        (map(3, USER_DATA - 4096, 0, 2, r), e(Error::AlreadyMapped)),
        (map(3, TOP - 4096, 0, 1, r | w), ok),
        (map(4, A, 0, 2, r), ok),
        (map(3, A + 4096, 0, 1, r), e(Error::AlreadyMapped)),
        ([33, 2, A, 0, 0, 0, 0], e(Error::InvalidArgument)),
        ([33, 2, A + 1, 1, 0, 0, 0], e(Error::InvalidArgument)),
        ([33, 2, A, u64::MAX, 0, 0, 0], e(Error::InvalidArgument)),
        // Nothing, and then what is there, in one range.
        ([33, 2, A + 0x10_0000, 512, 0, 0, 0], ok),
        ([33, 2, A, 0x4000_0000, 0, 0, 0], ok),
        (map(3, A, 0, 4, r | x), ok),
    ];
    let result = scheduled(|| {
        let got = user_calls_with(info, &cases.map(|c| c.0), &mut |p| {
            let id = adopt_with_self(p)?;
            let control = Right::Control.bit();
            caps::with(|c| c.grant(TEST_SLOT + 1, (id, 2), control)).map_err(|_| "not granted")
        })?;
        check_calls(&cases, &got)
    });
    clear_test_slots();
    result
}

/// What is unmapped goes, and nothing else; the rest still goes with the
/// capability it was mapped through, wherever that has moved.
fn shm_partial_unmap(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::Error;
    const A: u64 = USER_SHARED;
    let result = scheduled(|| {
        let region = TEST_SLOT + 4;
        caps::create_kernel_region(region, 8).map_err(|_| "no region")?;
        let p = shm_peer(TEST_SLOT, R | X)?;
        let q = shm_peer(TEST_SLOT + 2, R)?;
        let used = || caps::with(|c| c.quota(p.id)).map(|q| q.1).unwrap_or(0);
        let start = used();
        let failed = |_| "refused";
        p.map(A, 0, 8, R).map_err(failed)?;
        q.map(A, 0, 8, R).map_err(failed)?;
        // One page table and one record.
        check(used() == start + PAGE_SIZE + 64, "wrong charge")?;
        let frames: [_; 8] =
            core::array::from_fn(|i| p.process.space().translate(A + i as u64 * PAGE_SIZE));
        p.unmap(A + 3 * PAGE_SIZE, 2).map_err(failed)?;
        check(used() == start + PAGE_SIZE + 128, "a hole needs a record")?;
        let there =
            |p: &Peer| -> [bool; 8] { core::array::from_fn(|i| p.maps(A + i as u64 * PAGE_SIZE)) };
        let hole = [true, true, true, false, false, true, true, true];
        check(there(&p) == hole, "wrong pages went")?;
        check(there(&q) == [true; 8], "another process lost pages")?;
        // The hole takes another page of the region.
        p.map(A + 3 * PAGE_SIZE, 6, 1, R | X).map_err(failed)?;
        let m = p.process.space().translate(A + 3 * PAGE_SIZE);
        check(
            m.zip(frames[6]).is_some_and(|(a, b)| a.phys == b.phys),
            "the wrong frame",
        )?;

        // Moved, the capability still is the one they were mapped through.
        caps::with(|c| c.move_to(p.id, 1, 0, 7)).map_err(failed)?;
        check(there(&p)[0], "a move unmapped it")?;
        caps::call_as(p.id, fzkml_abi::Syscall::CapDelete, &[7, 0, 0, 0, 0, 0]).map_err(failed)?;
        check(there(&p) == [false; 8], "deleted, but still mapped")?;
        check(there(&q) == [true; 8], "a sibling's mapping went")?;
        check(p.map(A, 0, 1, R) == Err(Error::EmptySlot), "still usable")?;
        // The records are used again.
        caps::with(|c| c.grant(region, (p.id, 1), R)).map_err(failed)?;
        p.map(A, 0, 1, R).map_err(failed)?;
        check(
            used() == start + PAGE_SIZE + 128 + 64,
            "wrong charge at the end",
        )?;

        // Through a window, page 0 is the first in the window.
        let window = fzkml_cap::Refine::Window(5, 2);
        let rights = R | Right::Copy.bit();
        caps::with(|c| c.copy(KERNEL, region, 0, TEST_SLOT + 5, rights, window)).map_err(failed)?;
        caps::with(|c| c.grant(TEST_SLOT + 5, (p.id, 8), R)).map_err(failed)?;
        let a = [2, 8, A + PAGE_SIZE, 1, 1, u64::from(R)];
        caps::call_as(p.id, fzkml_abi::Syscall::AsMap, &a).map_err(failed)?;
        let m = p.process.space().translate(A + PAGE_SIZE);
        check(
            m.zip(frames[6]).is_some_and(|(a, b)| a.phys == b.phys),
            "the wrong frame through a window",
        )?;

        // A thread that unmaps what it has just used cannot use it any more.
        let t = start_program(&p.process, 34)?;
        let r = p.faulted()?;
        sched::join(t).map_err(|_| "join refused")?;
        check(read_frame(info, p.data, 0) == 1, "as_unmap failed")?;
        check(r == [14, 4, A], "used after it was unmapped")?;

        // Pages that are not a region's belong to the address space, and are
        // no IPC buffer.
        let own = q.process.space();
        check(own.can_write(USER_DATA, 4096), "no data page")?;
        check(
            own.shared_page(USER_DATA).is_none(),
            "an IPC buffer of its own",
        )?;
        let t = start_program(&q.process, 33)?;
        q.faulted()?;
        sched::join(t).map_err(|_| "join refused")?;
        let free = frames::stats().free_frames;
        q.unmap(USER_DATA, 1).map_err(failed)?;
        check(frames::stats().free_frames == free + 1, "not freed")?;
        check(read_frame(info, q.data, 3) == 0, "not erased")?;
        for p in [&p, &q] {
            p.process.kill();
        }
        Ok(())
    });
    clear_test_slots();
    result
}

/// Regions of many sizes, destroyed while mapped, by their owner's end too,
/// leave no frame behind and nothing in the frames.
fn shm_memory_comes_back(info: &BootInfo<'_>) -> Result<(), &'static str> {
    use fzkml_abi::Error;
    const A: u64 = USER_SHARED;
    let result = scheduled(|| {
        let round = |pages: u64| -> Result<(), &'static str> {
            let slot = TEST_SLOT + 4;
            let failed = |_| "refused";
            let first = caps::create_kernel_region(slot, pages).map_err(failed)?;
            let quota = NewProcess {
                quota: 16 << 20,
                slots: 32,
            };
            // Code in shared memory: `mov eax, 7; ret`.
            #[allow(unsafe_code)]
            // SAFETY: the region is new, and nothing maps it yet.
            unsafe {
                frames::fill(first, &[0xB8, 7, 0, 0, 0, 0xC3]);
            }
            let (process, data) = user_process(&[])?;
            let id = caps::adopt(&process, TEST_SLOT, quota).map_err(failed)?;
            caps::with(|c| {
                c.grant(slot, (id, 1), R | X)?;
                c.grant(TEST_SLOT + 1, (id, 2), Right::Control.bit())?;
                c.grant(TEST_SLOT, (id, 3), Right::Create.bit())
            })
            .map_err(failed)?;
            let p = Peer {
                process,
                id,
                data,
                buffer: 0,
            };
            p.map(A, 0, pages, R | X).map_err(failed)?;
            let t = start_program(&p.process, 33)?;
            p.faulted()?;
            sched::join(t).map_err(|_| "join refused")?;
            check(read_frame(info, p.data, 0) == 7, "shared code did not run")?;
            // One of its own, which it pays for, mapped far away.
            let own = [3, 6, 4, pages, 0, 0];
            caps::call_as(id, fzkml_abi::Syscall::ObjCreate, &own).map_err(failed)?;
            let far = [2, 4, 5 << 39, 0, pages, u64::from(R | W)];
            caps::call_as(id, fzkml_abi::Syscall::AsMap, &far).map_err(failed)?;
            let m = p.process.space().translate(5 << 39).ok_or("not mapped")?;
            check(
                (0..512).all(|w| read_frame(info, m.phys, w) == 0),
                "not zeroed",
            )?;
            #[allow(unsafe_code)]
            // SAFETY: a frame of the region, which only this test uses.
            unsafe {
                frames::SharedPage::new(m.phys).write(5, 0x5EC2E7);
            }
            // The first is destroyed while mapped, the second with its owner.
            caps::delete_kernel_slot(slot).map_err(failed)?;
            check(!p.maps(A) && p.maps(5 << 39), "wrong pages went")?;
            p.process.kill();
            check(!p.maps(5 << 39), "mapped in a dead process")?;
            check(read_frame(info, m.phys, 5) != 0x5EC2E7, "not erased")?;
            check(
                p.map(A, 0, 1, R) == Err(Error::InvalidArgument),
                "a dead caller",
            )
        };
        // The first round grows the tables of the kernel.
        round(1)?;
        clear_test_slots();
        sched::reclaim();
        let free = frames::stats().free_frames;
        for pages in [1, 2, 3, 511, 1500] {
            round(pages)?;
            clear_test_slots();
            sched::reclaim();
            let now = frames::stats().free_frames;
            if now != free {
                kprintln!("ktest: {pages} pages: {free} free frames before, {now} after");
                return Err("memory leaked");
            }
        }
        Ok(())
    });
    clear_test_slots();
    result
}

/// A thread whose IPC buffer is unmapped while it waits gets an error, and its
/// partner goes on waiting (ADR 0008).
fn ipc_buffer_revoked_while(received: bool) -> Result<(u64, bool), &'static str> {
    let ep = ObjectType::Endpoint.defined_rights();
    caps::create_kernel_queue(ObjectType::Endpoint, TEST_SLOT + 4).map_err(|_| "no endpoint")?;
    let waiter = ipc_peer(TEST_SLOT, ep, 0)?;
    let other = ipc_peer(TEST_SLOT + 2, ep, 1)?;
    // 30 receives; 28 calls.
    let (first, second) = if received { (30, 28) } else { (28, 30) };
    let a = waiter.run(first)?;
    sched::sleep_ns(20 * MS);
    caps::delete_kernel_slot(TEST_SLOT + 8).map_err(|_| "no region")?;
    let b = other.run(second)?;
    sched::sleep_ns(50 * MS);
    let status = reader_flag(&waiter)?.read(1);
    let waits = other.process.state() == fzkml_abi::ProcessState::Running
        && reader_flag(&other)?.read(0) == 0;
    for t in [a, b] {
        t.end();
    }
    waiter.process.kill();
    other.process.kill();
    clear_test_slots();
    Ok((status, waits))
}

fn shm_ipc_buffer_revoked(_: &BootInfo<'_>) -> Result<(), &'static str> {
    let result = scheduled(|| {
        for received in [true, false] {
            let (status, waits) = ipc_buffer_revoked_while(received)?;
            kprintln!("fzkml-shm: IPC buffer gone while waiting: {status}, partner waits: {waits}");
            check(
                status == fzkml_abi::Error::InvalidAddress.code(),
                "wrong error",
            )?;
            check(waits, "the partner did not go on waiting")?;
        }
        Ok(())
    });
    clear_test_slots();
    result
}
