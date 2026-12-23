//! The kernel's capability tables (KOS-305): `fzkml-cap` with the kernel's
//! objects in it, and the system calls that work on them.
//!
//! One lock covers every table, so an operation, and above all a revocation,
//! is complete when the call returns (ADR 0007, "Revocation guarantees"). It
//! runs to completion without preemption (C4).
//!
//! Threads, memory regions and device objects cannot be created yet, and
//! endpoints and notifications can be held and passed on but not used: those
//! are KOS-306, KOS-307 and KOS-402. Such a call makes its capability checks
//! and then fails with `InvalidState`.

// `init` will be the first process with capabilities (KOS-308).
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use alloc::sync::Arc;

use fzkml_abi::{Error, IDENTIFY_ORIGINAL, ObjectType, Right, Syscall};
use fzkml_cap::{Caps, KERNEL, NewProcess, ObjId, Refine};
use fzkml_sync::SpinLock;

use crate::process::{End, Process};
use crate::vm::UserSpace;
use crate::{frames, kprintln, sched};

/// The kernel's side of an object.
#[derive(Debug)]
pub(crate) enum Payload {
    Process(Arc<Process>),
    /// Nothing beside the tables: the kernel itself; an address space, which
    /// its process owns; and objects without a use yet.
    None,
}

/// The kernel's own slots, for `init` and the boot objects.
const KERNEL_SLOTS: u32 = 1024;

// lock-order: 1. Before the heap, whose memory the tables are in, and all
// that the end of an object takes. Never taken in interrupt context.
static CAPS: SpinLock<Option<Caps<Payload>>> = SpinLock::new(None);

/// Make the kernel's table. Called once at boot, after the heap works.
pub(crate) fn init() {
    let memory = frames::stats().free_frames * fzkml_cap::PAGE;
    let caps = Caps::new(Payload::None, KERNEL_SLOTS, memory);
    assert!(
        caps.is_some(),
        "no memory for the kernel's capability table"
    );
    *CAPS.lock() = caps;
    kprintln!(
        "caps: {KERNEL_SLOTS} kernel slots, {} KiB to give away",
        memory / 1024
    );
}

/// Run `f` on the tables.
pub(crate) fn with<R>(f: impl FnOnce(&mut Caps<Payload>) -> R) -> R {
    crate::exceptions::assert_not_in_handler("capability use");
    let mut caps = CAPS.lock();
    f(caps.as_mut().expect("capabilities used before init"))
}

/// Give a new process a table and a quota, charged to the kernel. The
/// originals go to `slot` and `slot + 1` of the kernel's table.
pub(crate) fn adopt(process: &Arc<Process>, slot: u32, new: NewProcess) -> Result<ObjId, Error> {
    with(|c| {
        let payload = Payload::Process(Arc::clone(process));
        let id = c.create_boot_process(slot, slot + 1, new, payload, Payload::None)?;
        process.set_id(id);
        Ok(id)
    })
}

/// An object is gone. The lock is held.
fn ended(_: ObjectType, payload: Payload) {
    if let Payload::Process(p) = payload {
        p.end(End::Destroyed);
    }
}

/// Take everything a process holds and pays for. It has ended or is about to.
pub(crate) fn exit(id: ObjId) {
    with(|c| c.exit(id, &mut ended));
}

/// Destroy what the kernel's slot is the original of, or delete the copy.
pub(crate) fn delete_kernel_slot(slot: u32) -> Result<(), Error> {
    with(|c| c.delete(KERNEL, slot, &mut ended))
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
        Syscall::CapDelete => done(with(|c| c.delete(me, n[0], &mut ended))),
        Syscall::CapRevoke => done(with(|c| c.revoke(me, n[0]))),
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
            // An unknown type fails where a type that cannot be created does.
            let kind = match ObjectType::from_code(n[1]) {
                Some(k @ (ObjectType::Endpoint | ObjectType::Notification)) => k,
                _ => ObjectType::Process,
            };
            done(with(|c| c.create(me, n[0], kind, n[2], a[3], Payload::None)).map(|_| ()))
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
        Syscall::ThreadConfigure
        | Syscall::ThreadStart
        | Syscall::ThreadSuspend
        | Syscall::ThreadResume
        | Syscall::ThreadSetPriority => {
            need(ObjectType::Thread, Right::Control)?;
            unusable
        }
        Syscall::AsMap => {
            need(ObjectType::AddressSpace, Right::Control)?;
            with(|c| c.lookup(me, n[1], ObjectType::MemoryRegion, Right::Read))?;
            unusable
        }
        Syscall::AsUnmap => {
            need(ObjectType::AddressSpace, Right::Control)?;
            unusable
        }
        Syscall::EpSend | Syscall::EpCall => {
            need(ObjectType::Endpoint, Right::Send)?;
            unusable
        }
        Syscall::EpRecv | Syscall::EpReplyRecv => {
            need(ObjectType::Endpoint, Right::Receive)?;
            unusable
        }
        Syscall::NtfnSignal => {
            need(ObjectType::Notification, Right::Send)?;
            unusable
        }
        Syscall::NtfnWait | Syscall::NtfnPoll => {
            need(ObjectType::Notification, Right::Receive)?;
            unusable
        }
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
        // Nothing can be received yet, so there is nothing to reply to.
        Syscall::EpReply => Err(Error::NoReplyPending),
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

fn create_process(me: ObjId, a: &[u64; 6], n: &[u32; 6]) -> Result<(), Error> {
    // Its memory is taken before the checks, which say whether the caller may
    // have it, and given back if not. No lock is held for that.
    let space = UserSpace::new().ok_or(Error::QuotaExceeded)?;
    let process = Process::new(space);
    let new = NewProcess {
        quota: a[4],
        slots: n[5],
    };
    with(|c| {
        let payload = Payload::Process(Arc::clone(&process));
        let id = c.create_process(me, n[0], n[1], n[2], n[3], new, payload, Payload::None)?;
        process.set_id(id);
        Ok(())
    })
}
