//! IPC system calls (KOS-306): from the caller's registers and IPC buffer to
//! `fzkml-ipc`, and the waiting.
//!
//! The work is done under the capability lock, and by whichever thread
//! completes the exchange: it writes the other's IPC buffer through the
//! physmap. A thread that has to wait gives up the lock and parks, letting the
//! thread it has just woken run in its place if that is as important
//! (ADR 0008, "Scheduling").

use alloc::sync::Arc;
use core::mem::offset_of;

use fzkml_abi::{
    Error, IpcBuffer, MAX_CAPS, MAX_WORDS, ObjectType, Right, Syscall, TRANSFER_COPY, TRANSFER_MOVE,
};
use fzkml_cap::{ObjId, Transfer};
use fzkml_ipc::{Answer, Delivery, Machine, Message, Poll, Step, Through};
use fzkml_sched::ThreadId;

use crate::caps::{Objects, Payload, with_objects};
use crate::frames::SharedPage;
use crate::process::Thread;
use crate::{clock, sched};

/// The words of the IPC buffer that hold these fields. Two of 32 bits share
/// one, the first in the low half.
const LABEL: usize = offset_of!(IpcBuffer, label) / 8;
const COUNTS: usize = offset_of!(IpcBuffer, word_count) / 8;
const CAPS: usize = offset_of!(IpcBuffer, caps) / 8;
const OFFERED: usize = offset_of!(IpcBuffer, recv_slots) / 8;
const BADGE: usize = offset_of!(IpcBuffer, badge) / 8;
const FLAGS: usize = offset_of!(IpcBuffer, flags) / 8;
const DATA: usize = offset_of!(IpcBuffer, data) / 8;
const _: () = assert!(offset_of!(IpcBuffer, cap_count) == COUNTS * 8 + 4);
const _: () = assert!(offset_of!(IpcBuffer, reserved0) == FLAGS * 8 + 4);
const _: () = assert!(size_of::<IpcBuffer>() == SharedPage::WORDS * 8);

fn pair(low: u32, high: u32) -> u64 {
    u64::from(low) | u64::from(high) << 32
}

fn halves(word: u64) -> (u32, u32) {
    (word as u32, (word >> 32) as u32)
}

/// Wakes threads and writes their buffers.
#[derive(Debug, Default)]
pub(crate) struct Waker {
    /// The last one woken.
    woken: Option<ThreadId>,
}

impl Machine<Arc<Thread>> for Waker {
    fn mapped(&mut self, t: &Arc<Thread>) -> bool {
        t.ipc_buffer().is_some()
    }

    fn deliver(&mut self, t: &Arc<Thread>, m: &Delivery<'_>) {
        let page = t.ipc_buffer().expect("checked under the same lock");
        page.write(LABEL, m.label);
        page.write(COUNTS, pair(m.data.len() as u32, m.slots.len() as u32));
        for i in 0..MAX_CAPS {
            // Mode 0. Nothing is said about entries that hold none.
            page.write(CAPS + i, m.slots.get(i).map_or(0, |&s| u64::from(s)));
        }
        page.write(BADGE, m.badge);
        page.write(FLAGS, u64::from(m.flags));
        for (i, &word) in m.data.iter().enumerate() {
            page.write(DATA + i, word);
        }
    }

    fn wake(&mut self, t: &Arc<Thread>) {
        // One that has ended has no use for the answer.
        if sched::wake(t.id()).is_ok() {
            self.woken = Some(t.id());
        }
    }
}

/// The message in a sender's buffer.
fn load(page: SharedPage, message: &mut Message) -> Result<(), Error> {
    // Each word is read once: the process can change them meanwhile.
    let (words, caps) = halves(page.read(COUNTS));
    if words as usize > MAX_WORDS || caps as usize > MAX_CAPS {
        return Err(Error::InvalidArgument);
    }
    message.label = page.read(LABEL);
    message.words = words as usize;
    message.caps = caps as usize;
    for i in 0..message.caps {
        let (slot, mode) = halves(page.read(CAPS + i));
        let moves = match mode {
            TRANSFER_COPY => false,
            TRANSFER_MOVE => true,
            _ => return Err(Error::InvalidArgument),
        };
        message.send[i] = Transfer { slot, moves };
    }
    for i in 0..message.words {
        message.data[i] = page.read(DATA + i);
    }
    Ok(())
}

/// The slots a receiver offers.
fn offered(page: SharedPage) -> [u32; MAX_CAPS] {
    let (a, b) = halves(page.read(OFFERED));
    let (c, d) = halves(page.read(OFFERED + 1));
    [a, b, c, d]
}

/// The capability in `slot`, for a call that needs `right` on a `kind`.
fn through(
    o: &mut Objects,
    process: ObjId,
    slot: u32,
    kind: ObjectType,
    right: Right,
    timeout: u64,
) -> Result<Through, Error> {
    let cap = o.caps.lookup(process, slot, kind, right)?;
    let serial = o.caps.watch(process, slot)?;
    let Some(&Payload::Queue(queue)) = o.caps.payload(cap.object) else {
        return Err(Error::InvalidState);
    };
    Ok(Through {
        queue,
        badge: cap.badge,
        grant: cap.has(Right::Grant),
        serial,
        wait: timeout != 0,
    })
}

/// Carry out an IPC call of the running thread, whose process is `process`.
pub(crate) fn call(call: Syscall, process: ObjId, slot: u32, timeout: u64) -> Answer {
    let me = sched::current_user().ok_or(Error::InvalidState)?;
    let i = me.id().index();
    let deadline = (timeout != u64::MAX).then(|| clock::now_ns().saturating_add(timeout));
    let who = || (Arc::clone(&me), process);
    let mut m = Waker::default();
    let mut message = Message::EMPTY;
    let step = with_objects(|o| -> Result<Step, Error> {
        let m = &mut m;
        let by = |o: &mut Objects, kind, right| through(o, process, slot, kind, right, timeout);
        let buffer = || me.ipc_buffer().ok_or(Error::InvalidAddress);
        Ok(match call {
            Syscall::EpSend | Syscall::EpCall => {
                let by = by(o, ObjectType::Endpoint, Right::Send)?;
                let page = buffer()?;
                load(page, &mut message)?;
                let is_call = call == Syscall::EpCall;
                let (caps, slots) = (&mut o.caps, offered(page));
                o.ipc.send(caps, m, i, who, &by, &message, slots, is_call)
            }
            Syscall::EpRecv => {
                let by = by(o, ObjectType::Endpoint, Right::Receive)?;
                let slots = offered(buffer()?);
                o.ipc.receive(&mut o.caps, m, i, who, &by, slots)
            }
            Syscall::EpReply => {
                // The reply owed is what allows this call, so it comes first.
                if !o.ipc.owes_reply(i) {
                    return Err(Error::NoReplyPending);
                }
                load(buffer()?, &mut message)?;
                Step::Done(o.ipc.reply(&mut o.caps, m, i, &message).map(|()| 0))
            }
            Syscall::EpReplyRecv => {
                let by = by(o, ObjectType::Endpoint, Right::Receive)?;
                let page = buffer()?;
                if o.ipc.owes_reply(i) {
                    let loaded = load(page, &mut message).is_ok().then_some(&message);
                    o.ipc.reply_or_drop(&mut o.caps, m, i, loaded);
                }
                o.ipc.receive(&mut o.caps, m, i, who, &by, offered(page))
            }
            Syscall::NtfnSignal => {
                let by = by(o, ObjectType::Notification, Right::Send)?;
                o.ipc.signal(m, by.queue, by.badge);
                Step::Done(Ok(0))
            }
            Syscall::NtfnWait => {
                let by = by(o, ObjectType::Notification, Right::Receive)?;
                o.ipc.wait_signal(i, who, &by)
            }
            Syscall::NtfnPoll => {
                let by = by(o, ObjectType::Notification, Right::Receive)?;
                Step::Done(Ok(o.ipc.take_word(by.queue)))
            }
            _ => unreachable!("not an IPC call"),
        })
    })?;
    match step {
        Step::Done(answer) => answer,
        Step::Wait => wait(&me, deadline, m.woken),
    }
}

/// Wait for the answer to a call. `next` may run in this thread's place.
fn wait(me: &Thread, deadline: Option<u64>, mut next: Option<ThreadId>) -> Answer {
    let i = me.id().index();
    let cancel = |e| with_objects(|o| o.ipc.cancel(&mut Waker::default(), i, e));
    loop {
        match with_objects(|o| o.ipc.poll(i)) {
            Poll::Done(answer) => return answer,
            // The thread ends on its way out.
            Poll::Gone => return Err(Error::Cancelled),
            Poll::Waiting => {}
        }
        // Suspended or destroyed before it waited. If that comes after this
        // line, it also wakes the thread, and the park ends at once.
        if me.interrupted() {
            cancel(Error::Cancelled);
        } else if sched::park_for(next.take(), deadline) == sched::Unparked::TimedOut {
            cancel(Error::Timeout);
        }
    }
}
