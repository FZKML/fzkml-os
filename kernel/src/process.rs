//! Processes (KOS-303): an address space, the threads that run in it in ring
//! 3, and what happens when one of them faults.
//!
//! A CPU exception in ring 3 never reaches the kernel's panic path. The
//! process becomes `Faulted`, its supervisor gets a FAULT report with the
//! words ADR 0008 lists, and its threads end. So far the supervisor is the
//! kernel code that holds the [`Process`] and calls [`Process::wait`], or
//! whoever receives from the endpoint given to `proc_create`.
//!
//! A thread stops at its next return to ring 3: [`before_user`] is on every
//! path there, and ring 3 code cannot run past the next timer tick without
//! taking one.

// `init` will be the first process outside the tests (KOS-308).
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use alloc::sync::Arc;

use fzkml_abi::{Error, ExitCause, FAULT_WORDS, ProcessState};
use fzkml_cap::ObjId;
use fzkml_ipc::ReportId;
use fzkml_sched::ThreadId;
use fzkml_sync::IrqSpinLock;

use crate::exceptions::Frame;
use crate::frames::SharedPage;
use crate::sched::{self, SpawnError};
use crate::vm::{self, UserSpace};
use crate::{caps, cpu, irq};

/// The data words of a FAULT report (ADR 0008, "Reports").
pub(crate) type FaultReport = [u64; FAULT_WORDS];

/// The only cause in v0: a CPU exception.
const CAUSE_EXCEPTION: u64 = 1;

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Fault(FaultReport),
    /// `proc_exit`, with this status.
    Exited(u64),
    Killed,
    /// Its `Process` object was destroyed.
    Destroyed,
}

#[derive(Debug)]
struct State {
    state: ProcessState,
    /// What its supervisor is told: the first fault or end.
    end: Option<End>,
    /// How it became `Dead`.
    exit: Option<End>,
    supervisor: Option<ThreadId>,
    /// Its object, if it has a capability table.
    id: Option<ObjId>,
    /// Threads created so far.
    threads: u64,
    /// Where its reports go, if it was made with a fault endpoint.
    report: Option<ReportId>,
    /// The FAULT report that is still to be sent.
    fault: Option<FaultReport>,
}

/// A process. Its memory is freed, erased, when its supervisor and its last
/// thread have let go of it.
#[derive(Debug)]
pub(crate) struct Process {
    space: UserSpace,
    // lock-order: 83. Held only to read or change the state. Taken by the
    // fault handler.
    state: IrqSpinLock<State>,
}

/// Where a user thread starts (ADR 0008, "Machine state at user entry").
#[derive(Clone, Copy, Debug)]
pub(crate) struct UserEntry {
    pub(crate) rip: u64,
    pub(crate) rsp: u64,
    pub(crate) rdi: u64,
}

/// How far a [`Thread`] is (ADR 0008, "Threads"). One that has ended is
/// `gone`, or its process is no longer running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Created,
    Started,
    Suspended,
}

#[derive(Debug)]
struct ThreadState {
    phase: Phase,
    /// Where to enter ring 3 next, instead of where it left: set by
    /// [`Thread::configure`].
    entry: Option<UserEntry>,
    /// Its object was destroyed.
    gone: bool,
    /// Where its IPC buffer is.
    ipc_buffer: u64,
}

/// A thread of a process: the kernel's side of a `Thread` object.
#[derive(Debug)]
pub(crate) struct Thread {
    process: Arc<Process>,
    id: ThreadId,
    /// Its number in fault reports.
    index: u64,
    // lock-order: 84. As the process's, and after it.
    state: IrqSpinLock<ThreadState>,
}

/// What a thread does on its way to ring 3.
enum Next {
    Return,
    Enter(UserEntry),
    Park,
    End,
}

impl Thread {
    /// A thread of `process` that is not configured yet. It must be started
    /// or [ended](Self::end).
    pub(crate) fn new(
        process: &Arc<Process>,
        name: &'static str,
        priority: u8,
    ) -> Result<Arc<Thread>, SpawnError> {
        let id = sched::create(name, priority, user_thread, 0)?;
        Ok(Self::adopt(process, id))
    }

    /// Make the created kernel thread `id` a thread of `process`.
    pub(crate) fn adopt(process: &Arc<Process>, id: ThreadId) -> Arc<Thread> {
        let index = {
            let mut p = process.state.lock();
            p.threads += 1;
            p.threads - 1
        };
        let thread = Arc::new(Thread {
            process: Arc::clone(process),
            id,
            index,
            state: IrqSpinLock::new(ThreadState {
                phase: Phase::Created,
                entry: None,
                gone: false,
                ipc_buffer: 0,
            }),
        });
        sched::attach(id, Arc::clone(&thread));
        thread
    }

    pub(crate) fn id(&self) -> ThreadId {
        self.id
    }

    /// Its IPC buffer, if ring 3 can read and write it now.
    pub(crate) fn ipc_buffer(&self) -> Option<SharedPage> {
        let at = self.state.lock().ipc_buffer;
        self.process.space.shared_page(at)
    }

    /// Whether it must not wait for anything but to go on or to end.
    pub(crate) fn interrupted(&self) -> bool {
        if self.process.state() != ProcessState::Running {
            return true;
        }
        let t = self.state.lock();
        t.gone || t.phase == Phase::Suspended
    }

    pub(crate) fn process(&self) -> &Process {
        &self.process
    }

    /// `thread_configure`: where it enters ring 3 when it is next started or
    /// resumed, and its IPC buffer, which need not be mapped yet.
    pub(crate) fn configure(&self, entry: UserEntry, ipc_buffer: u64) -> Result<(), Error> {
        if !ipc_buffer.is_multiple_of(fzkml_memory::PAGE_SIZE) {
            return Err(Error::InvalidArgument);
        }
        // `iretq` faults in ring 0 on an address that is not canonical.
        if !vm::is_user_range(entry.rip, 1) || !vm::is_user_range(entry.rsp, 0) {
            return Err(Error::InvalidAddress);
        }
        let mut t = self.state.lock();
        if t.gone || t.phase == Phase::Started {
            return Err(Error::InvalidState);
        }
        t.entry = Some(entry);
        t.ipc_buffer = ipc_buffer;
        Ok(())
    }

    /// `thread_start`. The first one makes the process `Running`.
    pub(crate) fn start(&self) -> Result<(), Error> {
        {
            let mut p = self.process.state.lock();
            let mut t = self.state.lock();
            if !matches!(p.state, ProcessState::Created | ProcessState::Running)
                || t.gone
                || t.phase != Phase::Created
                || t.entry.is_none()
            {
                return Err(Error::InvalidState);
            }
            p.state = ProcessState::Running;
            t.phase = Phase::Started;
        }
        // Once `Started` it is only ever ended by running.
        sched::start_thread(self.id).map_err(|_| Error::InvalidState)
    }

    /// `thread_suspend`: it runs no more user code. If it is in a system call
    /// it finishes that first; `caps` ends one that waits.
    pub(crate) fn suspend(&self) -> Result<(), Error> {
        self.change(Phase::Started, Phase::Suspended)
    }

    /// `thread_resume`.
    pub(crate) fn resume(&self) -> Result<(), Error> {
        self.change(Phase::Suspended, Phase::Started)?;
        sched::wake(self.id).map_err(|_| Error::InvalidState)
    }

    fn change(&self, from: Phase, to: Phase) -> Result<(), Error> {
        let p = self.process.state.lock();
        let mut t = self.state.lock();
        if p.state != ProcessState::Running || t.gone || t.phase != from {
            return Err(Error::InvalidState);
        }
        t.phase = to;
        Ok(())
    }

    /// `thread_set_priority`, at most to the calling thread's own (C8).
    pub(crate) fn set_priority(&self, priority: u8) -> Result<(), Error> {
        let own = sched::priority(sched::current()).map_err(|_| Error::InvalidState)?;
        if priority > own {
            return Err(Error::InsufficientRights);
        }
        sched::set_priority(self.id, priority).map_err(|_| Error::InvalidState)
    }

    /// Its object is destroyed: it runs no more user code. If it was started
    /// it still has to end, on its own stack, and does so before anything
    /// else runs once the caller lets go of the CPU.
    pub(crate) fn end(&self) {
        let phase = {
            let mut t = self.state.lock();
            if t.gone {
                return;
            }
            t.gone = true;
            t.phase
        };
        if phase == Phase::Created {
            sched::discard(self.id);
        } else {
            // It may have ended already, with a process that faulted.
            let _ = sched::set_priority(self.id, u8::MAX);
            let _ = sched::wake(self.id);
        }
    }

    fn next(&self) -> Next {
        if self.process.state() != ProcessState::Running {
            return Next::End;
        }
        let mut t = self.state.lock();
        if t.gone {
            Next::End
        } else if t.phase == Phase::Suspended {
            Next::Park
        } else if let Some(e) = t.entry.take() {
            Next::Enter(e)
        } else {
            Next::Return
        }
    }
}

impl Process {
    /// A process with no thread, running nothing, in `space`.
    pub(crate) fn new(space: UserSpace) -> Arc<Process> {
        Arc::new(Process {
            space,
            state: IrqSpinLock::new(State {
                state: ProcessState::Created,
                end: None,
                exit: None,
                supervisor: None,
                id: None,
                threads: 0,
                report: None,
                fault: None,
            }),
        })
    }

    pub(crate) fn space(&self) -> &UserSpace {
        &self.space
    }

    pub(crate) fn state(&self) -> ProcessState {
        self.state.lock().state
    }

    /// Create a thread and start it at `entry`, on the kernel's behalf.
    pub(crate) fn start(
        self: &Arc<Self>,
        name: &'static str,
        priority: u8,
        entry: UserEntry,
        ipc_buffer: u64,
    ) -> Result<ThreadId, Error> {
        sched::reclaim();
        let t = Thread::new(self, name, priority).map_err(|_| Error::QuotaExceeded)?;
        if let Err(e) = t.configure(entry, ipc_buffer).and_then(|()| t.start()) {
            t.end();
            return Err(e);
        }
        Ok(t.id)
    }

    /// The process's object, if it has a capability table.
    pub(crate) fn id(&self) -> Option<ObjId> {
        self.state.lock().id
    }

    pub(crate) fn set_id(&self, id: ObjId, report: Option<ReportId>) {
        let mut s = self.state.lock();
        s.id = Some(id);
        s.report = report;
    }

    pub(crate) fn report(&self) -> Option<ReportId> {
        self.state.lock().report
    }

    /// The FAULT report, once, unless the process is dead by now.
    pub(crate) fn take_fault(&self) -> Option<FaultReport> {
        let mut s = self.state.lock();
        let fault = s.fault.take();
        fault.filter(|_| s.state == ProcessState::Faulted)
    }

    /// `proc_status`: the state, how it ended (ADR 0008's EXIT cause) and the
    /// status it gave; zeros while it has not.
    pub(crate) fn status(&self) -> (ProcessState, u64, u64) {
        let s = self.state.lock();
        let (cause, status) = match s.exit {
            Some(End::Exited(status)) => (ExitCause::Exited.code(), status),
            Some(End::Killed) => (ExitCause::Killed.code(), 0),
            Some(End::Destroyed) => (ExitCause::Destroyed.code(), 0),
            Some(End::Fault(_)) | None => (0, 0),
        };
        (s.state, cause, status)
    }

    /// End the process, and take what it holds and pays for, its threads
    /// among them.
    pub(crate) fn kill(&self) {
        // Dead first, so that its thread cannot start another call.
        self.end(End::Killed);
        caps::exit(self);
    }

    /// Make the process `Dead` and tell its supervisor. Returns whether it was
    /// not dead before.
    pub(crate) fn end(&self, how: End) -> bool {
        let first = self.state() != ProcessState::Dead;
        wake(self.die(how));
        first
    }

    /// Make the process `Dead`; returns the supervisor to wake. How it ended
    /// first is what counts.
    fn die(&self, end: End) -> Option<ThreadId> {
        let mut s = self.state.lock();
        s.state = ProcessState::Dead;
        s.exit.get_or_insert(end);
        if s.end.is_some() {
            return None;
        }
        s.end = Some(end);
        s.supervisor
    }

    /// Wait until the process faults or is killed. For one supervisor.
    pub(crate) fn wait(&self) -> End {
        self.state.lock().supervisor = Some(sched::current());
        loop {
            // A wake between the check and the park ends the park at once.
            let end = self.state.lock().end;
            if let Some(end) = end {
                return end;
            }
            sched::park(None);
        }
    }

    fn fault(&self, report: FaultReport) -> Option<ThreadId> {
        let mut s = self.state.lock();
        // Killed while it was faulting: it stays dead.
        if s.state != ProcessState::Running {
            return None;
        }
        s.state = ProcessState::Faulted;
        s.end = Some(End::Fault(report));
        s.fault = Some(report);
        s.supervisor
    }
}

fn wake(supervisor: Option<ThreadId>) {
    // One that has ended has no use for the report.
    if let Some(t) = supervisor {
        let _ = sched::wake(t);
    }
}

/// A user thread's first steps, in the kernel, in its own address space.
fn user_thread(_: u64) {
    irq::disable();
    before_user();
    // It enters ring 3 only through an entry point, and `start` wants one.
    panic!("a user thread has no entry point");
}

/// `proc_exit` by the calling thread, which ends in [`before_user`].
pub(crate) fn exit_current(status: u64) {
    if let Some(me) = sched::current_user() {
        let supervisor = me.process().die(End::Exited(status));
        caps::exit(me.process());
        // Told once everything is gone.
        wake(supervisor);
    }
}

/// The last thing before every return to ring 3, with interrupts masked. A
/// suspended thread waits here, and one that was destroyed, or whose process
/// is no longer running, ends here. The callers have nothing left to do or
/// drop, so it need not return.
pub(crate) fn before_user() {
    debug_assert!(!cpu::user_access_open(), "SMAP is open in a handler");
    loop {
        match sched::with_thread(Thread::next) {
            Some(Next::Return) => return,
            Some(Next::Enter(e)) => {
                cpu::clear_segments();
                #[allow(unsafe_code)]
                // SAFETY: interrupts are masked. The switch to this thread
                // loaded its address space and its kernel stack. `configure`
                // checked both addresses.
                unsafe {
                    cpu::enter_user(e.rip, e.rsp, e.rdi)
                }
            }
            // A wake that came early ends it at once, so ask again.
            Some(Next::Park) => {
                sched::park(None);
            }
            Some(Next::End) | None => {
                caps::thread_ends();
                sched::exit()
            }
        }
    }
}

/// An exception in ring 3, from its handler: report it. The thread ends in
/// [`before_user`].
pub(crate) fn fault(frame: &Frame) {
    let cr2 = if frame.vector == 14 {
        cpu::read_cr2()
    } else {
        0
    };
    let supervisor = sched::with_thread(|t| {
        t.process.fault([
            CAUSE_EXCEPTION,
            frame.vector,
            frame.error,
            frame.rip,
            cr2,
            t.index,
        ])
    });
    wake(supervisor.flatten());
}
