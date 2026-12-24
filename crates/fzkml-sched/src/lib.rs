//! Scheduling decisions (KOS-209): which thread runs next, and why.
//!
//! `no_std`, no `alloc`, no `unsafe`, no dependencies. The crate keeps the
//! thread table, one run queue and one sleep queue per CPU, and the
//! counters. It never switches a context, reads a clock or masks an
//! interrupt: the kernel (`kernel/src/sched.rs`) does that, and calls in here
//! with its lock held. Nothing here allocates, so the timer interrupt may
//! call it (ADR 0006).
//!
//! The policy is ADR 0002's, fixed priority with round robin:
//!
//! - Priorities are 0 to 255, higher runs first, as ADR 0008's
//!   `thread_set_priority` has them. A thread runs only while no thread of
//!   higher priority is ready **on its CPU**. There is no ageing: a busy
//!   high-priority thread starves lower ones, by design.
//! - Threads of one priority take turns. Each runs for [`SLICE_TICKS`]
//!   timer ticks, then goes to the back of its queue.
//! - A thread preempted by a higher priority goes back to the **front** of its
//!   queue with what was left of its slice, so preemption costs it no turn.
//! - A thread that wakes, or yields, goes to the back with a full slice.
//! - Each CPU has an idle thread, outside the queues, which runs when nothing
//!   else can.
//!
//! A thread belongs to one CPU for its whole life. That is what makes it
//! safe for the kernel to queue a thread before its registers are saved:
//! only the CPU doing the saving can pick it.
#![no_std]

/// How many priorities there are.
pub const PRIORITIES: usize = 256;

/// A thread's turn, in timer ticks.
pub const SLICE_TICKS: u32 = 10;

/// A deadline that never comes.
pub const NEVER: u64 = u64::MAX;

const NIL: u16 = u16::MAX;

/// Names a thread. An ID is never reused: after its slot is released, the
/// ID is stale and every operation refuses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThreadId {
    index: u16,
    generation: u32,
}

impl ThreadId {
    /// The thread's slot, below the table's size. Slots are reused.
    pub const fn index(self) -> usize {
        self.index as usize
    }
}

impl core::fmt::Display for ThreadId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}", self.index, self.generation)
    }
}

/// What a blocked thread waits for, besides its deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// Only the deadline.
    Sleep,
    /// [`Scheduler::wake`].
    Park,
    /// The end of a thread it joined.
    Join,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Has a slot, but was never started.
    Created,
    Ready,
    Running,
    Blocked(Wait),
    /// Finished; its slot and stack wait to be reclaimed.
    Exited,
    /// Handed out by [`Scheduler::take_exited`], until it is released.
    Reclaiming,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The thread table is full.
    TableFull,
    /// The ID names no thread any more.
    Stale,
    /// The thread is not in a state that allows this.
    WrongState,
}

/// A thread's progress so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Times it was given the CPU.
    pub runs: u64,
    /// Timer ticks that found it running.
    pub ticks: u64,
    /// Times it lost the CPU while it could still run, other than by
    /// yielding.
    pub preemptions: u64,
    /// Time on the CPU, up to the last switch away from it.
    pub run_ns: u64,
}

/// A context switch the kernel must now make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    pub from: ThreadId,
    pub to: ThreadId,
}

/// The answer to [`Scheduler::join`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    /// The thread has exited; these are its final counters.
    Exited(Counters),
    /// The thread exited and was reclaimed before anyone joined it.
    Gone,
    /// It is still alive: the caller is now blocked until it exits. Switch,
    /// then ask again.
    Blocked,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    generation: u32,
    /// `None` when the slot is free.
    state: Option<State>,
    priority: u8,
    cpu: u16,
    slice: u32,
    /// [`Scheduler::wake`] came while the thread was not parked.
    token: bool,
    yielding: bool,
    timed_out: bool,
    deadline: u64,
    /// Neighbours in the one queue the thread can be in: its priority's run
    /// queue when ready, the sleep queue when blocked with a deadline.
    prev: u16,
    next: u16,
    joiner: Option<ThreadId>,
    since: u64,
    counters: Counters,
}

impl Slot {
    const FREE: Slot = Slot {
        generation: 0,
        state: None,
        priority: 0,
        cpu: 0,
        slice: 0,
        token: false,
        yielding: false,
        timed_out: false,
        deadline: NEVER,
        prev: NIL,
        next: NIL,
        joiner: None,
        since: 0,
        counters: Counters {
            runs: 0,
            ticks: 0,
            preemptions: 0,
            run_ns: 0,
        },
    };
}

#[derive(Clone, Copy, Debug)]
struct Cpu {
    current: u16,
    idle: u16,
    resched: bool,
    /// Bit `p` is set while the queue of priority `p` is not empty.
    ready: [u64; PRIORITIES / 64],
    head: [u16; PRIORITIES],
    tail: [u16; PRIORITIES],
    /// Blocked threads with a deadline, earliest first.
    sleepers: u16,
}

impl Cpu {
    const NEW: Cpu = Cpu {
        current: NIL,
        idle: NIL,
        resched: false,
        ready: [0; PRIORITIES / 64],
        head: [NIL; PRIORITIES],
        tail: [NIL; PRIORITIES],
        sleepers: NIL,
    };

    fn highest(&self) -> Option<u8> {
        (0..self.ready.len()).rev().find_map(|w| {
            let bits = self.ready[w];
            (bits != 0).then(|| (w as u32 * 64 + 63 - bits.leading_zeros()) as u8)
        })
    }
}

/// The scheduler's state for up to `THREADS` threads on `CPUS` CPUs.
#[derive(Debug)]
pub struct Scheduler<const THREADS: usize, const CPUS: usize> {
    slots: [Slot; THREADS],
    cpus: [Cpu; CPUS],
    exited: usize,
}

impl<const THREADS: usize, const CPUS: usize> Default for Scheduler<THREADS, CPUS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const THREADS: usize, const CPUS: usize> Scheduler<THREADS, CPUS> {
    /// No threads, and no CPU started.
    pub const fn new() -> Self {
        const { assert!(THREADS < NIL as usize && CPUS <= NIL as usize) };
        Scheduler {
            slots: [Slot::FREE; THREADS],
            cpus: [Cpu::NEW; CPUS],
            exited: 0,
        }
    }

    /// Start scheduling on `cpu`. The context that is running there becomes
    /// a thread of `priority`; the second ID is the CPU's idle thread, which
    /// the kernel gives a context before the first [`schedule`].
    ///
    /// [`schedule`]: Self::schedule
    pub fn start_cpu(
        &mut self,
        cpu: usize,
        priority: u8,
        now: u64,
    ) -> Result<(ThreadId, ThreadId), Error> {
        if self.cpus[cpu].current != NIL {
            return Err(Error::WrongState);
        }
        let current = self.create(cpu, priority)?;
        let idle = match self.create(cpu, 0) {
            Ok(idle) => idle,
            Err(e) => {
                self.free(current.index);
                return Err(e);
            }
        };
        let s = &mut self.slots[current.index()];
        s.state = Some(State::Running);
        s.slice = SLICE_TICKS;
        s.since = now;
        s.counters.runs = 1;
        self.slots[idle.index()].state = Some(State::Ready);
        self.cpus[cpu].current = current.index;
        self.cpus[cpu].idle = idle.index;
        Ok((current, idle))
    }

    /// Whether [`start_cpu`](Self::start_cpu) has run for `cpu`.
    pub fn started(&self, cpu: usize) -> bool {
        self.cpus[cpu].current != NIL
    }

    /// The thread running on `cpu`.
    pub fn current(&self, cpu: usize) -> Option<ThreadId> {
        let i = self.cpus[cpu].current;
        (i != NIL).then(|| self.id(i))
    }

    /// Take a slot for a new thread, not yet runnable.
    pub fn create(&mut self, cpu: usize, priority: u8) -> Result<ThreadId, Error> {
        let i = self
            .slots
            .iter()
            .position(|s| s.state.is_none())
            .ok_or(Error::TableFull)?;
        self.slots[i] = Slot {
            generation: self.slots[i].generation,
            state: Some(State::Created),
            priority,
            cpu: cpu as u16,
            ..Slot::FREE
        };
        Ok(self.id(i as u16))
    }

    /// Make a created thread runnable.
    pub fn start(&mut self, id: ThreadId) -> Result<(), Error> {
        if self.state(id)? != State::Created {
            return Err(Error::WrongState);
        }
        self.make_ready(id.index);
        Ok(())
    }

    /// Give back the slot of a thread that was never started, or that
    /// [`take_exited`](Self::take_exited) returned.
    pub fn release(&mut self, id: ThreadId) -> Result<(), Error> {
        match self.state(id)? {
            State::Created | State::Reclaiming => {
                self.free(id.index);
                Ok(())
            }
            _ => Err(Error::WrongState),
        }
    }

    pub fn state(&self, id: ThreadId) -> Result<State, Error> {
        self.slot(id)?.state.ok_or(Error::Stale)
    }

    pub fn priority(&self, id: ThreadId) -> Result<u8, Error> {
        Ok(self.slot(id)?.priority)
    }

    pub fn counters(&self, id: ThreadId) -> Result<Counters, Error> {
        Ok(self.slot(id)?.counters)
    }

    /// Threads that have a slot, the idle threads included.
    pub fn threads(&self) -> usize {
        self.slots.iter().filter(|s| s.state.is_some()).count()
    }

    /// Whether `cpu` should call [`schedule`](Self::schedule) soon.
    pub fn resched_needed(&self, cpu: usize) -> bool {
        self.cpus[cpu].resched
    }

    /// The timer interrupt on `cpu`: charge the running thread, end its
    /// slice, and wake the threads whose deadline has come.
    pub fn tick(&mut self, cpu: usize, now: u64) {
        let i = self.cpus[cpu].current;
        if i == NIL {
            return;
        }
        while let first = self.cpus[cpu].sleepers
            && first != NIL
            && self.slots[usize::from(first)].deadline <= now
        {
            self.unqueue_sleeper(first);
            self.slots[usize::from(first)].timed_out = true;
            self.make_ready(first);
        }
        let idle = self.cpus[cpu].idle;
        let s = &mut self.slots[usize::from(i)];
        s.counters.ticks += 1;
        if i == idle {
            return;
        }
        s.slice = s.slice.saturating_sub(1);
        if s.slice == 0 {
            if self.cpus[cpu].head[usize::from(s.priority)] == NIL {
                // Nobody to take turns with.
                s.slice = SLICE_TICKS;
            } else {
                self.cpus[cpu].resched = true;
            }
        }
    }

    /// End the running thread's turn: the next [`schedule`](Self::schedule)
    /// puts it behind its equals. It never gives way to a lower priority.
    pub fn yield_now(&mut self, cpu: usize) {
        if let Some(s) = self.slots.get_mut(usize::from(self.cpus[cpu].current)) {
            s.slice = 0;
            s.yielding = true;
        }
    }

    /// Block the running thread until `deadline` or, for [`Wait::Park`], a
    /// [`wake`](Self::wake). Returns whether it is blocked now: it is not if
    /// the deadline has passed, or if a wake came first, which this uses up.
    /// The idle thread cannot block.
    pub fn block(&mut self, cpu: usize, wait: Wait, deadline: u64, now: u64) -> bool {
        let i = self.cpus[cpu].current;
        if i == NIL || i == self.cpus[cpu].idle {
            return false;
        }
        let s = &mut self.slots[usize::from(i)];
        s.timed_out = false;
        if wait == Wait::Park && s.token {
            s.token = false;
            return false;
        }
        if deadline <= now {
            s.timed_out = true;
            return false;
        }
        s.state = Some(State::Blocked(wait));
        s.deadline = deadline;
        if deadline != NEVER {
            self.queue_sleeper(i);
        }
        true
    }

    /// Let `to` run next, for the rest of the running thread's turn, if it is
    /// ready and has the same priority. For a thread that is about to block
    /// until `to` has done something for it. The two together get one turn, so
    /// however often they do this, others of their priority get theirs.
    pub fn hand_over(&mut self, cpu: usize, to: ThreadId) {
        let Some(me) = self.slots.get(usize::from(self.cpus[cpu].current)) else {
            return;
        };
        let (priority, slice) = (me.priority, me.slice);
        let t = &self.slots[to.index()];
        if self.state(to) == Ok(State::Ready)
            && usize::from(t.cpu) == cpu
            && t.priority == priority
            && slice > 0
        {
            self.unqueue_ready(to.index);
            self.slots[to.index()].slice = slice;
            self.queue_ready(to.index, true);
        }
    }

    /// Whether the running thread's last [`block`](Self::block) ended by its
    /// deadline.
    pub fn timed_out(&self, cpu: usize) -> bool {
        self.slots
            .get(usize::from(self.cpus[cpu].current))
            .is_some_and(|s| s.timed_out)
    }

    /// Wake a parked thread. If it is not parked, its next park returns at
    /// once, so a wake that comes early is not lost. Wakes do not add up.
    pub fn wake(&mut self, id: ThreadId) -> Result<(), Error> {
        match self.state(id)? {
            State::Blocked(Wait::Park) => {
                self.unqueue_sleeper(id.index);
                self.make_ready(id.index);
                Ok(())
            }
            State::Exited | State::Reclaiming => Err(Error::WrongState),
            _ => {
                self.slots[id.index()].token = true;
                Ok(())
            }
        }
    }

    /// Change a thread's priority. It joins the back of its new queue.
    pub fn set_priority(&mut self, id: ThreadId, priority: u8) -> Result<(), Error> {
        let state = self.state(id)?;
        let cpu = usize::from(self.slots[id.index()].cpu);
        if self.cpus[cpu].idle == id.index {
            return Err(Error::WrongState);
        }
        if state == State::Ready {
            self.unqueue_ready(id.index);
            self.slots[id.index()].priority = priority;
            self.make_ready(id.index);
            return Ok(());
        }
        self.slots[id.index()].priority = priority;
        if state == State::Running && self.cpus[cpu].highest().is_some_and(|p| p > priority) {
            self.cpus[cpu].resched = true;
        }
        Ok(())
    }

    /// The running thread is finished. It keeps its slot, because it is still
    /// on its stack, until after the next [`schedule`](Self::schedule).
    /// Refused for the idle thread.
    pub fn exit(&mut self, cpu: usize) -> Result<(), Error> {
        let i = self.cpus[cpu].current;
        if i == NIL || i == self.cpus[cpu].idle {
            return Err(Error::WrongState);
        }
        let s = &mut self.slots[usize::from(i)];
        s.state = Some(State::Exited);
        let joiner = s.joiner;
        self.exited += 1;
        if let Some(j) = joiner
            && self.state(j) == Ok(State::Blocked(Wait::Join))
        {
            self.make_ready(j.index);
        }
        Ok(())
    }

    /// Wait for `target` to end. One thread can join a given thread; a second
    /// one, and a thread joining itself, get [`Error::WrongState`].
    pub fn join(&mut self, cpu: usize, target: ThreadId) -> Result<Join, Error> {
        let me = self.current(cpu).ok_or(Error::WrongState)?;
        if me == target {
            return Err(Error::WrongState);
        }
        let Ok(state) = self.state(target) else {
            return Ok(Join::Gone);
        };
        if let Some(j) = self.slots[target.index()].joiner
            && j != me
            && self.alive(j)
        {
            return Err(Error::WrongState);
        }
        let s = &mut self.slots[target.index()];
        match state {
            State::Exited | State::Reclaiming => {
                // Reclaim it now that its counters are read.
                s.joiner = None;
                Ok(Join::Exited(s.counters))
            }
            _ => {
                s.joiner = Some(me);
                if self.block(cpu, Wait::Join, NEVER, 0) {
                    Ok(Join::Blocked)
                } else {
                    self.slots[target.index()].joiner = None;
                    Err(Error::WrongState)
                }
            }
        }
    }

    /// A finished thread that is off its stack and that no live thread still
    /// wants to join, if there is one. The kernel frees its stack, then calls
    /// [`release`](Self::release).
    pub fn take_exited(&mut self) -> Option<ThreadId> {
        if self.exited == 0 {
            return None;
        }
        let i = (0..THREADS as u16).find(|&i| {
            let s = &self.slots[usize::from(i)];
            s.state == Some(State::Exited)
                && self.cpus.iter().all(|c| c.current != i)
                && !s.joiner.is_some_and(|j| self.alive(j))
        })?;
        self.exited -= 1;
        self.slots[usize::from(i)].state = Some(State::Reclaiming);
        Some(self.id(i))
    }

    /// Decide who runs on `cpu` now. Returns the switch to make, or `None`
    /// if the running thread goes on.
    pub fn schedule(&mut self, cpu: usize, now: u64) -> Option<Switch> {
        let i = self.cpus[cpu].current;
        if i == NIL {
            return None;
        }
        self.cpus[cpu].resched = false;
        let best = self.cpus[cpu].highest();
        let idle = self.cpus[cpu].idle;
        let s = &mut self.slots[usize::from(i)];
        let yielding = core::mem::take(&mut s.yielding);
        if s.state == Some(State::Running) {
            if i == idle {
                best?;
                s.state = Some(State::Ready);
            } else {
                let expired = s.slice == 0;
                if expired {
                    s.slice = SLICE_TICKS;
                }
                if best.is_none_or(|p| p < s.priority || (p == s.priority && !expired)) {
                    return None;
                }
                s.state = Some(State::Ready);
                if !yielding {
                    s.counters.preemptions += 1;
                }
                self.queue_ready(i, !expired);
            }
        }
        let next = match self.cpus[cpu].highest() {
            Some(p) => {
                let n = self.cpus[cpu].head[usize::from(p)];
                self.unqueue_ready(n);
                n
            }
            None => idle,
        };
        let s = &mut self.slots[usize::from(i)];
        s.counters.run_ns += now.saturating_sub(s.since);
        let n = &mut self.slots[usize::from(next)];
        n.state = Some(State::Running);
        n.since = now;
        n.counters.runs += 1;
        self.cpus[cpu].current = next;
        Some(Switch {
            from: self.id(i),
            to: self.id(next),
        })
    }

    fn id(&self, i: u16) -> ThreadId {
        ThreadId {
            index: i,
            generation: self.slots[usize::from(i)].generation,
        }
    }

    fn slot(&self, id: ThreadId) -> Result<&Slot, Error> {
        self.slots
            .get(id.index())
            .filter(|s| s.generation == id.generation && s.state.is_some())
            .ok_or(Error::Stale)
    }

    fn alive(&self, id: ThreadId) -> bool {
        !matches!(
            self.state(id),
            Err(_) | Ok(State::Exited | State::Reclaiming)
        )
    }

    fn free(&mut self, i: u16) {
        let s = &mut self.slots[usize::from(i)];
        *s = Slot {
            generation: s.generation.wrapping_add(1),
            ..Slot::FREE
        };
    }

    /// Queue a thread that was not runnable, with a full slice, and ask for a
    /// switch if it should run at once.
    fn make_ready(&mut self, i: u16) {
        let s = &mut self.slots[usize::from(i)];
        s.state = Some(State::Ready);
        s.slice = SLICE_TICKS;
        s.deadline = NEVER;
        let (priority, cpu) = (s.priority, usize::from(s.cpu));
        self.queue_ready(i, false);
        let c = &self.cpus[cpu];
        if c.current == c.idle
            || self
                .slots
                .get(usize::from(c.current))
                .is_some_and(|r| priority > r.priority)
        {
            self.cpus[cpu].resched = true;
        }
    }

    fn queue_ready(&mut self, i: u16, front: bool) {
        let s = self.slots[usize::from(i)];
        let p = usize::from(s.priority);
        let c = &mut self.cpus[usize::from(s.cpu)];
        let (prev, next) = if front {
            (NIL, c.head[p])
        } else {
            (c.tail[p], NIL)
        };
        if prev == NIL {
            c.head[p] = i;
        }
        if next == NIL {
            c.tail[p] = i;
        }
        c.ready[p / 64] |= 1 << (p % 64);
        self.link(i, prev, next);
    }

    fn unqueue_ready(&mut self, i: u16) {
        let s = self.slots[usize::from(i)];
        let p = usize::from(s.priority);
        let c = &mut self.cpus[usize::from(s.cpu)];
        if c.head[p] == i {
            c.head[p] = s.next;
        }
        if c.tail[p] == i {
            c.tail[p] = s.prev;
        }
        if c.head[p] == NIL {
            c.ready[p / 64] &= !(1 << (p % 64));
        }
        self.unlink(i);
    }

    /// Insert by deadline, behind equal ones. Linear in the sleepers, so at
    /// most the size of the table.
    fn queue_sleeper(&mut self, i: u16) {
        let s = self.slots[usize::from(i)];
        let (mut prev, mut next) = (NIL, self.cpus[usize::from(s.cpu)].sleepers);
        while next != NIL && self.slots[usize::from(next)].deadline <= s.deadline {
            prev = next;
            next = self.slots[usize::from(next)].next;
        }
        if prev == NIL {
            self.cpus[usize::from(s.cpu)].sleepers = i;
        }
        self.link(i, prev, next);
    }

    /// Does nothing for a thread that has no deadline.
    fn unqueue_sleeper(&mut self, i: u16) {
        let s = self.slots[usize::from(i)];
        if s.deadline == NEVER {
            return;
        }
        let c = &mut self.cpus[usize::from(s.cpu)];
        if c.sleepers == i {
            c.sleepers = s.next;
        }
        self.unlink(i);
    }

    fn link(&mut self, i: u16, prev: u16, next: u16) {
        if let Some(p) = self.slots.get_mut(usize::from(prev)) {
            p.next = i;
        }
        if let Some(n) = self.slots.get_mut(usize::from(next)) {
            n.prev = i;
        }
        let s = &mut self.slots[usize::from(i)];
        s.prev = prev;
        s.next = next;
    }

    fn unlink(&mut self, i: u16) {
        let Slot { prev, next, .. } = self.slots[usize::from(i)];
        if let Some(p) = self.slots.get_mut(usize::from(prev)) {
            p.next = next;
        }
        if let Some(n) = self.slots.get_mut(usize::from(next)) {
            n.prev = prev;
        }
        let s = &mut self.slots[usize::from(i)];
        s.prev = NIL;
        s.next = NIL;
    }
}
