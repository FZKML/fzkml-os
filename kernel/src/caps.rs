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
//! `fzkml-maps` is told too, and says what was mapped through it (KOS-307).
//!
//! Device objects cannot be created yet (KOS-402). A call on one makes its
//! capability checks and then fails with `InvalidState`.

// `init` will be the first process with capabilities (KOS-308).
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use fzkml_abi::{
    Error, IDENTIFY_ORIGINAL, MAX_LOG_READ, MAX_LOG_RECORD, ObjectType, ProcessState, ReportLabel,
    Right, Syscall,
};
use fzkml_cap::{Caps, KERNEL, NewProcess, ObjId, Refine, Watcher};
use fzkml_ipc::{Ipc, QueueId, ReportId};
use fzkml_klog::PastEnd;
use fzkml_maps::{Maps, Pages, RECORD_COST, SpaceId};
use fzkml_memory::PAGE_SIZE;
use fzkml_paging::Flags;
use fzkml_sync::SpinLock;

use crate::ipc::{self, Waker};
use crate::process::{End, Process, Thread, UserEntry};
use crate::region::Region;
use crate::vm::{self, UserSpace};
use crate::{frames, kprintln, sched, serial, usercopy};

/// The kernel's side of an object.
#[derive(Debug)]
pub(crate) enum Payload {
    Process(Arc<Process>),
    Thread(Arc<Thread>),
    /// An endpoint or a notification.
    Queue(QueueId),
    Region(Box<Region>),
    /// An address space, which its process owns.
    Space(SpaceId),
    /// Nothing beside the tables: the kernel itself, and objects without a use
    /// yet or not finished.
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
    maps: Maps<Arc<Process>>,
    /// Regions that ended, for [`settle`] to free.
    ended: Option<Box<Region>>,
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
    *OBJECTS.lock() = Some(Objects {
        caps,
        ipc,
        maps: Maps::new(),
        ended: None,
    });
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
        let (caps, mut ending) = self.split();
        caps.delete(caller, slot, &mut ending)
    }

    fn revoke(&mut self, caller: ObjId, slot: u32) -> Result<(), Error> {
        let (caps, mut ending) = self.split();
        caps.revoke(caller, slot, &mut ending)
    }

    fn split(&mut self) -> (&mut Caps<Payload>, Ending<'_>) {
        let ending = Ending {
            ipc: &mut self.ipc,
            maps: &mut self.maps,
            ended: &mut self.ended,
        };
        (&mut self.caps, ending)
    }
}

/// What the end of capabilities and objects means for the rest of the kernel.
/// The lock is held.
struct Ending<'a> {
    ipc: &'a mut Ipc<Arc<Thread>>,
    maps: &'a mut Maps<Arc<Process>>,
    ended: &'a mut Option<Box<Region>>,
}

fn unmap(p: &Arc<Process>, run: Pages) {
    p.space()
        .unmap(run.first * PAGE_SIZE, run.count * PAGE_SIZE);
}

impl Watcher<Payload> for Ending<'_> {
    fn deleted(&mut self, serial: u64, with_holder: bool) {
        self.ipc.deleted(&mut Waker::default(), serial, with_holder);
        self.maps.deleted(serial, &mut unmap);
    }

    fn ended(&mut self, _: ObjectType, payload: Payload) {
        let m = &mut Waker::default();
        match payload {
            Payload::Process(p) => {
                if let Some(id) = p.id() {
                    self.ipc.forget_process(m, id);
                }
                let first = p.end(End::Destroyed);
                if let Some(r) = p.report() {
                    if first {
                        report_exit(self.ipc, m, &p, r);
                    }
                    self.ipc.release_report(r);
                }
            }
            Payload::Thread(t) => {
                self.ipc.forget(m, t.id().index());
                t.end();
                THREADS_ENDED.store(true, Relaxed);
            }
            Payload::Queue(q) => self.ipc.destroy(m, q),
            Payload::Region(mut r) => {
                r.next = self.ended.take();
                *self.ended = Some(r);
            }
            // What the process has mapped it cannot use any more, and the
            // regions may outlive it.
            Payload::Space(id) => {
                self.maps.destroy(id, &mut unmap);
            }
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
    with_objects(|o| {
        let payload = Payload::Process(Arc::clone(process));
        let made = o.with_space(process, |c, space| {
            c.create_boot_process(slot, slot + 1, new, payload, space)
        });
        made.inspect(|id| process.set_id(*id, None))
    })
}

/// Make a region of `pages` for the kernel, which pays nothing, in `slot`.
/// Returns its first frame.
#[cfg(feature = "qemu-test")]
pub(crate) fn create_kernel_region(slot: u32, pages: u64) -> Result<u64, Error> {
    let region = Region::new(pages).ok_or(Error::QuotaExceeded)?;
    let first = region.frame(0);
    adopt_region(slot, pages, region).map(|()| first)
}

/// Put `region`, which the kernel pays nothing for, in `slot`.
pub(crate) fn adopt_region(slot: u32, pages: u64, region: Box<Region>) -> Result<(), Error> {
    let kind = ObjectType::MemoryRegion;
    with(|c| c.create_boot_object(kind, slot, pages, Payload::Region(region))).map(|_| ())
}

/// Put `region` in `slot`, charged to the process whose original is in the
/// kernel's slot `payer`.
pub(crate) fn charge_region(
    payer: u32,
    slot: u32,
    pages: u64,
    region: Box<Region>,
) -> Result<(), Error> {
    let kind = ObjectType::MemoryRegion;
    with(|c| c.create(KERNEL, payer, kind, slot, pages, Payload::Region(region))).map(|_| ())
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
    while let Some(mut region) = with_objects(|o| o.ended.take()) {
        let next = region.next.take();
        with_objects(|o| {
            // More may have ended meanwhile.
            let mut last = &mut o.ended;
            while let Some(r) = last {
                last = &mut r.next;
            }
            *last = next;
        });
        drop(region);
    }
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
        let (caps, mut ending) = o.split();
        let first = caps.exit(id, &mut ending);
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
    let Some(me) = sched::with_process(Process::id).flatten() else {
        // Without a table there is only slot 0, which is empty.
        return Err(match a[0] {
            _ if call == Syscall::EpReply => Error::NoReplyPending,
            0 => Error::EmptySlot,
            _ => Error::InvalidSlot,
        });
    };
    call_as(me, call, a)
}

/// Carry out a call with the capabilities of `me`.
pub(crate) fn call_as(me: ObjId, call: Syscall, a: &[u64; 6]) -> Result<[u64; 4], Error> {
    // The dispatcher checked that slots, types and rights are 32 bits wide.
    let n = a.map(|a| a as u32);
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
            if n[1] == ObjectType::MemoryRegion as u32 {
                return done(create_region(me, a, &n));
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
        Syscall::AsMap => done(with_objects(|o| o.map(me, a, &n))),
        Syscall::AsUnmap => done(with_objects(|o| o.unmap(me, a, &n))),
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
            let mut buf = [0; MAX_LOG_RECORD];
            let record = usize::try_from(a[2])
                .ok()
                .and_then(|len| buf.get_mut(..len))
                .ok_or(Error::InvalidArgument)?;
            usercopy::from_user(record, a[1]).map_err(|_| Error::InvalidAddress)?;
            serial::log_write(record);
            Ok([0; 4])
        }
        Syscall::LogRead => {
            need(ObjectType::KernelLog, Right::Read)?;
            let mut buf = [0; MAX_LOG_READ];
            let len = usize::try_from(a[2]).map_err(|_| Error::InvalidArgument)?;
            let out = &mut buf[..len.min(MAX_LOG_READ)];
            let (n, next) =
                serial::log_read(a[3], out).map_err(|PastEnd| Error::InvalidArgument)?;
            if sched::with_process(|p| p.space().can_write(a[1], len)) != Some(true) {
                return Err(Error::InvalidAddress);
            }
            usercopy::to_user(a[1], &out[..n]).map_err(|_| Error::InvalidAddress)?;
            Ok([n as u64, next, 0, 0])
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

/// `obj_create` for a region.
fn create_region(me: ObjId, a: &[u64; 6], n: &[u32; 6]) -> Result<(), Error> {
    let kind = ObjectType::MemoryRegion;
    // It is paid for first, so nobody can take memory they may not have. Its
    // frames are found and zeroed without the lock. Until it has them, a call
    // that finds it fails with `InvalidState`.
    let id = with(|c| c.create(me, n[0], kind, n[2], a[3], Payload::None))?;
    let region = Region::new(a[3]);
    let failed = region.is_none();
    let unused = with_objects(|o| {
        if let (Some(payload), Some(region)) = (o.caps.payload_mut(id), region) {
            *payload = Payload::Region(region);
            return None;
        }
        // No memory. If another thread has moved it, it stays, without use.
        if failed && o.caps.identify(me, n[2]).is_ok_and(|(c, _)| c.object == id) {
            return Some(o.delete(me, n[2]));
        }
        None
    });
    unused.transpose()?;
    if failed {
        Err(Error::QuotaExceeded)
    } else {
        Ok(())
    }
}

const READ: u32 = Right::Read.bit();
const WRITE: u32 = Right::Write.bit();
const EXECUTE: u32 = Right::Execute.bit();

/// The pages from `virt` on, if they are whole and in the user range.
fn user_pages(virt: u64, count: u64) -> Result<(Pages, u64), Error> {
    let len = count.checked_mul(PAGE_SIZE).ok_or(Error::InvalidArgument)?;
    if len == 0 || !virt.is_multiple_of(PAGE_SIZE) || !vm::is_user_range(virt, len) {
        return Err(Error::InvalidArgument);
    }
    let first = virt / PAGE_SIZE;
    Ok((Pages { first, count }, len))
}

impl Objects {
    /// Add `p`'s address space to the maps for `make`, which makes its object.
    fn with_space(
        &mut self,
        p: &Arc<Process>,
        make: impl FnOnce(&mut Caps<Payload>, Payload) -> Result<ObjId, Error>,
    ) -> Result<ObjId, Error> {
        let maps = &mut self.maps;
        let space = maps.create(Arc::clone(p)).ok_or(Error::QuotaExceeded)?;
        let made = make(&mut self.caps, Payload::Space(space));
        if made.is_err() {
            maps.destroy(space, &mut |_, _| {});
        }
        made
    }

    /// The address space in a slot, for a call that needs `CONTROL`.
    fn space(&self, me: ObjId, slot: u32) -> Result<ObjId, Error> {
        let kind = ObjectType::AddressSpace;
        Ok(self.caps.lookup(me, slot, kind, Right::Control)?.object)
    }

    fn space_id(&self, object: ObjId) -> Result<SpaceId, Error> {
        match self.caps.payload(object) {
            Some(&Payload::Space(id)) => Ok(id),
            _ => Err(Error::InvalidState),
        }
    }

    /// Whether a process can pay `bytes` more.
    fn affords(&self, process: ObjId, bytes: u64) -> Result<(), Error> {
        match self.caps.quota(process) {
            Some((quota, used)) if bytes <= quota - used => Ok(()),
            _ => Err(Error::QuotaExceeded),
        }
    }

    /// The process of `space` pays for one more record of a mapping.
    fn grow(&mut self, space: SpaceId, owner: ObjId) -> Result<(), Error> {
        self.affords(owner, RECORD_COST)?;
        if !self.maps.grow(space) {
            return Err(Error::QuotaExceeded);
        }
        self.caps.charge(owner, RECORD_COST)
    }

    /// `as_map`.
    fn map(&mut self, me: ObjId, a: &[u64; 6], n: &[u32; 6]) -> Result<(), Error> {
        let (virt, offset, count, access) = (a[2], a[3], a[4], n[5]);
        let space = self.space(me, n[0])?;
        let (cap, _) = self.caps.identify(me, n[1])?;
        if cap.kind != ObjectType::MemoryRegion {
            return Err(Error::WrongType);
        }
        if access & (READ | WRITE | EXECUTE) & !cap.rights != 0 {
            return Err(Error::InsufficientRights);
        }
        let (first, size) = cap.window;
        if count == 0 || offset.checked_add(count).is_none_or(|end| end > size) {
            return Err(Error::WindowNotSubset);
        }
        // The CPU lets ring 3 read whatever it can write or execute, so
        // without READ that would give more than was asked for.
        if access & !(READ | WRITE | EXECUTE) != 0
            || access & READ == 0
            || access & (WRITE | EXECUTE) == WRITE | EXECUTE
        {
            return Err(Error::InvalidArgument);
        }
        let (pages, len) = user_pages(virt, count)?;

        let space = self.space_id(space)?;
        if !matches!(self.caps.payload(cap.object), Some(Payload::Region(_))) {
            return Err(Error::InvalidState);
        }
        let process = Arc::clone(self.maps.get(space));
        let owner = process.id().ok_or(Error::InvalidState)?;
        if !process.space().is_free(virt, len) {
            return Err(Error::AlreadyMapped);
        }

        let missing = process.space().missing_tables(virt, len);
        let record = self.maps.needs_record(space);
        let cost = missing * PAGE_SIZE + if record { RECORD_COST } else { 0 };
        self.affords(owner, cost)?;
        if record {
            self.grow(space, owner)?;
        }
        let made = process.space().ensure_tables(virt, len);
        // If memory ran out, it pays for those that were made.
        let left = process.space().missing_tables(virt, len);
        self.caps.charge(owner, (missing - left) * PAGE_SIZE)?;
        made.map_err(|_| Error::QuotaExceeded)?;

        let serial = self.caps.watch(me, n[1])?;
        let Some(Payload::Region(region)) = self.caps.payload(cap.object) else {
            return Err(Error::InvalidState);
        };
        let flags = Flags {
            writable: access & WRITE != 0,
            executable: access & EXECUTE != 0,
            ..Flags::READ
        };
        let frame = |n| region.frame(first + offset + n);
        process.space().map_region(virt, len, flags, frame);
        self.maps.add(space, pages, serial);
        Ok(())
    }

    /// `as_unmap`.
    fn unmap(&mut self, me: ObjId, a: &[u64; 6], n: &[u32; 6]) -> Result<(), Error> {
        let space = self.space(me, n[0])?;
        let (pages, len) = user_pages(a[1], a[2])?;
        let space = self.space_id(space)?;
        let process = Arc::clone(self.maps.get(space));
        if self.maps.splits(space, pages) && self.maps.needs_record(space) {
            let owner = process.id().ok_or(Error::InvalidState)?;
            self.grow(space, owner)?;
        }
        self.maps.remove(space, pages);
        process.space().unmap(a[1], len);
        Ok(())
    }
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
        let made = o.with_space(&process, |c, space| {
            c.create_process(me, n[0], n[1], n[2], n[3], new, payload, space)
        });
        let id = made.inspect_err(|_| o.ipc.release_report(report))?;
        process.set_id(id, Some(report));
        let c = &mut o.caps;
        if let Some((cap, serial)) = c.watch_fault_endpoint(id)
            && let Some(Payload::Queue(q)) = c.payload(cap.object)
        {
            o.ipc.connect(report, *q, cap.badge, serial);
        }
        Ok(())
    })
}
