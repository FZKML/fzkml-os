//! Endpoints and notifications (ADR 0008, "IPC"; KOS-306): which thread waits
//! for what, who meets whom, and what each of them gets.
//!
//! The kernel holds one lock over an [`Ipc`] and the capability tables, asks
//! `fzkml-cap` whether the caller may, and then calls here. A call answers at
//! once ([`Step::Done`]) or leaves the thread waiting ([`Step::Wait`]); the
//! kernel then blocks it until [`Ipc::poll`] has the answer. Whoever completes
//! a waiting thread's call does all of its work, the copying included, so a
//! thread that wakes has nothing left to do and can be ended at any time.
//!
//! What only the kernel can do is behind [`Machine`]: reading and writing the
//! threads' IPC buffers, and waking them.
//!
//! - **A message is copied into the kernel once**, when it is sent, so another
//!   thread of the sender cannot change it after it was checked.
//! - **Memory** is per thread, endpoint, notification and process, taken when
//!   those are made. No call allocates, and queues are links through the
//!   threads' entries.
//! - **Reports** (ADR 0008) are messages without a sending thread. Each
//!   process has one [`ReportId`], with room for the one report it can have
//!   undelivered.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::vec::Vec;

use fzkml_abi::{Error, MAX_CAPS, MAX_WORDS, MSG_FLAG_CALL, MSG_FLAG_KERNEL};
use fzkml_cap::{Caps, ObjId, Transfer};

/// How many undelivered reports of destroyed processes an endpoint keeps.
/// Nobody pays for these any more, so there is a limit; the oldest goes first.
pub const MAX_ORPHANS: usize = 16;

/// What a thread sends: its IPC buffer, checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    pub label: u64,
    /// How many of `data` are used.
    pub words: usize,
    /// How many of `send` are used.
    pub caps: usize,
    pub send: [Transfer; MAX_CAPS],
    pub data: [u64; MAX_WORDS],
}

impl Message {
    pub const EMPTY: Message = Message {
        label: 0,
        words: 0,
        caps: 0,
        send: [Transfer {
            slot: 0,
            moves: false,
        }; MAX_CAPS],
        data: [0; MAX_WORDS],
    };
}

/// What the kernel writes into a receiver's IPC buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delivery<'a> {
    pub label: u64,
    pub data: &'a [u64],
    /// The receiver's slots that hold the capabilities now.
    pub slots: &'a [u32],
    pub badge: u64,
    /// `MSG_FLAG_*`.
    pub flags: u32,
}

/// What the kernel does for this crate, for a thread it calls `K`.
pub trait Machine<K> {
    /// Whether the thread's IPC buffer can be read and written now.
    fn mapped(&mut self, thread: &K) -> bool;
    /// Write into the thread's IPC buffer, which is [`mapped`](Self::mapped).
    fn deliver(&mut self, thread: &K, message: &Delivery<'_>);
    /// The thread's call has its answer: let it run.
    fn wake(&mut self, thread: &K);
}

/// What a call came to: its result, a signal word for `ntfn_wait` and
/// otherwise 0.
pub type Answer = Result<u64, Error>;

/// What the kernel does after a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Done(Answer),
    /// Block the thread and [`poll`](Ipc::poll).
    Wait,
}

/// The state of a waiting call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    Waiting,
    Done(Answer),
    /// The thread was [forgotten](Ipc::forget): it is about to end.
    Gone,
}

/// The queues of an endpoint, or a notification and its waiters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct QueueId(u32);

/// The place for a process's undelivered report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ReportId(u32);

/// The capability a call goes through, already checked, and how long the
/// caller will wait.
#[derive(Clone, Copy, Debug)]
pub struct Through {
    pub queue: QueueId,
    pub badge: u64,
    /// Whether it has `GRANT`.
    pub grant: bool,
    /// From [`Caps::watch`].
    pub serial: u64,
    /// False for a timeout of 0.
    pub wait: bool,
}

const NIL: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    /// In a queue, to send; `true` if it wants a reply.
    Send(bool),
    /// In a queue, to receive.
    Receive,
    /// In a queue, for a signal.
    Signal,
    /// Its call was received by this thread.
    Reply(u32),
}

impl State {
    fn queued(self) -> bool {
        matches!(self, State::Send(_) | State::Receive | State::Signal)
    }
}

#[derive(Debug)]
struct Thread<K> {
    /// `None` until it first calls, and once it has ended.
    who: Option<(K, ObjId)>,
    state: State,
    answer: Option<Answer>,
    /// While queued: where, by what capability, since when.
    queue: u32,
    serial: u64,
    seq: u64,
    prev: u32,
    next: u32,
    /// Of the endpoint capability used last to send or receive.
    badge: u64,
    grant: bool,
    message: Message,
    offered: [u32; MAX_CAPS],
    /// The caller it owes a reply, and the badge and `GRANT` of the
    /// capability it received the call through.
    client: Option<u32>,
    reply_badge: u64,
    reply_grant: bool,
}

#[derive(Clone, Copy, Debug)]
struct List {
    first: u32,
    last: u32,
}

impl List {
    const EMPTY: List = List {
        first: NIL,
        last: NIL,
    };
}

#[derive(Clone, Copy, Debug)]
struct Queue {
    used: bool,
    /// Threads that wait to send.
    senders: List,
    /// Threads that wait to receive, or for a signal.
    waiters: List,
    /// Undelivered reports.
    reports: List,
    /// A notification's word.
    word: u64,
    /// The next free entry.
    free: u32,
}

const QUEUE: Queue = Queue {
    used: true,
    senders: List::EMPTY,
    waiters: List::EMPTY,
    reports: List::EMPTY,
    word: 0,
    free: NIL,
};

#[derive(Clone, Copy, Debug)]
struct Report {
    used: bool,
    /// The fault endpoint, unless it or the capability to it is gone.
    queue: u32,
    serial: u64,
    badge: u64,
    /// In the queue, since when.
    queued: bool,
    seq: u64,
    prev: u32,
    next: u32,
    /// Its process is gone; the entry is free once this is delivered.
    orphan: bool,
    label: u64,
    words: usize,
    data: [u64; REPORT_WORDS],
    free: u32,
}

/// The most words in a report.
pub const REPORT_WORDS: usize = 6;

/// Why a message did not get across.
enum Failed {
    /// The sender's call fails.
    Sender(Error),
    /// The receiver's buffer is gone, so its call fails.
    Receiver,
}

/// Every thread's IPC state, and every endpoint and notification.
#[derive(Debug)]
pub struct Ipc<K> {
    threads: Vec<Thread<K>>,
    queues: Vec<Queue>,
    free_queue: u32,
    reports: Vec<Report>,
    free_report: u32,
    seq: u64,
}

impl<K> Ipc<K> {
    /// For up to `threads` threads, which the kernel numbers from 0; `None`
    /// without memory for them.
    #[must_use]
    pub fn new(threads: usize) -> Option<Self> {
        let mut v = Vec::new();
        v.try_reserve_exact(threads).ok()?;
        v.resize_with(threads, || Thread {
            who: None,
            state: State::Idle,
            answer: None,
            queue: NIL,
            serial: 0,
            seq: 0,
            prev: NIL,
            next: NIL,
            badge: 0,
            grant: false,
            message: Message::EMPTY,
            offered: [0; MAX_CAPS],
            client: None,
            reply_badge: 0,
            reply_grant: false,
        });
        Some(Self {
            threads: v,
            queues: Vec::new(),
            free_queue: NIL,
            reports: Vec::new(),
            free_report: NIL,
            seq: 0,
        })
    }

    fn t(&mut self, i: u32) -> &mut Thread<K> {
        &mut self.threads[i as usize]
    }

    // --- Objects ----------------------------------------------------------

    /// Queues for a new endpoint or notification, or `None` without memory.
    pub fn create(&mut self) -> Option<QueueId> {
        if self.free_queue != NIL {
            let i = self.free_queue;
            self.free_queue = self.queues[i as usize].free;
            self.queues[i as usize] = QUEUE;
            return Some(QueueId(i));
        }
        self.queues.try_reserve(1).ok()?;
        self.queues.push(QUEUE);
        Some(QueueId(self.queues.len() as u32 - 1))
    }

    /// The object is destroyed: everyone who waits on it gets
    /// `ObjectDestroyed`, and reports to it are dropped.
    pub fn destroy(&mut self, m: &mut impl Machine<K>, q: QueueId) {
        for list in [Which::Senders, Which::Waiters] {
            while let Some(t) = self.first(q.0, list) {
                self.complete(m, t, Err(Error::ObjectDestroyed));
            }
        }
        for r in 0..self.reports.len() as u32 {
            if self.reports[r as usize].used && self.reports[r as usize].queue == q.0 {
                self.disconnect(r);
            }
        }
        let queue = &mut self.queues[q.0 as usize];
        assert!(queue.used, "destroyed twice");
        queue.used = false;
        queue.free = self.free_queue;
        self.free_queue = q.0;
    }

    /// The capability named `serial` was deleted: a thread whose call waits
    /// through it gets `Revoked`, and a process whose fault endpoint it was
    /// reports no more. If it went with that process, a report that is due
    /// still goes out.
    pub fn deleted(&mut self, m: &mut impl Machine<K>, serial: u64, with_holder: bool) {
        for i in 0..self.threads.len() as u32 {
            let t = self.t(i);
            if t.state.queued() && t.serial == serial {
                self.complete(m, i, Err(Error::Revoked));
            }
        }
        if !with_holder {
            for r in 0..self.reports.len() as u32 {
                let report = &self.reports[r as usize];
                if report.used && !report.orphan && report.serial == serial {
                    self.disconnect(r);
                }
            }
        }
    }

    // --- Threads ----------------------------------------------------------

    /// The state of a thread's call that had to wait.
    pub fn poll(&mut self, me: usize) -> Poll {
        let t = &mut self.threads[me];
        match t.answer.take() {
            Some(answer) => Poll::Done(answer),
            None if t.state == State::Idle => Poll::Gone,
            None => Poll::Waiting,
        }
    }

    /// End a thread's waiting call with `error`: `Timeout` or `Cancelled`.
    /// Does nothing if it does not wait.
    pub fn cancel(&mut self, m: &mut impl Machine<K>, thread: usize, error: Error) {
        if self.threads[thread].state != State::Idle {
            self.complete(m, thread as u32, Err(error));
        }
    }

    /// A thread is about to end. It leaves its queue, and a caller it owes a
    /// reply gets `ObjectDestroyed`.
    pub fn forget(&mut self, m: &mut impl Machine<K>, thread: usize) {
        let i = thread as u32;
        self.leave(i);
        if let Some(client) = self.t(i).client {
            self.complete(m, client, Err(Error::ObjectDestroyed));
        }
        let t = self.t(i);
        t.answer = None;
        if let Some((k, _)) = t.who.take() {
            m.wake(&k);
        }
    }

    /// [`forget`](Self::forget) every thread of a process that has stopped.
    pub fn forget_process(&mut self, m: &mut impl Machine<K>, process: ObjId) {
        for i in 0..self.threads.len() {
            if self.threads[i].who.as_ref().is_some_and(|w| w.1 == process) {
                self.forget(m, i);
            }
        }
    }

    /// Take the thread out of whatever it waits for.
    fn leave(&mut self, i: u32) {
        match self.t(i).state {
            State::Idle => {}
            State::Reply(server) => {
                debug_assert_eq!(self.t(server).client, Some(i));
                self.t(server).client = None;
            }
            State::Send(_) => self.unlink(Which::Senders, i),
            State::Receive | State::Signal => self.unlink(Which::Waiters, i),
        }
        self.t(i).state = State::Idle;
    }

    /// Give a waiting call its answer.
    fn complete(&mut self, m: &mut impl Machine<K>, i: u32, answer: Answer) {
        self.leave(i);
        let t = self.t(i);
        t.answer = Some(answer);
        if let Some((k, _)) = &t.who {
            m.wake(k);
        }
    }

    // --- Messages ---------------------------------------------------------

    /// `ep_send`, or `ep_call` if `call`.
    #[allow(clippy::too_many_arguments)]
    pub fn send<T>(
        &mut self,
        caps: &mut Caps<T>,
        m: &mut impl Machine<K>,
        me: usize,
        who: impl FnOnce() -> (K, ObjId),
        by: &Through,
        message: &Message,
        offered: [u32; MAX_CAPS],
        call: bool,
    ) -> Step {
        let i = self.enter(me, who);
        if let Err(e) = self.may_send(caps, i, message, by.grant) {
            return Step::Done(Err(e));
        }
        let t = self.t(i);
        t.message = *message;
        t.offered = offered;
        t.badge = by.badge;
        t.grant = by.grant;
        let flags = if call { MSG_FLAG_CALL } else { 0 };
        while let Some(r) = self.first(by.queue.0, Which::Waiters) {
            match self.pass(caps, m, (i, r), by.badge, flags) {
                Ok(()) => {
                    self.complete(m, r, Ok(0));
                    if !call {
                        return Step::Done(Ok(0));
                    }
                    self.owe(r, i);
                    return Step::Wait;
                }
                Err(Failed::Sender(e)) => return Step::Done(Err(e)),
                Err(Failed::Receiver) => self.complete(m, r, Err(Error::InvalidAddress)),
            }
        }
        self.wait(i, by, State::Send(call))
    }

    /// `ep_recv`.
    pub fn receive<T>(
        &mut self,
        caps: &mut Caps<T>,
        m: &mut impl Machine<K>,
        me: usize,
        who: impl FnOnce() -> (K, ObjId),
        by: &Through,
        offered: [u32; MAX_CAPS],
    ) -> Step {
        let i = self.enter(me, who);
        let t = self.t(i);
        if t.client.is_some() {
            return Step::Done(Err(Error::InvalidState));
        }
        t.offered = offered;
        t.badge = by.badge;
        t.grant = by.grant;
        let q = by.queue.0;
        loop {
            let sender = self.first(q, Which::Senders);
            let report = self.queues[q as usize].reports.first;
            let report_first = report != NIL
                && sender.is_none_or(|s| self.reports[report as usize].seq < self.t(s).seq);
            if report_first {
                if !self.hand_over(m, report, i) {
                    return Step::Done(Err(Error::InvalidAddress));
                }
                return Step::Done(Ok(0));
            }
            let Some(s) = sender else {
                break;
            };
            let call = self.t(s).state == State::Send(true);
            let badge = self.t(s).badge;
            let flags = if call { MSG_FLAG_CALL } else { 0 };
            match self.pass(caps, m, (s, i), badge, flags) {
                Ok(()) if call => {
                    self.leave(s);
                    self.owe(i, s);
                    return Step::Done(Ok(0));
                }
                Ok(()) => {
                    self.complete(m, s, Ok(0));
                    return Step::Done(Ok(0));
                }
                Err(Failed::Sender(e)) => self.complete(m, s, Err(e)),
                Err(Failed::Receiver) => return Step::Done(Err(Error::InvalidAddress)),
            }
        }
        self.wait(i, by, State::Receive)
    }

    /// `ep_reply`. If it fails for a reason of the sender's, the reply is
    /// still owed.
    ///
    /// # Errors
    ///
    /// `NoReplyPending`; what is wrong with the message's capabilities; or
    /// `TransferRefused`.
    pub fn reply<T>(
        &mut self,
        caps: &mut Caps<T>,
        m: &mut impl Machine<K>,
        me: usize,
        message: &Message,
    ) -> Result<(), Error> {
        let i = me as u32;
        let client = self.t(i).client.ok_or(Error::NoReplyPending)?;
        self.may_send(caps, i, message, self.threads[me].reply_grant)?;
        self.t(i).message = *message;
        let badge = self.threads[me].reply_badge;
        match self.pass(caps, m, (i, client), badge, 0) {
            Ok(()) => {
                self.complete(m, client, Ok(0));
                Ok(())
            }
            Err(Failed::Sender(e)) => Err(e),
            Err(Failed::Receiver) => {
                self.complete(m, client, Err(Error::InvalidAddress));
                Err(Error::NoReplyPending)
            }
        }
    }

    /// The reply part of `ep_reply_recv`: a reply that cannot be delivered is
    /// dropped. Its caller must not wait for ever, so its call then fails:
    /// with `TransferRefused` if it offered too few slots, and otherwise with
    /// `ObjectDestroyed`. `message` is `None` if the buffer held none.
    pub fn reply_or_drop<T>(
        &mut self,
        caps: &mut Caps<T>,
        m: &mut impl Machine<K>,
        me: usize,
        message: Option<&Message>,
    ) {
        let result = match message {
            Some(message) => self.reply(caps, m, me, message),
            None => Err(Error::InvalidArgument),
        };
        if let (Err(e), Some(client)) = (result, self.threads[me].client) {
            let e = match e {
                Error::TransferRefused => e,
                _ => Error::ObjectDestroyed,
            };
            self.complete(m, client, Err(e));
        }
    }

    /// Whether the thread owes a reply.
    #[must_use]
    pub fn owes_reply(&self, me: usize) -> bool {
        self.threads[me].client.is_some()
    }

    fn enter(&mut self, me: usize, who: impl FnOnce() -> (K, ObjId)) -> u32 {
        let t = &mut self.threads[me];
        debug_assert!(t.state == State::Idle && t.answer.is_none());
        t.who.get_or_insert_with(who);
        me as u32
    }

    fn may_send<T>(
        &self,
        caps: &Caps<T>,
        from: u32,
        message: &Message,
        grant: bool,
    ) -> Result<(), Error> {
        if message.caps == 0 {
            return Ok(());
        }
        if !grant {
            return Err(Error::InsufficientRights);
        }
        let process = self.process(from);
        caps.check_transfer(process, &message.send[..message.caps])
    }

    fn process(&self, i: u32) -> ObjId {
        let who = &self.threads[i as usize].who;
        who.as_ref().expect("a thread that never called").1
    }

    /// `server` received the call of `client`.
    fn owe(&mut self, server: u32, client: u32) {
        let t = self.t(server);
        debug_assert!(t.client.is_none());
        t.client = Some(client);
        t.reply_badge = t.badge;
        t.reply_grant = t.grant;
        self.t(client).state = State::Reply(server);
    }

    /// Copy the message of `from` to `to`, all of it or nothing.
    fn pass<T>(
        &mut self,
        caps: &mut Caps<T>,
        m: &mut impl Machine<K>,
        (from, to): (u32, u32),
        badge: u64,
        flags: u32,
    ) -> Result<(), Failed> {
        let (from_process, to_process) = (self.process(from), self.process(to));
        let (s, r) = (&self.threads[from as usize], &self.threads[to as usize]);
        let (Some((sender, _)), Some((receiver, _))) = (&s.who, &r.who) else {
            unreachable!("both have called");
        };
        if !m.mapped(sender) {
            return Err(Failed::Sender(Error::InvalidAddress));
        }
        if !m.mapped(receiver) {
            return Err(Failed::Receiver);
        }
        let msg = &s.message;
        let slots = if msg.caps == 0 {
            [0; MAX_CAPS]
        } else {
            caps.transfer(from_process, &msg.send[..msg.caps], to_process, &r.offered)
                .map_err(Failed::Sender)?
        };
        m.deliver(
            receiver,
            &Delivery {
                label: msg.label,
                data: &msg.data[..msg.words],
                slots: &slots[..msg.caps],
                badge,
                flags,
            },
        );
        Ok(())
    }

    fn wait(&mut self, i: u32, by: &Through, state: State) -> Step {
        if !by.wait {
            return Step::Done(Err(Error::WouldBlock));
        }
        self.seq += 1;
        let seq = self.seq;
        let t = self.t(i);
        t.state = state;
        t.serial = by.serial;
        t.queue = by.queue.0;
        t.seq = seq;
        self.link(
            match state {
                State::Send(_) => Which::Senders,
                _ => Which::Waiters,
            },
            i,
        );
        Step::Wait
    }

    // --- Notifications ----------------------------------------------------

    /// `ntfn_signal`, and a device interrupt.
    pub fn signal(&mut self, m: &mut impl Machine<K>, q: QueueId, badge: u64) {
        let word = &mut self.queues[q.0 as usize].word;
        *word |= if badge == 0 { 1 } else { badge };
        if let Some(t) = self.first(q.0, Which::Waiters) {
            let word = self.take_word(q);
            self.complete(m, t, Ok(word));
        }
    }

    /// `ntfn_wait`.
    pub fn wait_signal(
        &mut self,
        me: usize,
        who: impl FnOnce() -> (K, ObjId),
        by: &Through,
    ) -> Step {
        let i = self.enter(me, who);
        match self.take_word(by.queue) {
            0 => self.wait(i, by, State::Signal),
            word => Step::Done(Ok(word)),
        }
    }

    /// `ntfn_poll`, and the first part of `ntfn_wait`: the word, cleared.
    pub fn take_word(&mut self, q: QueueId) -> u64 {
        core::mem::take(&mut self.queues[q.0 as usize].word)
    }

    // --- Reports ----------------------------------------------------------

    /// Room for the reports of a new process, which go nowhere until it is
    /// [connected](Self::connect). `None` without memory.
    pub fn create_report(&mut self) -> Option<ReportId> {
        let new = Report {
            used: true,
            queue: NIL,
            serial: 0,
            badge: 0,
            queued: false,
            seq: 0,
            prev: NIL,
            next: NIL,
            orphan: false,
            label: 0,
            words: 0,
            data: [0; REPORT_WORDS],
            free: NIL,
        };
        if self.free_report != NIL {
            let i = self.free_report;
            self.free_report = self.reports[i as usize].free;
            self.reports[i as usize] = new;
            return Some(ReportId(i));
        }
        self.reports.try_reserve(1).ok()?;
        self.reports.push(new);
        Some(ReportId(self.reports.len() as u32 - 1))
    }

    /// Where a process's reports go, and through what capability.
    pub fn connect(&mut self, r: ReportId, queue: QueueId, badge: u64, serial: u64) {
        let report = &mut self.reports[r.0 as usize];
        report.queue = queue.0;
        report.badge = badge;
        report.serial = serial;
    }

    /// Send a report, in place of one that was not received yet. It is
    /// dropped if the endpoint is gone.
    pub fn report(&mut self, m: &mut impl Machine<K>, r: ReportId, label: u64, words: &[u64]) {
        let i = r.0;
        if self.reports[i as usize].queue == NIL {
            return;
        }
        let words = &words[..words.len().min(REPORT_WORDS)];
        let report = &mut self.reports[i as usize];
        report.label = label;
        report.words = words.len();
        report.data[..words.len()].copy_from_slice(words);
        if !report.queued {
            self.seq += 1;
            let report = &mut self.reports[i as usize];
            report.queued = true;
            report.seq = self.seq;
            self.link(Which::Reports, i);
        }
        let queue = self.reports[i as usize].queue;
        while let Some(t) = self.first(queue, Which::Waiters) {
            let ok = self.hand_over(m, i, t);
            self.complete(
                m,
                t,
                if ok {
                    Ok(0)
                } else {
                    Err(Error::InvalidAddress)
                },
            );
            if ok {
                return;
            }
        }
    }

    /// The process is gone. Its report, if one is queued, is still delivered.
    pub fn release_report(&mut self, r: ReportId) {
        let report = &mut self.reports[r.0 as usize];
        if !report.queued {
            self.free_report_entry(r.0);
            return;
        }
        report.orphan = true;
        let queue = report.queue as usize;
        let (mut at, mut oldest, mut orphans) = (self.queues[queue].reports.first, NIL, 0);
        while at != NIL {
            let report = &self.reports[at as usize];
            if report.orphan {
                orphans += 1;
                if oldest == NIL {
                    oldest = at;
                }
            }
            at = report.next;
        }
        if orphans > MAX_ORPHANS {
            self.disconnect(oldest);
        }
    }

    /// Write a queued report into the buffer of `to`; returns whether that
    /// worked.
    fn hand_over(&mut self, m: &mut impl Machine<K>, r: u32, to: u32) -> bool {
        let Some((receiver, _)) = &self.threads[to as usize].who else {
            unreachable!("the receiver has called");
        };
        if !m.mapped(receiver) {
            return false;
        }
        let report = &self.reports[r as usize];
        m.deliver(
            receiver,
            &Delivery {
                label: report.label,
                data: &report.data[..report.words],
                slots: &[],
                badge: report.badge,
                flags: MSG_FLAG_KERNEL,
            },
        );
        self.dequeue_report(r);
        true
    }

    fn dequeue_report(&mut self, r: u32) {
        self.unlink(Which::Reports, r);
        self.reports[r as usize].queued = false;
        if self.reports[r as usize].orphan {
            self.free_report_entry(r);
        }
    }

    /// Its endpoint, or the capability to it, is gone.
    fn disconnect(&mut self, r: u32) {
        if self.reports[r as usize].queued {
            self.dequeue_report(r);
        }
        self.reports[r as usize].queue = NIL;
    }

    fn free_report_entry(&mut self, r: u32) {
        let report = &mut self.reports[r as usize];
        report.used = false;
        report.free = self.free_report;
        self.free_report = r;
    }

    // --- Lists ------------------------------------------------------------

    fn list(&mut self, queue: u32, which: Which) -> &mut List {
        let q = &mut self.queues[queue as usize];
        debug_assert!(q.used, "a queue that is gone");
        match which {
            Which::Senders => &mut q.senders,
            Which::Waiters => &mut q.waiters,
            Which::Reports => &mut q.reports,
        }
    }

    fn first(&mut self, queue: u32, which: Which) -> Option<u32> {
        let first = self.list(queue, which).first;
        (first != NIL).then_some(first)
    }

    /// The queue an entry is in, and its links there.
    fn links(&mut self, which: Which, i: u32) -> (u32, &mut u32, &mut u32) {
        match which {
            Which::Reports => {
                let r = &mut self.reports[i as usize];
                (r.queue, &mut r.prev, &mut r.next)
            }
            _ => {
                let t = &mut self.threads[i as usize];
                (t.queue, &mut t.prev, &mut t.next)
            }
        }
    }

    /// Add an entry, whose queue is set, at the end of its list.
    fn link(&mut self, which: Which, i: u32) {
        let queue = self.links(which, i).0;
        let last = core::mem::replace(&mut self.list(queue, which).last, i);
        let (_, prev, next) = self.links(which, i);
        (*prev, *next) = (last, NIL);
        if last == NIL {
            self.list(queue, which).first = i;
        } else {
            *self.links(which, last).2 = i;
        }
    }

    fn unlink(&mut self, which: Which, i: u32) {
        let (queue, prev, next) = self.links(which, i);
        let (prev, next) = (core::mem::replace(prev, NIL), core::mem::replace(next, NIL));
        if prev == NIL {
            self.list(queue, which).first = next;
        } else {
            *self.links(which, prev).2 = next;
        }
        if next == NIL {
            self.list(queue, which).last = prev;
        } else {
            *self.links(which, next).1 = prev;
        }
    }

    /// Check every link and that who waits for whom agrees on both sides, for
    /// tests.
    ///
    /// # Panics
    ///
    /// If something does not hold.
    pub fn assert_invariants(&self) {
        let mut linked = 0;
        for (q, queue) in self.queues.iter().enumerate().filter(|(_, q)| q.used) {
            for (list, sends) in [(queue.senders, true), (queue.waiters, false)] {
                let (mut at, mut prev, mut seq) = (list.first, NIL, 0);
                while at != NIL {
                    let t = &self.threads[at as usize];
                    assert_eq!((t.queue as usize, t.prev), (q, prev));
                    assert!(t.state.queued() && matches!(t.state, State::Send(_)) == sends);
                    assert!(t.seq > seq && t.answer.is_none() && t.who.is_some());
                    (prev, at, seq) = (at, t.next, t.seq);
                    linked += 1;
                }
                assert_eq!(list.last, prev);
            }
            let has = |l: List| l.first != NIL;
            assert!(!(has(queue.senders) && has(queue.waiters)), "both wait");
            assert!(
                !(has(queue.reports) && has(queue.waiters)),
                "a report waits"
            );
            assert!(!(queue.word != 0 && has(queue.waiters)), "a signal waits");
        }
        assert_eq!(
            linked,
            self.threads.iter().filter(|t| t.state.queued()).count()
        );
        for (i, t) in self.threads.iter().enumerate() {
            if let State::Reply(server) = t.state {
                assert_eq!(self.threads[server as usize].client, Some(i as u32));
            }
            if let Some(c) = t.client {
                assert_eq!(self.threads[c as usize].state, State::Reply(i as u32));
            }
        }
        for r in self.reports.iter().filter(|r| r.used) {
            assert!(!r.queued || self.queues[r.queue as usize].used);
            assert!(r.queued || !r.orphan, "an orphan with nothing to deliver");
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    Senders,
    Waiters,
    Reports,
}
