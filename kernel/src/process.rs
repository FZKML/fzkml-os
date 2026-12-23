//! Processes (KOS-303): an address space, the threads that run in it in ring
//! 3, and what happens when one of them faults.
//!
//! A CPU exception in ring 3 never reaches the kernel's panic path. The
//! process becomes `Faulted`, its supervisor gets a FAULT report with the
//! words ADR 0008 lists, and its threads end. So far the supervisor is the
//! kernel code that holds the [`Process`] and calls [`Process::wait`];
//! endpoints (KOS-306) will carry the same words to a user supervisor.
//!
//! A thread stops at its next return to ring 3: [`before_user`] is on every
//! path there, and ring 3 code cannot run past the next timer tick without
//! taking one.

// `init` will be the first process outside the tests (KOS-308).
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use alloc::sync::Arc;

use fzkml_abi::{FAULT_WORDS, ProcessState};
use fzkml_cap::ObjId;
use fzkml_sched::ThreadId;
use fzkml_sync::IrqSpinLock;

use crate::exceptions::Frame;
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
    /// Where its thread starts.
    entry: Option<UserEntry>,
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

/// Why a user thread was not started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartError {
    /// The entry point or the stack is not a user address.
    BadAddress,
    /// The process has started its thread, faulted or been killed.
    WrongState,
    Spawn(SpawnError),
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
                entry: None,
            }),
        })
    }

    pub(crate) fn space(&self) -> &UserSpace {
        &self.space
    }

    pub(crate) fn state(&self) -> ProcessState {
        self.state.lock().state
    }

    /// Start the process's thread. One each until there are thread objects
    /// (KOS-305).
    pub(crate) fn start(
        self: &Arc<Self>,
        name: &'static str,
        priority: u8,
        entry: UserEntry,
    ) -> Result<ThreadId, StartError> {
        // `iretq` faults in ring 0 on an address that is not canonical.
        if !vm::is_user_range(entry.rip, 1) || !vm::is_user_range(entry.rsp, 0) {
            return Err(StartError::BadAddress);
        }
        {
            let mut s = self.state.lock();
            if s.state != ProcessState::Created {
                return Err(StartError::WrongState);
            }
            s.state = ProcessState::Running;
            s.entry = Some(entry);
        }
        sched::spawn_in(Some(self), name, priority, user_thread, 0).map_err(|e| {
            // Unless it was killed meanwhile.
            let mut s = self.state.lock();
            if s.state == ProcessState::Running {
                s.state = ProcessState::Created;
            }
            StartError::Spawn(e)
        })
    }

    /// The process's object, if it has a capability table.
    pub(crate) fn id(&self) -> Option<ObjId> {
        self.state.lock().id
    }

    pub(crate) fn set_id(&self, id: ObjId) {
        self.state.lock().id = Some(id);
    }

    /// `proc_status`: the state, how it ended (ADR 0008's EXIT cause) and the
    /// status it gave; zeros while it has not.
    pub(crate) fn status(&self) -> (ProcessState, u64, u64) {
        let s = self.state.lock();
        let (cause, status) = match s.exit {
            Some(End::Exited(status)) => (1, status),
            Some(End::Killed) => (2, 0),
            Some(End::Destroyed) => (3, 0),
            Some(End::Fault(_)) | None => (0, 0),
        };
        (s.state, cause, status)
    }

    /// End the process, and take what it holds and pays for. Its thread is
    /// gone once it is joined.
    pub(crate) fn kill(&self) {
        // Dead first, so that its thread cannot start another call.
        self.end(End::Killed);
        if let Some(id) = self.id() {
            caps::exit(id);
        }
    }

    /// Make the process `Dead` and tell its supervisor.
    pub(crate) fn end(&self, how: End) {
        wake(self.die(how));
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
    let Some(e) = sched::with_process(|p| p.state.lock().entry).flatten() else {
        panic!("a user thread has no entry point");
    };
    #[allow(unsafe_code)]
    // SAFETY: interrupts are masked. The switch to this thread loaded its
    // address space and its kernel stack. `start` checked both addresses.
    unsafe {
        cpu::enter_user(e.rip, e.rsp, e.rdi)
    }
}

/// `proc_exit` by the calling thread, which ends in [`before_user`].
pub(crate) fn exit_current(status: u64) {
    let died = sched::with_process(|p| (p.die(End::Exited(status)), p.id()));
    if let Some((supervisor, id)) = died {
        if let Some(id) = id {
            caps::exit(id);
        }
        // Told once everything is gone.
        wake(supervisor);
    }
}

/// The last thing before every return to ring 3, with interrupts masked: a
/// thread of a process that is no longer running ends here.
pub(crate) fn before_user() {
    debug_assert!(!cpu::user_access_open(), "SMAP is open in a handler");
    if sched::with_process(Process::state) != Some(ProcessState::Running) {
        sched::exit();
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
    // The first thread, until there can be others.
    let thread = 0;
    let report = [
        CAUSE_EXCEPTION,
        frame.vector,
        frame.error,
        frame.rip,
        cr2,
        thread,
    ];
    wake(sched::with_process(|p| p.fault(report)).flatten());
}
