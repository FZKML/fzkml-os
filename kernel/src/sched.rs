//! Kernel threads (KOS-209): context switching, preemption, sleep and wake.
//!
//! `fzkml-sched` decides who runs, by ADR 0002's policy: fixed priority with
//! round robin. It is host-tested and has no `unsafe` code. This module gives
//! it what only the kernel can: stacks, the switch itself, the clock and the
//! timer interrupt.
//!
//! - **One way to switch.** Every switch goes through [`switch`], with
//!   interrupts masked, and panics if the thread holds a spinlock
//!   (`fzkml-sync`, lock-ordering rule 3).
//! - **Preemption.** The timer handler only does the accounting and sets a
//!   flag (ADR 0006). The switch happens after the handler is done and has
//!   been counted out, on the interrupted thread's stack. A thread that holds
//!   any spinlock, or has interrupts masked, is not preempted; the flag stays
//!   set, so the first tick after that does it.
//! - **Nothing here allocates in a handler.** The thread table is a static,
//!   not on the heap. Only [`spawn`] and reclaiming allocate or free, frames
//!   for stacks, and both assert that they run in a thread.
//! - **A finished thread is still on its stack** when it switches away for the
//!   last time. The idle thread frees the stack later, or the next [`spawn`]
//!   does, so a busy system does not run out while the idle thread starves.
//! - **Blocking calls need no interrupts from the caller.** They mask them and
//!   leave the flag as it was; the threads that run meanwhile have their own.
//!
//! One CPU so far. The run queues are per CPU already; KOS-211 gives [`CPU`]
//! its value on the others.

// Until there are drivers and processes (KOS-303), only the in-kernel tests
// create threads.
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use fzkml_sched::{Counters, Error, Join, NEVER, Scheduler, Switch, ThreadId, Wait};
use fzkml_sync::{
    IrqSpinLock, assert_no_locks_held, held_lock_count, interrupts_enabled, without_interrupts,
};

use crate::process::{Process, Thread};
use crate::stack::{self, Stack};
use crate::{apic, clock, cpu, diag, exceptions, irq, kprintln, vm};

pub(crate) const MAX_THREADS: usize = 256;
/// Timer interrupts a second: the resolution of [`sleep_ns`].
pub(crate) const TICK_HZ: u64 = 1000;
/// Priority of the thread that boots the kernel.
pub(crate) const BOOT_PRIORITY: u8 = 128;
/// Pages in a thread's kernel stack (ADR 0006, M4).
const STACK_PAGES: u64 = 4;
/// The CPU this runs on (KOS-211).
const CPU: usize = 0;

// lock-order: 80. Taken by the timer handler, and by code that holds any
// other lock and wakes a thread, so it comes after them; nothing is locked
// while it is held.
static SCHED: IrqSpinLock<Scheduler<MAX_THREADS, 1>> = IrqSpinLock::new(Scheduler::new());

/// What the kernel keeps per thread, by [`ThreadId::index`]. Written by the
/// creator before the thread is started and by the CPU that switches, and
/// atomic only so that it can be a static.
#[derive(Debug)]
struct Context {
    /// The saved stack pointer, while the thread is not running.
    rsp: AtomicU64,
    stack_bottom: AtomicU64,
    stack_top: AtomicU64,
    entry: AtomicUsize,
    arg: AtomicU64,
    name: IrqSpinLock<&'static str>,
    /// Its side in `process.rs`, if it is not a kernel thread.
    user: IrqSpinLock<Option<Arc<Thread>>>,
    /// The root of that process's address space, or 0 for the kernel's.
    space: AtomicU64,
}

static CONTEXTS: [Context; MAX_THREADS] = [const {
    Context {
        rsp: AtomicU64::new(0),
        stack_bottom: AtomicU64::new(0),
        stack_top: AtomicU64::new(0),
        entry: AtomicUsize::new(0),
        arg: AtomicU64::new(0),
        // lock-order: 81. A leaf, held to copy the name.
        name: IrqSpinLock::new(""),
        // lock-order: 82. A leaf. Taken by the fault handler.
        user: IrqSpinLock::new(None),
        space: AtomicU64::new(0),
    }
}; MAX_THREADS];

impl Context {
    fn stack(&self) -> Stack {
        Stack {
            bottom: self.stack_bottom.load(Relaxed),
            top: self.stack_top.load(Relaxed),
        }
    }
}

/// Why a thread was not created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpawnError {
    TooManyThreads,
    Stack(&'static str),
}

/// How a park ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unparked {
    Woken,
    TimedOut,
}

/// Save the callee-saved registers and the stack pointer in `*save`, then
/// load them from the stack `load` points at. Everything else is the
/// compiler's to save around the call, and the kernel has no SSE state.
///
/// # Safety
///
/// `save` is valid for a write. `load` was written by this function, or is
/// what [`prepare`] returned, and nothing has run on that stack since.
/// Interrupts are masked.
#[allow(unsafe_code)]
#[unsafe(naked)]
pub(crate) unsafe extern "sysv64" fn switch_stacks(save: *mut u64, load: u64) {
    core::arch::naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// Lay out a new stack so that [`switch_stacks`] returns into `entry`, with
/// RBP zero to end backtraces. Returns the stack pointer to load.
#[allow(unsafe_code)]
pub(crate) fn prepare(stack: &Stack, entry: extern "sysv64" fn() -> !) -> u64 {
    // From the top: a zero where `entry`'s return address would be,
    // which also aligns its stack as a call does; its address; and the six
    // registers. The stack's pages are zeroed.
    let ret = stack.top - 16;
    // SAFETY: `stack` was just mapped read/write, is at least a page, and
    // nothing runs on it. `ret` is in its last 16 bytes and 8-aligned.
    unsafe { (ret as *mut u64).write(entry as *const () as u64) };
    ret - 6 * 8
}

/// Where every thread begins, with interrupts masked by the switch.
extern "sysv64" fn thread_main() -> ! {
    let c = &CONTEXTS[current().index()];
    let entry = entry_from(c.entry.load(Relaxed));
    let arg = c.arg.load(Relaxed);
    irq::enable();
    entry(arg);
    exit()
}

#[allow(unsafe_code)]
fn entry_from(addr: usize) -> fn(u64) {
    // SAFETY: `Context::entry` of a thread that runs was stored by
    // `create`, from a `fn(u64)`.
    unsafe { core::mem::transmute::<usize, fn(u64)>(addr) }
}

/// Make the running context the boot thread, on the stack `diag` knows as
/// the one in use, and create the idle
/// thread. Called once, with interrupts masked. Nothing is preempted, and no
/// deadline comes, until [`start`].
pub(crate) fn init() -> Result<ThreadId, &'static str> {
    let idle_stack = stack::alloc(STACK_PAGES)?;
    let (boot, idle) = SCHED
        .lock()
        .start_cpu(CPU, BOOT_PRIORITY, clock::now_ns())
        .map_err(|_| "already started")?;
    let c = &CONTEXTS[boot.index()];
    c.stack_bottom.store(diag::stack().start, Relaxed);
    c.stack_top.store(diag::stack().end, Relaxed);
    *c.name.lock() = "boot";
    fill(idle, "idle", idle_main, 0, idle_stack);
    Ok(idle)
}

fn fill(id: ThreadId, name: &'static str, entry: fn(u64), arg: u64, stack: Stack) {
    let c = &CONTEXTS[id.index()];
    c.space.store(0, Relaxed);
    c.stack_bottom.store(stack.bottom, Relaxed);
    c.stack_top.store(stack.top, Relaxed);
    c.entry.store(entry as usize, Relaxed);
    c.arg.store(arg, Relaxed);
    c.rsp.store(prepare(&stack, thread_main), Relaxed);
    *c.name.lock() = name;
}

/// Start the timer and enable interrupts.
pub(crate) fn start() -> Result<(), &'static str> {
    if !SCHED.lock().started(CPU) {
        return Err("not initialised");
    }
    let count = clock::lapic_timer_hz() / TICK_HZ;
    let count = u32::try_from(count)
        .ok()
        .filter(|c| *c != 0)
        .ok_or("local APIC timer not calibrated")?;
    apic::timer_periodic(count);
    irq::enable();
    Ok(())
}

/// Stop the timer and mask interrupts, for tests that need them to
/// themselves.
#[cfg(feature = "qemu-test")]
pub(crate) fn stop() {
    irq::disable();
    apic::timer_stop();
}

fn idle_main(_: u64) {
    loop {
        reclaim();
        // Whatever the interrupt made ready has run when this returns.
        irq::wait();
    }
}

/// Free the stacks and slots of finished threads.
pub(crate) fn reclaim() {
    loop {
        let Some(id) = SCHED.lock().take_exited() else {
            return;
        };
        let c = &CONTEXTS[id.index()];
        stack::free(c.stack());
        // The last thread of a process whose supervisor is done with it
        // takes the process along, so drop this with no lock held.
        let user = c.user.lock().take();
        drop(user);
        if let Err(e) = SCHED.lock().release(id) {
            panic!("sched: releasing thread {id}: {e:?}");
        }
    }
}

/// The running thread.
pub(crate) fn current() -> ThreadId {
    match SCHED.lock().current(CPU) {
        Some(id) => id,
        None => panic!("sched: no current thread"),
    }
}

/// Create a thread that calls `entry(arg)` and ends when it returns. If its
/// `priority` is higher than the caller's it runs before this returns.
pub(crate) fn spawn(
    name: &'static str,
    priority: u8,
    entry: fn(u64),
    arg: u64,
) -> Result<ThreadId, SpawnError> {
    exceptions::assert_not_in_handler("thread creation");
    reclaim();
    let id = create(name, priority, entry, arg)?;
    expect(start_thread(id));
    Ok(id)
}

/// The part of [`spawn`] before the thread can run: [`start_thread`] it or
/// [`discard`] it.
pub(crate) fn create(
    name: &'static str,
    priority: u8,
    entry: fn(u64),
    arg: u64,
) -> Result<ThreadId, SpawnError> {
    let id = match SCHED.lock().create(CPU, priority) {
        Ok(id) => id,
        Err(_) => return Err(SpawnError::TooManyThreads),
    };
    match stack::alloc(STACK_PAGES) {
        Ok(stack) => fill(id, name, entry, arg, stack),
        Err(e) => {
            expect(SCHED.lock().release(id));
            return Err(SpawnError::Stack(e));
        }
    }
    Ok(id)
}

/// Make a created thread run in the address space of `user`'s process.
pub(crate) fn attach(id: ThreadId, user: Arc<Thread>) {
    let c = &CONTEXTS[id.index()];
    c.space.store(user.process().space().root(), Relaxed);
    *c.user.lock() = Some(user);
}

/// Let a created thread run.
pub(crate) fn start_thread(id: ThreadId) -> Result<(), Error> {
    SCHED.lock().start(id)?;
    resched();
    Ok(())
}

/// Free a created thread that was never started.
pub(crate) fn discard(id: ThreadId) {
    let c = &CONTEXTS[id.index()];
    let (stack, user) = (c.stack(), c.user.lock().take());
    expect(SCHED.lock().release(id));
    stack::free(stack);
    drop(user);
}

/// For calls on a thread this module knows to be in the right state.
#[track_caller]
fn expect(result: Result<(), Error>) {
    if let Err(e) = result {
        panic!("sched: {e:?}");
    }
}

/// End the running thread.
pub(crate) fn exit() -> ! {
    exceptions::assert_not_in_handler("thread exit");
    irq::disable();
    let exited = SCHED.lock().exit(CPU);
    expect(exited);
    schedule();
    panic!("sched: a finished thread ran again")
}

/// Let the other threads of this priority run first.
pub(crate) fn yield_now() {
    exceptions::assert_not_in_handler("yield");
    without_interrupts(|| {
        SCHED.lock().yield_now(CPU);
        schedule();
    });
}

/// Sleep for at least `ns` nanoseconds. The thread is ready again at the
/// first tick after that.
pub(crate) fn sleep_ns(ns: u64) {
    // One less than `NEVER`, which would be no sleep but the end.
    block(
        Wait::Sleep,
        clock::now_ns().saturating_add(ns).min(NEVER - 1),
    );
}

/// Wait for [`wake`], or until the clock reaches `deadline_ns` if there is
/// one. A wake that came since the last park ends it at once.
pub(crate) fn park(deadline_ns: Option<u64>) -> Unparked {
    if block(Wait::Park, deadline_ns.unwrap_or(NEVER)) {
        Unparked::TimedOut
    } else {
        Unparked::Woken
    }
}

/// [`park`], but let `to` run first, for the rest of this thread's turn, if
/// it is as important.
pub(crate) fn park_for(to: Option<ThreadId>, deadline_ns: Option<u64>) -> Unparked {
    without_interrupts(|| {
        if let Some(to) = to {
            SCHED.lock().hand_over(CPU, to);
        }
        park(deadline_ns)
    })
}

/// Block the running thread; returns whether the deadline ended it.
fn block(wait: Wait, deadline: u64) -> bool {
    exceptions::assert_not_in_handler("blocking");
    without_interrupts(|| {
        if SCHED.lock().block(CPU, wait, deadline, clock::now_ns()) {
            schedule();
        }
        SCHED.lock().timed_out(CPU)
    })
}

/// Wake `id` from [`park`]. Handlers may call it. A thread that has ended is
/// an error.
pub(crate) fn wake(id: ThreadId) -> Result<(), Error> {
    SCHED.lock().wake(id)?;
    resched();
    Ok(())
}

/// Wait until `id` ends. Returns its counters, or `None` if it was reclaimed
/// before anyone joined it.
pub(crate) fn join(id: ThreadId) -> Result<Option<Counters>, Error> {
    exceptions::assert_not_in_handler("join");
    without_interrupts(|| {
        loop {
            let answer = SCHED.lock().join(CPU, id)?;
            match answer {
                Join::Exited(c) => return Ok(Some(c)),
                Join::Gone => return Ok(None),
                Join::Blocked => schedule(),
            }
        }
    })
}

pub(crate) fn set_priority(id: ThreadId, priority: u8) -> Result<(), Error> {
    SCHED.lock().set_priority(id, priority)?;
    resched();
    Ok(())
}

pub(crate) fn counters(id: ThreadId) -> Result<Counters, Error> {
    SCHED.lock().counters(id)
}

/// The running thread's user side, to keep.
pub(crate) fn current_user() -> Option<Arc<Thread>> {
    CONTEXTS[current().index()].user.lock().clone()
}

/// Call `f` with the running thread's user side, if it has one. `f` runs with
/// a leaf lock held: it may take no lock but a process's and a thread's.
pub(crate) fn with_thread<R>(f: impl FnOnce(&Thread) -> R) -> Option<R> {
    let user = CONTEXTS[current().index()].user.lock();
    user.as_deref().map(f)
}

/// [`with_thread`], for its process.
pub(crate) fn with_process<R>(f: impl FnOnce(&Process) -> R) -> Option<R> {
    with_thread(|t| f(t.process()))
}

pub(crate) fn priority(id: ThreadId) -> Result<u8, Error> {
    SCHED.lock().priority(id)
}

/// Threads in the table, the boot and idle threads included.
pub(crate) fn threads() -> usize {
    SCHED.lock().threads()
}

/// The timer interrupt.
pub(crate) fn tick() {
    let now = clock::now_ns();
    SCHED.lock().tick(CPU, now);
}

/// Switch now if a thread of higher priority became ready, where that is
/// allowed; otherwise the next interrupt that finds it allowed does it.
pub(crate) fn resched() {
    if interrupts_enabled() && !exceptions::in_handler() {
        without_interrupts(preempt);
    }
}

/// Switch if the scheduler asked for it and the thread holds no spinlock.
/// Called with interrupts masked, on the way out of an interrupt.
pub(crate) fn preempt() {
    if held_lock_count() == 0 && SCHED.lock().resched_needed(CPU) {
        schedule();
    }
}

/// Is a switch still owed? For tests: with interrupts enabled and no spinlock
/// held, it never should be.
pub(crate) fn owes_switch() -> bool {
    SCHED.lock().resched_needed(CPU)
}

/// Let the scheduler choose, and switch if it chose another thread. Called
/// with interrupts masked; returns when this thread runs again.
fn schedule() {
    let next = SCHED.lock().schedule(CPU, clock::now_ns());
    if let Some(s) = next {
        switch(s);
    }
}

#[track_caller]
#[allow(unsafe_code)]
fn switch(s: Switch) {
    assert_no_locks_held();
    debug_assert!(!interrupts_enabled(), "switching with interrupts enabled");
    let (from, to) = (&CONTEXTS[s.from.index()], &CONTEXTS[s.to.index()]);
    let stack = to.stack();
    diag::set_stack(stack.bottom, stack.top);
    cpu::set_kernel_stack(stack.top);
    let space = to.space.load(Relaxed);
    if space != from.space.load(Relaxed) {
        cpu::clear_segments();
        // SAFETY: the thread holds a reference to its process, which owns the
        // address space, until it is reclaimed; that is after it has switched
        // away for the last time.
        unsafe { vm::activate(space) };
    }
    // SAFETY: interrupts are masked and there is one CPU, so nothing runs
    // between the scheduler's choice and the switch. `to` is not running: its
    // `rsp` was saved by its last switch, or prepared by `fill` before it was
    // started, and its stack is mapped until after it has exited. `from` is
    // the thread running here, so the save goes to its own context.
    unsafe { switch_stacks(from.rsp.as_ptr(), to.rsp.load(Relaxed)) };
}

/// For the panic handler: which thread this is. Only tries the locks, because
/// the panic may have come from code that holds them.
pub(crate) fn print_current() {
    let id = SCHED.try_lock().and_then(|s| s.current(CPU));
    match id {
        Some(id) => {
            let name = CONTEXTS[id.index()].name.try_lock().map_or("?", |n| *n);
            kprintln!("fzkml-diag: thread {id} {name}");
        }
        None => kprintln!("fzkml-diag: thread boot"),
    }
}
