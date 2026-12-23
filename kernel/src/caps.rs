//! The kernel's capability tables (KOS-305): `fzkml-cap` with the kernel's
//! objects in it, and the system calls that work on them.
//!
//! One lock covers every table, so an operation, and above all a revocation,
//! is complete when the call returns (ADR 0007, "Revocation guarantees"). It
//! runs to completion without preemption (C4).
//!
//! `ipc.rs` has the calls on endpoints and notifications, whose queues are
//! under the same lock: `fzkml-ipc` is told of every capability that goes.
//!
//! Memory regions and device objects cannot be created yet (KOS-307,
//! KOS-402). A call on one makes its capability checks and then fails with
//! `InvalidState`.

// `init` will be the first process with capabilities (KOS-308).
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use fzkml_abi::{Error, IDENTIFY_ORIGINAL, ObjectType, ProcessState, ReportLabel, Right, Syscall};
use fzkml_cap::{Caps, KERNEL, NewProcess, ObjId, Refine, Watcher};
use fzkml_ipc::{Ipc, QueueId, ReportId};
use fzkml_sync::SpinLock;

use crate::ipc::{self, Waker};
use crate::process::{End, Process, Thread, UserEntry};
use crate::vm::UserSpace;
use crate::{frames, kprintln, sched};

/// The kernel's side of an object.
#[derive(Debug)]
pub(crate) enum Payload {
    Process(Arc<Process>),
    Thread(Arc<Thread>),
    /// An endpoint or a notification.
    Queue(QueueId),
    /// Nothing beside the tables: the kernel itself; an address space, which
    /// its process owns; and objects without a use yet.
    None,
}

/// The kernel's own slots, for `init` and the boot objects.
const KERNEL_SLOTS: u32 = 1024;

// lock-order: 1. Before the heap, whose memory the tables are in, and all
// that the end of an object takes. Never taken in interrupt context.
static OBJECTS: SpinLock<Option<Objects>> = SpinLock::new(None);

/// Everything under the one lock.
#[derive(Debug)]
pub(crate) struct Objects {
    pub(crate) caps: Caps<Payload>,
    pub(crate) ipc: Ipc<Arc<Thread>>,
}

/// Make the kernel's table. Called once at boot, after the heap works.
pub(crate) fn init() {
    let memory = frames::stats().free_frames * fzkml_cap::PAGE;
    let (Some(caps), Some(ipc)) = (
        Caps::new(Payload::None, KERNEL_SLOTS, memory),
        Ipc::new(sched::MAX_THREADS),
    ) else {
        panic!("no memory for the kernel's capability table");
    };
    *OBJECTS.lock() = Some(Objects { caps, ipc });
    kprintln!(
        "caps: {KERNEL_SLOTS} kernel slots, {} KiB to give away",
        memory / 1024
    );
}

/// Run `f` on the tables.
pub(crate) fn with<R>(f: impl FnOnce(&mut Caps<Payload>) -> R) -> R {
    with_objects(|o| f(&mut o.caps))
}

/// [`with`], and the queues.
pub(crate) fn with_objects<R>(f: impl FnOnce(&mut Objects) -> R) -> R {
    crate::exceptions::assert_not_in_handler("capability use");
    let result = {
        let mut objects = OBJECTS.lock();
        f(objects.as_mut().expect("objects used before init"))
    };
    // Someone more important may have been woken while the lock held it off.
    sched::resched();
    result
}

impl Objects {
    /// Delete a slot, as `caller`.
    fn delete(&mut self, caller: ObjId, slot: u32) -> Result<(), Error> {
        self.caps.delete(caller, slot, &mut Ending(&mut self.ipc))
    }

    fn revoke(&mut self, caller: ObjId, slot: u32) -> Result<(), Error> {
        self.caps.revoke(caller, slot, &mut Ending(&mut self.ipc))
    }
}

/// What the end of capabilities and objects means for the rest of the kernel.
/// The lock is held.
struct Ending<'a>(&'a mut Ipc<Arc<Thread>>);

impl Watcher<Payload> for Ending<'_> {
    fn deleted(&mut self, serial: u64, with_holder: bool) {
        self.0.deleted(&mut Waker::default(), serial, with_holder);
    }

    fn ended(&mut self, _: ObjectType, payload: Payload) {
        let m = &mut Waker::default();
        match payload {
            Payload::Process(p) => {
                if let Some(id) = p.id() {
                    self.0.forget_process(m, id);
                }
                let first = p.end(End::Destroyed);
                if let Some(r) = p.report() {
                    if first {
                        report_exit(self.0, m, &p, r);
                    }
                    self.0.release_report(r);
                }
            }
            Payload::Thread(t) => {
                self.0.forget(m, t.id().index());
                t.end();
                THREADS_ENDED.store(true, Relaxed);
            }
            Payload::Queue(q) => self.0.destroy(m, q),
            Payload::None => {}
        }
    }
}

/// The EXIT report of a dead process.
fn report_exit(ipc: &mut Ipc<Arc<Thread>>, m: &mut Waker, p: &Process, r: ReportId) {
    let (_, cause, status) = p.status();
    ipc.report(m, r, ReportLabel::Exit as u64, &[cause, status]);
}

/// Give a new process a table and a quota, charged to the kernel. The
/// originals go to `slot` and `slot + 1` of the kernel's table.
pub(crate) fn adopt(process: &Arc<Process>, slot: u32, new: NewProcess) -> Result<ObjId, Error> {
    with(|c| {
        let payload = Payload::Process(Arc::clone(process));
        let id = c.create_boot_process(slot, slot + 1, new, payload, Payload::None)?;
        process.set_id(id, None);
        Ok(id)
    })
}

/// Make an endpoint or a notification of the kernel's own, in `slot`.
pub(crate) fn create_kernel_queue(kind: ObjectType, slot: u32) -> Result<QueueId, Error> {
    with_objects(|o| {
        let q = o.ipc.create().ok_or(Error::QuotaExceeded)?;
        let made = o.caps.create_boot_object(kind, slot, 0, Payload::Queue(q));
        if made.is_err() {
            o.ipc.destroy(&mut Waker::default(), q);
        }
        made.map(|_| q)
    })
}

/// The running thread is about to end: whoever waits for it learns that, and
/// if its process has faulted, so does the supervisor.
pub(crate) fn thread_ends() {
    let Some(me) = sched::current_user() else {
        return;
    };
    let p = me.process();
    with_objects(|o| {
        let m = &mut Waker::default();
        o.ipc.forget(m, me.id().index());
        if p.state() != ProcessState::Running
            && let Some(id) = p.id()
        {
            o.ipc.forget_process(m, id);
        }
        if let (Some(words), Some(r)) = (p.take_fault(), p.report()) {
            o.ipc.report(m, r, ReportLabel::Fault as u64, &words);
        }
    });
}

/// Threads were destroyed that have yet to end on their own stacks.
static THREADS_ENDED: AtomicBool = AtomicBool::new(false);

/// After a call that may have destroyed threads, with no lock held: let them
/// end, so that their memory, and their process's, is free when the call
/// returns. They have the highest priority, and nothing left to wait for.
fn settle() {
    if THREADS_ENDED.swap(false, Relaxed) {
        sched::yield_now();
        sched::reclaim();
    }
}

/// Take everything a process holds and pays for. It has ended or is about to.
pub(crate) fn exit(p: &Process) {
    let Some(id) = p.id() else {
        return;
    };
    with_objects(|o| {
        let m = &mut Waker::default();
        o.ipc.forget_process(m, id);
        let first = o.caps.exit(id, &mut Ending(&mut o.ipc));
        if let (true, Some(r)) = (first, p.report()) {
            report_exit(&mut o.ipc, m, p, r);
        }
    });
    settle();
}

/// Destroy what the kernel's slot is the original of, or delete the copy.
pub(crate) fn delete_kernel_slot(slot: u32) -> Result<(), Error> {
    let result = with_objects(|o| o.delete(KERNEL, slot));
    settle();
    result
}

/// Revoke what was derived from the kernel's slot.
pub(crate) fn revoke_kernel_slot(slot: u32) -> Result<(), Error> {
    with_objects(|o| o.revoke(KERNEL, slot))
}

/// Carry out a call for the running thread's process.
pub(crate) fn call(call: Syscall, a: &[u64; 6]) -> Result<[u64; 4], Error> {
    // The dispatcher checked that slots, types and rights are 32 bits wide.
    let n = a.map(|a| a as u32);
    let Some(me) = sched::with_process(Process::id).flatten() else {
        // Without a table there is only slot 0, which is empty.
        return Err(match n[0] {
            _ if call == Syscall::EpReply => Error::NoReplyPending,
            0 => Error::EmptySlot,
            _ => Error::InvalidSlot,
        });
    };
    let done = |r: Result<(), Error>| r.map(|()| [0; 4]);
    let need = |kind, right| with(|c| c.lookup(me, n[0], kind, right));
    let unusable = Err(Error::InvalidState);
    match call {
        Syscall::CapCopy => done(with(|c| {
            c.copy(me, n[0], n[1], n[2], n[3], Refine::Nothing)
        })),
        Syscall::CapMint => {
            let refine = if a[5] == 0 {
                Refine::Badge(a[4])
            } else {
                Refine::Window(a[4], a[5])
            };
            done(with(|c| c.copy(me, n[0], n[1], n[2], n[3], refine)))
        }
        Syscall::CapMove => done(with(|c| c.move_to(me, n[0], n[1], n[2]))),
        Syscall::CapDelete => {
            let result = with_objects(|o| o.delete(me, n[0]));
            settle();
            done(result)
        }
        Syscall::CapRevoke => done(with_objects(|o| o.revoke(me, n[0]))),
        Syscall::CapIdentify => {
            let (cap, original) = with(|c| c.identify(me, n[0]))?;
            let flag = if original { IDENTIFY_ORIGINAL } else { 0 };
            Ok([
                u64::from(cap.kind.code()),
                u64::from(cap.rights) | flag,
                // A capability has one or the other.
                cap.badge | cap.window.0,
                cap.window.1,
            ])
        }
        Syscall::ObjCreate => {
            if n[1] == ObjectType::Thread as u32 {
                return done(create_thread(me, a, &n));
            }
            done(create_queue(me, a, &n))
        }
        Syscall::ProcCreate => done(create_process(me, a, &n)),
        Syscall::ProcKill => {
            let cap = need(ObjectType::Process, Right::Control)?;
            // Not under the lock: ending a process takes it.
            if let Some(p) = process(cap.object) {
                p.kill();
            }
            Ok([0; 4])
        }
        Syscall::ProcStatus => {
            let cap = need(ObjectType::Process, Right::Control)?;
            let p = process(cap.object).ok_or(Error::EmptySlot)?;
            let (state, cause, status) = p.status();
            Ok([state.code(), cause, status, 0])
        }
        Syscall::ThreadConfigure => {
            let entry = UserEntry {
                rip: a[1],
                rsp: a[2],
                rdi: a[4],
            };
            done(thread(me, n[0])?.configure(entry, a[3]))
        }
        Syscall::ThreadStart => done(thread(me, n[0])?.start()),
        Syscall::ThreadSuspend => done(suspend(&*thread(me, n[0])?)),
        Syscall::ThreadResume => done(thread(me, n[0])?.resume()),
        Syscall::ThreadSetPriority => done(thread(me, n[0])?.set_priority(a[1] as u8)),
        Syscall::AsMap => {
            need(ObjectType::AddressSpace, Right::Control)?;
            with(|c| c.lookup(me, n[1], ObjectType::MemoryRegion, Right::Read))?;
            unusable
        }
        Syscall::AsUnmap => {
            need(ObjectType::AddressSpace, Right::Control)?;
            unusable
        }
        Syscall::EpSend
        | Syscall::EpCall
        | Syscall::EpRecv
        | Syscall::EpReply
        | Syscall::EpReplyRecv
        | Syscall::NtfnSignal
        | Syscall::NtfnWait
        | Syscall::NtfnPoll => ipc::call(call, me, n[0], a[1]).map(|word| [word, 0, 0, 0]),
        Syscall::IrqBind | Syscall::IrqAck => {
            need(ObjectType::Irq, Right::Control)?;
            unusable
        }
        Syscall::IoportEnable | Syscall::IoportDisable => {
            need(ObjectType::IoPortRange, Right::Control)?;
            unusable
        }
        Syscall::LogWrite => {
            need(ObjectType::KernelLog, Right::Write)?;
            unusable
        }
        Syscall::LogRead => {
            need(ObjectType::KernelLog, Right::Read)?;
            unusable
        }
        Syscall::ThreadYield
        | Syscall::ProcExit
        | Syscall::TimeMonotonic
        | Syscall::EntropyStatus
        | Syscall::EntropyGet => unreachable!("the dispatcher's own"),
    }
}

fn process(id: ObjId) -> Option<Arc<Process>> {
    with(|c| match c.payload(id) {
        Some(Payload::Process(p)) => Some(Arc::clone(p)),
        _ => None,
    })
}

/// `thread_suspend`: a thread that waits stops waiting.
pub(crate) fn suspend(t: &Thread) -> Result<(), Error> {
    t.suspend()?;
    let (i, e) = (t.id().index(), Error::Cancelled);
    with_objects(|o| o.ipc.cancel(&mut Waker::default(), i, e));
    Ok(())
}

/// The thread in a slot, for a call that needs `CONTROL`.
fn thread(me: ObjId, slot: u32) -> Result<Arc<Thread>, Error> {
    with(|c| {
        let cap = c.lookup(me, slot, ObjectType::Thread, Right::Control)?;
        match c.payload(cap.object) {
            Some(Payload::Thread(t)) => Ok(Arc::clone(t)),
            _ => Err(Error::InvalidState),
        }
    })
}

/// `obj_create` for an endpoint or a notification.
fn create_queue(me: ObjId, a: &[u64; 6], n: &[u32; 6]) -> Result<(), Error> {
    // An unknown type fails where a type that cannot be created does.
    let kind = match ObjectType::from_code(n[1]) {
        Some(k @ (ObjectType::Endpoint | ObjectType::Notification)) => k,
        _ => ObjectType::Process,
    };
    with_objects(|o| {
        let id = o.caps.create(me, n[0], kind, n[2], a[3], Payload::None)?;
        match (o.ipc.create(), o.caps.payload_mut(id)) {
            (Some(q), Some(payload)) => {
                *payload = Payload::Queue(q);
                Ok(())
            }
            // No memory. The object did not get a queue, so none is lost.
            _ => {
                o.delete(me, n[2])?;
                Err(Error::QuotaExceeded)
            }
        }
    })
}

/// `obj_create` for a thread, which belongs to the process that pays.
fn create_thread(me: ObjId, a: &[u64; 6], n: &[u32; 6]) -> Result<(), Error> {
    // Before the lock: this may free a process.
    sched::reclaim();
    let priority = sched::priority(sched::current()).map_err(|_| Error::InvalidState)?;
    with_objects(|o| {
        let c = &mut o.caps;
        let owner = c
            .lookup(me, n[0], ObjectType::Process, Right::Create)?
            .object;
        let id = c.create(me, n[0], ObjectType::Thread, n[2], a[3], Payload::None)?;
        let thread = match c.payload(owner) {
            Some(Payload::Process(p)) => Thread::new(p, "user", priority).ok(),
            _ => None,
        };
        match (thread, c.payload_mut(id)) {
            (Some(thread), Some(payload)) => {
                *payload = Payload::Thread(thread);
                Ok(())
            }
            // The thread table is full or there is no memory for a stack.
            _ => {
                o.delete(me, n[2])?;
                Err(Error::QuotaExceeded)
            }
        }
    })
}

fn create_process(me: ObjId, a: &[u64; 6], n: &[u32; 6]) -> Result<(), Error> {
    // Its memory is taken before the checks, which say whether the caller may
    // have it, and given back if not. No lock is held for that.
    let space = UserSpace::new().ok_or(Error::QuotaExceeded)?;
    let process = Process::new(space);
    let new = NewProcess {
        quota: a[4],
        slots: n[5],
    };
    with_objects(|o| {
        let payload = Payload::Process(Arc::clone(&process));
        let report = o.ipc.create_report().ok_or(Error::QuotaExceeded)?;
        let c = &mut o.caps;
        let made = c.create_process(me, n[0], n[1], n[2], n[3], new, payload, Payload::None);
        let id = made.inspect_err(|_| o.ipc.release_report(report))?;
        process.set_id(id, Some(report));
        if let Some((cap, serial)) = c.watch_fault_endpoint(id)
            && let Some(Payload::Queue(q)) = c.payload(cap.object)
        {
            o.ipc.connect(report, *q, cap.badge, serial);
        }
        Ok(())
    })
}
