//! Threads that send, receive, die and lose their capabilities, against a
//! machine that records what reaches them.

use std::collections::BTreeMap;

use fzkml_abi::{Error, MSG_FLAG_CALL, MSG_FLAG_KERNEL, ObjectType, Right};
use fzkml_cap::{Caps, KERNEL, NewProcess, ObjId, Refine, Transfer, Watcher};
use fzkml_ipc::{
    Delivery, Ipc, MAX_ORPHANS, Machine, Message, Poll, QueueId, ReportId, Step, Through,
};

const THREADS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Got {
    label: u64,
    data: Vec<u64>,
    slots: Vec<u32>,
    badge: u64,
    flags: u32,
}

#[derive(Default)]
struct M {
    unmapped: [bool; THREADS],
    inbox: [Vec<Got>; THREADS],
    woken: [u32; THREADS],
}

impl Machine<usize> for M {
    fn mapped(&mut self, t: &usize) -> bool {
        !self.unmapped[*t]
    }

    fn deliver(&mut self, t: &usize, d: &Delivery<'_>) {
        assert!(!self.unmapped[*t]);
        self.inbox[*t].push(Got {
            label: d.label,
            data: d.data.to_vec(),
            slots: d.slots.to_vec(),
            badge: d.badge,
            flags: d.flags,
        });
    }

    fn wake(&mut self, t: &usize) {
        self.woken[*t] += 1;
    }
}

/// The kernel's side of an object: a queue, or nothing.
type Payload = Option<QueueId>;

/// What the kernel does with a deletion.
struct Watch<'a>(&'a mut Ipc<usize>, &'a mut M);

impl Watcher<Payload> for Watch<'_> {
    fn deleted(&mut self, serial: u64, with_holder: bool) {
        self.0.deleted(self.1, serial, with_holder);
    }

    fn ended(&mut self, _: ObjectType, payload: Payload) {
        if let Some(q) = payload {
            self.0.destroy(self.1, q);
        }
    }
}

/// Two processes, `p` with threads 0 to 3 and `q` with 4 to 7. The kernel has
/// the original of an endpoint in slot 9 and of a notification in 10, and both
/// processes a copy of each, with every right, in slots 1 and 2.
struct World {
    caps: Caps<Payload>,
    ipc: Ipc<usize>,
    m: M,
    p: ObjId,
    q: ObjId,
}

fn msg(label: u64, data: &[u64], send: &[(u32, bool)]) -> Message {
    let mut m = Message::EMPTY;
    m.label = label;
    m.words = data.len();
    m.data[..data.len()].copy_from_slice(data);
    m.caps = send.len();
    for (to, &(slot, moves)) in m.send.iter_mut().zip(send) {
        *to = Transfer { slot, moves };
    }
    m
}

const DONE: Step = Step::Done(Ok(0));

fn failed(e: Error) -> Step {
    Step::Done(Err(e))
}

impl World {
    fn new() -> World {
        let mut caps = Caps::new(None, 32, 1 << 24).unwrap();
        let mut ipc = Ipc::new(THREADS).unwrap();
        let new = NewProcess {
            quota: 1 << 20,
            slots: 16,
        };
        let p = caps.create_boot_process(1, 2, new, None, None).unwrap();
        let q = caps.create_boot_process(3, 4, new, None, None).unwrap();
        for (slot, kind) in [(9, ObjectType::Endpoint), (10, ObjectType::Notification)] {
            let queue = ipc.create();
            caps.create_boot_object(kind, slot, 0, queue).unwrap();
            for to in [p, q] {
                caps.grant(slot, (to, slot - 8), kind.defined_rights())
                    .unwrap();
            }
        }
        World {
            caps,
            ipc,
            m: M::default(),
            p,
            q,
        }
    }

    fn process(&self, t: usize) -> ObjId {
        if t < 4 { self.p } else { self.q }
    }

    fn through(&mut self, t: usize, slot: u32, right: Right, wait: bool) -> Result<Through, Error> {
        let process = self.process(t);
        let kind = self.caps.identify(process, slot)?.0.kind;
        let cap = self.caps.lookup(process, slot, kind, right)?;
        let serial = self.caps.watch(process, slot)?;
        Ok(Through {
            queue: self.caps.payload(cap.object).unwrap().unwrap(),
            badge: cap.badge,
            grant: cap.has(Right::Grant),
            serial,
            wait,
        })
    }

    fn send(&mut self, t: usize, slot: u32, m: &Message, call: bool, wait: bool) -> Step {
        let by = match self.through(t, slot, Right::Send, wait) {
            Ok(by) => by,
            Err(e) => return failed(e),
        };
        let process = self.process(t);
        let offered = [12, 13, 14, 15];
        let step = self.ipc.send(
            &mut self.caps,
            &mut self.m,
            t,
            || (t, process),
            &by,
            m,
            offered,
            call,
        );
        self.check();
        step
    }

    fn recv(&mut self, t: usize, slot: u32, offered: [u32; 4], wait: bool) -> Step {
        let by = match self.through(t, slot, Right::Receive, wait) {
            Ok(by) => by,
            Err(e) => return failed(e),
        };
        let process = self.process(t);
        let who = || (t, process);
        let step = self
            .ipc
            .receive(&mut self.caps, &mut self.m, t, who, &by, offered);
        self.check();
        step
    }

    fn reply(&mut self, t: usize, m: &Message) -> Result<(), Error> {
        let r = self.ipc.reply(&mut self.caps, &mut self.m, t, m);
        self.check();
        r
    }

    fn wait_signal(&mut self, t: usize, wait: bool) -> Step {
        let by = self.through(t, 2, Right::Receive, wait).unwrap();
        let process = self.process(t);
        let step = self.ipc.wait_signal(t, || (t, process), &by);
        self.check();
        step
    }

    fn delete(&mut self, who: ObjId, slot: u32) {
        self.caps
            .delete(who, slot, &mut Watch(&mut self.ipc, &mut self.m))
            .unwrap();
        self.check();
    }

    fn check(&self) {
        self.ipc.assert_invariants();
        self.caps.assert_invariants();
    }

    fn last(&self, t: usize) -> &Got {
        self.m.inbox[t].last().unwrap()
    }

    fn answer(&mut self, t: usize) -> Poll {
        self.ipc.poll(t)
    }

    /// A report connected to the endpoint in the kernel's slot 9.
    fn report(&mut self) -> ReportId {
        let r = self.ipc.create_report().unwrap();
        let cap = self.caps.identify(KERNEL, 9).unwrap().0;
        let queue = self.caps.payload(cap.object).unwrap().unwrap();
        self.ipc.connect(r, queue, 5, 1000 + u64::from(cap.rights));
        r
    }
}

fn error(e: Error) -> Poll {
    Poll::Done(Err(e))
}

#[test]
fn send_and_receive_meet_in_either_order() {
    let mut w = World::new();
    assert_eq!(w.recv(4, 1, [0; 4], true), Step::Wait);
    assert_eq!(w.answer(4), Poll::Waiting);
    assert_eq!(w.send(0, 1, &msg(7, &[1, 2, 3], &[]), false, false), DONE);
    assert_eq!(w.answer(4), Poll::Done(Ok(0)));
    assert_eq!(w.m.woken[4], 1);
    let got = Got {
        label: 7,
        data: vec![1, 2, 3],
        slots: vec![],
        badge: 0,
        flags: 0,
    };
    assert_eq!(w.last(4), &got);

    assert_eq!(
        w.send(0, 1, &msg(7, &[1, 2, 3], &[]), false, true),
        Step::Wait
    );
    assert_eq!(w.recv(4, 1, [0; 4], false), DONE);
    assert_eq!(w.answer(0), Poll::Done(Ok(0)));
    assert_eq!(w.last(4), &got);

    // Nobody there.
    let e = failed(Error::WouldBlock);
    assert_eq!(w.send(0, 1, &msg(7, &[], &[]), false, false), e);
    assert_eq!(w.send(0, 1, &msg(7, &[], &[]), true, false), e);
    assert_eq!(w.recv(0, 1, [0; 4], false), e);
}

#[test]
fn both_queues_are_first_in_first_out() {
    let mut w = World::new();
    for t in 0..4 {
        assert_eq!(
            w.send(t, 1, &msg(t as u64, &[], &[]), false, true),
            Step::Wait
        );
    }
    w.ipc.cancel(&mut w.m, 1, Error::Timeout);
    assert_eq!(w.answer(1), error(Error::Timeout));
    for label in [0, 2, 3] {
        assert_eq!(w.recv(4, 1, [0; 4], false), DONE);
        assert_eq!(w.last(4).label, label);
        assert_eq!(w.answer(label as usize), Poll::Done(Ok(0)));
    }
    for t in 4..8 {
        assert_eq!(w.recv(t, 1, [0; 4], true), Step::Wait);
    }
    for t in 4..8 {
        assert_eq!(w.send(0, 1, &msg(t as u64, &[], &[]), false, false), DONE);
        assert_eq!(w.last(t).label, t as u64);
    }
}

#[test]
fn a_call_gets_its_reply() {
    let mut w = World::new();
    for server_first in [true, false] {
        if server_first {
            assert_eq!(w.recv(4, 1, [0; 4], true), Step::Wait);
            assert_eq!(w.send(0, 1, &msg(1, &[5], &[]), true, true), Step::Wait);
            assert_eq!(w.answer(4), Poll::Done(Ok(0)));
        } else {
            assert_eq!(w.send(0, 1, &msg(1, &[5], &[]), true, true), Step::Wait);
            assert_eq!(w.recv(4, 1, [0; 4], true), DONE);
        }
        assert_eq!(w.last(4).flags, MSG_FLAG_CALL);
        assert_eq!(w.answer(0), Poll::Waiting);
        // One reply at a time.
        assert_eq!(w.recv(4, 1, [0; 4], true), failed(Error::InvalidState));
        assert_eq!(w.reply(4, &msg(2, &[6], &[])), Ok(()));
        assert_eq!(w.answer(0), Poll::Done(Ok(0)));
        assert_eq!((w.last(0).label, w.last(0).flags), (2, 0));
        assert_eq!(w.reply(4, &msg(2, &[], &[])), Err(Error::NoReplyPending));
    }
}

#[test]
fn a_dead_server_unblocks_its_client() {
    let mut w = World::new();
    w.send(0, 1, &msg(1, &[], &[]), true, true);
    w.recv(4, 1, [0; 4], true);
    w.ipc.forget(&mut w.m, 4);
    w.check();
    assert_eq!(w.answer(0), error(Error::ObjectDestroyed));

    // The process's end does the same, and to those that wait.
    w.send(0, 1, &msg(1, &[], &[]), true, true);
    w.recv(4, 1, [0; 4], true);
    w.recv(5, 1, [0; 4], true);
    let q = w.q;
    w.ipc.forget_process(&mut w.m, q);
    w.check();
    assert_eq!(w.answer(0), error(Error::ObjectDestroyed));
    assert_eq!(w.answer(5), Poll::Gone);
}

#[test]
fn a_client_that_gave_up_gets_no_reply() {
    let mut w = World::new();
    for dies in [false, true] {
        w.send(0, 1, &msg(1, &[], &[]), true, true);
        w.recv(4, 1, [0; 4], true);
        if dies {
            w.ipc.forget(&mut w.m, 0);
        } else {
            w.ipc.cancel(&mut w.m, 0, Error::Timeout);
            assert_eq!(w.answer(0), error(Error::Timeout));
        }
        w.check();
        let before = w.m.inbox[0].len();
        assert_eq!(w.reply(4, &msg(2, &[], &[])), Err(Error::NoReplyPending));
        assert_eq!(w.m.inbox[0].len(), before);
        // And the server can go on.
        assert_eq!(w.recv(4, 1, [0; 4], false), failed(Error::WouldBlock));
    }
}

#[test]
fn revocation_and_destruction_wake_the_waiting() {
    let mut w = World::new();
    // One waits to send, one for a reply, through the same capability.
    w.recv(4, 1, [0; 4], true);
    w.send(0, 1, &msg(1, &[], &[]), true, true);
    w.send(1, 1, &msg(2, &[], &[]), false, true);
    w.wait_signal(5, true);
    let p = w.p;
    w.delete(p, 1);
    assert_eq!(w.answer(1), error(Error::Revoked));
    assert_eq!(w.answer(0), Poll::Waiting, "its message was received");
    assert_eq!(w.answer(4), Poll::Done(Ok(0)));
    assert_eq!(w.reply(4, &msg(3, &[], &[])), Ok(()));
    assert_eq!(w.answer(0), Poll::Done(Ok(0)));

    w.recv(4, 1, [0; 4], true);
    w.delete(KERNEL, 9);
    assert_eq!(w.answer(4), error(Error::ObjectDestroyed));
    w.delete(KERNEL, 10);
    assert_eq!(w.answer(5), error(Error::ObjectDestroyed));

    // A moved capability still counts.
    let mut w = World::new();
    w.recv(4, 1, [0; 4], true);
    w.caps.move_to(w.q, 1, 0, 6).unwrap();
    assert_eq!(w.answer(4), Poll::Waiting);
    let mut watch = Watch(&mut w.ipc, &mut w.m);
    w.caps.revoke(KERNEL, 9, &mut watch).unwrap();
    assert_eq!(w.answer(4), error(Error::Revoked));
}

#[test]
fn capabilities_go_with_the_message_or_not_at_all() {
    let mut w = World::new();
    let (p, q) = (w.p, w.q);
    let ntfn = w.caps.identify(p, 2).unwrap().0;
    // Slots 0, 1 (full), 20 (outside) and a repeated one are not offers.
    assert_eq!(w.recv(4, 1, [0, 1, 5, 5], true), Step::Wait);
    let two = msg(1, &[], &[(2, false), (1, true)]);
    let e = failed(Error::TransferRefused);
    assert_eq!(w.send(0, 1, &two, false, true), e);
    assert_eq!(w.answer(4), Poll::Waiting, "the receiver is not told");
    assert!(w.caps.identify(q, 5).is_err());
    w.ipc.cancel(&mut w.m, 4, Error::Timeout);
    w.answer(4);

    // Copy one and move the other, the endpoint it goes through.
    assert_eq!(w.recv(4, 1, [20, 5, 6, 7], true), Step::Wait);
    assert_eq!(w.send(0, 1, &two, false, true), DONE);
    w.answer(4);
    assert_eq!(w.last(4).slots, [5, 6]);
    assert_eq!(w.caps.identify(q, 5).unwrap(), (ntfn, false));
    assert_eq!(w.caps.identify(q, 6).unwrap().0.kind, ObjectType::Endpoint);
    assert_eq!(w.caps.identify(p, 1), Err(Error::EmptySlot));
    assert_eq!(w.caps.identify(p, 2).unwrap().0, ntfn);
    // The copy is the sender's child.
    w.delete(p, 2);
    assert_eq!(w.caps.identify(q, 5), Err(Error::EmptySlot));
}

#[test]
fn a_message_with_capabilities_is_checked_before_it_waits() {
    let mut w = World::new();
    let p = w.p;
    let (copy, send, grant) = (Right::Copy.bit(), Right::Send.bit(), Right::Grant.bit());
    w.caps
        .copy(p, 1, 0, 3, send | grant, Refine::Nothing)
        .unwrap();
    w.caps
        .copy(p, 1, 0, 4, send | copy, Refine::Badge(9))
        .unwrap();
    let mut try_send =
        |slot, caps: &[(u32, bool)]| w.send(0, slot, &msg(1, &[], caps), false, false);
    // Rows 1 to 3: GRANT, the slots, COPY.
    assert_eq!(
        try_send(4, &[(20, true)]),
        failed(Error::InsufficientRights)
    );
    assert_eq!(try_send(3, &[(20, true)]), failed(Error::InvalidSlot));
    assert_eq!(try_send(3, &[(0, true)]), failed(Error::EmptySlot));
    assert_eq!(
        try_send(3, &[(3, false), (8, true)]),
        failed(Error::EmptySlot)
    );
    assert_eq!(
        try_send(3, &[(2, true), (2, true)]),
        failed(Error::InvalidSlot)
    );
    assert_eq!(
        try_send(3, &[(3, false)]),
        failed(Error::InsufficientRights)
    );
    assert_eq!(try_send(3, &[(3, true)]), failed(Error::WouldBlock));

    // The slot is emptied while the sender waits: it fails, and the receiver
    // goes on to the next.
    assert_eq!(
        w.send(0, 1, &msg(1, &[], &[(3, true)]), false, true),
        Step::Wait
    );
    assert_eq!(w.send(1, 4, &msg(2, &[], &[]), false, true), Step::Wait);
    w.delete(p, 3);
    assert_eq!(w.recv(4, 1, [5, 6, 7, 8], true), DONE);
    assert_eq!(w.answer(0), error(Error::EmptySlot));
    assert_eq!((w.last(4).label, w.last(4).badge), (2, 9));
}

#[test]
fn a_reply_carries_capabilities_by_the_receiving_capability() {
    let mut w = World::new();
    let q = w.q;
    let receive = Right::Receive.bit();
    w.caps.copy(q, 1, 0, 3, receive, Refine::Nothing).unwrap();
    let with_cap = msg(2, &[], &[(2, false)]);
    for (slot, result) in [(3, Err(Error::InsufficientRights)), (1, Ok(()))] {
        w.send(0, 1, &msg(1, &[], &[]), true, true);
        assert_eq!(w.recv(4, slot, [0; 4], true), DONE);
        // Another call through another capability changes nothing.
        assert_eq!(
            w.send(4, 1, &msg(9, &[], &[]), true, false),
            failed(Error::WouldBlock)
        );
        assert_eq!(w.reply(4, &with_cap), result);
        if result.is_err() {
            assert_eq!(w.answer(0), Poll::Waiting, "still owed");
            assert_eq!(w.reply(4, &msg(2, &[], &[])), Ok(()));
        } else {
            assert_eq!(w.last(0).slots, [12]);
        }
        assert_eq!(w.answer(0), Poll::Done(Ok(0)));
    }
}

#[test]
fn a_dropped_reply_does_not_leave_the_client_waiting() {
    let mut w = World::new();
    let five = msg(2, &[], &[(1, false), (2, false)]);
    let mut run = |fill: bool, m: Option<&Message>| {
        if fill {
            // The client offers slots 12 to 15.
            for slot in 12..16 {
                let _ = w
                    .caps
                    .copy(w.p, 2, 0, slot, Right::Copy.bit(), Refine::Nothing);
            }
        }
        w.send(0, 1, &msg(1, &[], &[]), true, true);
        w.recv(4, 1, [0; 4], true);
        w.ipc.reply_or_drop(&mut w.caps, &mut w.m, 4, m);
        w.check();
        assert!(!w.ipc.owes_reply(4));
        w.answer(0)
    };
    assert_eq!(run(false, Some(&msg(2, &[], &[]))), Poll::Done(Ok(0)));
    assert_eq!(run(false, None), error(Error::ObjectDestroyed));
    let missing = msg(2, &[], &[(9, true)]);
    assert_eq!(run(false, Some(&missing)), error(Error::ObjectDestroyed));
    assert_eq!(run(true, Some(&five)), error(Error::TransferRefused));
}

#[test]
fn an_unmapped_buffer_fails_its_own_thread() {
    let mut w = World::new();
    // Of two receivers, the first loses its buffer: the second gets it.
    w.recv(4, 1, [0; 4], true);
    w.recv(5, 1, [0; 4], true);
    w.m.unmapped[4] = true;
    assert_eq!(w.send(0, 1, &msg(1, &[], &[]), false, false), DONE);
    assert_eq!(w.answer(4), error(Error::InvalidAddress));
    assert_eq!(w.answer(5), Poll::Done(Ok(0)));
    // A sender's, likewise.
    w.send(0, 1, &msg(1, &[], &[]), false, true);
    w.send(1, 1, &msg(2, &[], &[]), false, true);
    w.m.unmapped[0] = true;
    assert_eq!(w.recv(5, 1, [0; 4], false), DONE);
    assert_eq!(w.last(5).label, 2);
    assert_eq!(w.answer(0), error(Error::InvalidAddress));
    // A client's, before the reply.
    w.answer(1);
    w.send(1, 1, &msg(3, &[], &[]), true, true);
    w.recv(5, 1, [0; 4], false);
    w.m.unmapped[1] = true;
    assert_eq!(w.reply(5, &msg(1, &[], &[])), Err(Error::NoReplyPending));
    assert_eq!(w.answer(1), error(Error::InvalidAddress));
}

#[test]
fn signals_are_joined_and_never_lost() {
    let mut w = World::new();
    let cap = w.caps.identify(KERNEL, 10).unwrap().0;
    let q = w.caps.payload(cap.object).unwrap().unwrap();
    assert_eq!(w.wait_signal(0, false), failed(Error::WouldBlock));
    w.ipc.signal(&mut w.m, q, 0);
    w.ipc.signal(&mut w.m, q, 6);
    w.ipc.signal(&mut w.m, q, 6);
    assert_eq!(w.wait_signal(0, false), Step::Done(Ok(7)));
    assert_eq!(w.ipc.take_word(q), 0);
    // One waiter for each.
    w.wait_signal(0, true);
    w.wait_signal(1, true);
    w.ipc.signal(&mut w.m, q, 8);
    assert_eq!(w.answer(0), Poll::Done(Ok(8)));
    assert_eq!(w.answer(1), Poll::Waiting);
    w.ipc.signal(&mut w.m, q, 0);
    assert_eq!(w.answer(1), Poll::Done(Ok(1)));
    assert_eq!(w.ipc.take_word(q), 0);
}

#[test]
fn reports_queue_with_messages_and_replace_each_other() {
    let mut w = World::new();
    let r = w.report();
    w.send(0, 1, &msg(1, &[], &[]), false, true);
    w.ipc.report(&mut w.m, r, 1, &[1, 2, 3]);
    w.send(1, 1, &msg(2, &[], &[]), false, true);
    w.ipc.report(&mut w.m, r, 2, &[9]);
    w.check();
    let mut got = Vec::new();
    while w.recv(4, 1, [0; 4], false) == DONE {
        got.push(w.last(4).clone());
    }
    assert_eq!(got.iter().map(|g| g.flags).collect::<Vec<_>>(), [0, 1, 0]);
    assert_eq!((got[1].label, &got[1].data[..]), (2, &[9][..]));
    assert_eq!((got[1].badge, got[1].flags), (5, MSG_FLAG_KERNEL));

    // To a waiting receiver, past one without a buffer.
    w.recv(4, 1, [0; 4], true);
    w.recv(5, 1, [0; 4], true);
    w.m.unmapped[4] = true;
    w.ipc.report(&mut w.m, r, 1, &[4]);
    w.check();
    assert_eq!(w.answer(4), error(Error::InvalidAddress));
    assert_eq!(w.answer(5), Poll::Done(Ok(0)));
    assert_eq!(w.last(5).data, [4]);
}

#[test]
fn reports_end_with_the_endpoint_or_its_capability() {
    let mut w = World::new();
    let serial = 1000 + u64::from(ObjectType::Endpoint.defined_rights());
    for with_holder in [false, true] {
        let r = w.report();
        w.ipc.report(&mut w.m, r, 1, &[1]);
        w.ipc.deleted(&mut w.m, serial, with_holder);
        w.check();
        if with_holder {
            // The report of its destruction, after its capability went.
            w.ipc.report(&mut w.m, r, 2, &[3]);
            w.ipc.release_report(r);
            w.check();
            assert_eq!(w.recv(4, 1, [0; 4], false), DONE);
            assert_eq!(w.last(4).data, [3]);
        } else {
            w.ipc.report(&mut w.m, r, 1, &[2]);
            w.ipc.release_report(r);
        }
        w.check();
        assert_eq!(w.recv(4, 1, [0; 4], false), failed(Error::WouldBlock));
    }

    // Only so many of the dead.
    for i in 0..MAX_ORPHANS as u64 + 5 {
        let r = w.report();
        w.ipc.report(&mut w.m, r, 2, &[i]);
        w.ipc.release_report(r);
        w.check();
    }
    let mut got = Vec::new();
    while w.recv(4, 1, [0; 4], false) == DONE {
        got.push(w.last(4).data[0]);
    }
    assert_eq!(got, (5..MAX_ORPHANS as u64 + 5).collect::<Vec<_>>());
    let r = w.report();
    w.ipc.report(&mut w.m, r, 1, &[1]);
    w.delete(KERNEL, 9);
    w.ipc.report(&mut w.m, r, 1, &[1]);
    w.ipc.release_report(r);
    w.check();
}

/// xorshift64*.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) % n
    }
}

/// Every message a sender was told is sent arrived once, no other did, and
/// every call that ended well had its own reply.
#[test]
fn random_traffic_loses_nothing() {
    let cases = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(if cfg!(miri) { 3 } else { 300 });
    let mut outcomes = BTreeMap::<String, u32>::new();
    for case in 0..cases {
        let mut rng = Rng(0x9E37_79B9 + case);
        let mut w = World::new();
        // What each thread waits for: (label, call).
        let mut waiting: [Option<(u64, bool)>; THREADS] = [None; THREADS];
        let mut receiving = [false; THREADS];
        // The label each server owes a reply to.
        let mut owed: [Option<u64>; THREADS] = [None; THREADS];
        let mut sent = BTreeMap::<u64, bool>::new();
        let mut next = 1_u64;
        for _ in 0..200 {
            let t = rng.below(THREADS as u64) as usize;
            let busy = waiting[t].is_some() || receiving[t];
            match rng.below(12) {
                0..=3 if !busy => {
                    let call = rng.below(2) == 0;
                    let label = next;
                    next += 1;
                    let n = rng.below(65) as usize;
                    let data: Vec<u64> = (0..n as u64).map(|i| label * 100 + i).collect();
                    match w.send(t, 1, &msg(label, &data, &[]), call, rng.below(4) != 0) {
                        Step::Wait => waiting[t] = Some((label, call)),
                        Step::Done(r) => {
                            sent.insert(label, r.is_ok());
                        }
                    }
                }
                4..=7 if !busy => match w.recv(t, 1, [0; 4], rng.below(4) != 0) {
                    Step::Wait => receiving[t] = true,
                    Step::Done(Err(Error::InvalidState)) => assert!(owed[t].is_some()),
                    Step::Done(_) => {}
                },
                8 | 9 if !busy => {
                    let owes = w.ipc.owes_reply(t);
                    let label = owed[t].take().map_or(0, |l| l | 1 << 40);
                    assert_eq!(w.reply(t, &msg(label, &[], &[])).is_ok(), owes);
                }
                10 if rng.below(3) == 0 => w.ipc.cancel(&mut w.m, t, Error::Timeout),
                11 if rng.below(6) == 0 => {
                    w.ipc.forget(&mut w.m, t);
                    if let Some((label, _)) = waiting[t].take() {
                        sent.insert(label, false);
                    }
                    (receiving[t], owed[t]) = (false, None);
                }
                _ => {}
            }
            w.check();
            // Deliveries: calls to be replied to.
            for t in 0..THREADS {
                for got in core::mem::take(&mut w.m.inbox[t]) {
                    if got.label & 1 << 40 != 0 {
                        let (label, call) = waiting[t].expect("a reply out of nowhere");
                        assert!(call && got.label == label | 1 << 40, "someone else's reply");
                        continue;
                    }
                    let want = (0..got.data.len() as u64).map(|i| got.label * 100 + i);
                    assert!(got.data.iter().copied().eq(want));
                    let twice = sent.insert(got.label + (1 << 50), true);
                    assert!(twice.is_none(), "delivered twice");
                    if got.flags == MSG_FLAG_CALL {
                        owed[t] = Some(got.label);
                    }
                }
                if (waiting[t].is_some() || receiving[t])
                    && let Poll::Done(r) = w.answer(t)
                {
                    receiving[t] = false;
                    if let Some((label, call)) = waiting[t].take() {
                        *outcomes.entry(format!("call={call} {r:?}")).or_default() += 1;
                        sent.insert(label, r.is_ok());
                    }
                }
            }
        }
        for (label, ok) in sent.range(..1 << 50) {
            let arrived = sent.contains_key(&(label + (1 << 50)));
            // A call can fail after its message has arrived.
            assert!(!ok || arrived, "message {label} was lost");
        }
    }
    println!("{outcomes:?}");
    assert!(outcomes.len() >= 5);
}
