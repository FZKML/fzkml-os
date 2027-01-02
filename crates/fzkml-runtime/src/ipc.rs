//! Messages through endpoints (ADR 0008, "IPC").

use fzkml_abi::{
    CapTransfer, EXIT_WORDS, Error, ExitCause, FAULT_WORDS, IpcBuffer, MAX_CAPS, MAX_WORDS,
    MSG_FLAG_CALL, MSG_FLAG_KERNEL, ReportLabel, Syscall, TRANSFER_COPY, TRANSFER_MOVE,
};

use crate::arch::{self, Buffer};
use crate::{Slot, sys};

/// How a capability travels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    /// The receiver gets a copy, which the sender can revoke.
    Copy,
    /// It leaves the sender.
    Move,
}

/// A message, to send or received.
#[derive(Clone, Debug)]
pub struct Message {
    label: u64,
    data: [u64; MAX_WORDS],
    words: usize,
    caps: [CapTransfer; MAX_CAPS],
    cap_count: usize,
    badge: u64,
    flags: u32,
}

/// What does not fit in a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

impl Message {
    /// A message with this label and at most [`MAX_WORDS`] words.
    pub fn new(label: u64, words: &[u64]) -> Result<Message, TooLong> {
        let mut data = [0; MAX_WORDS];
        data.get_mut(..words.len())
            .ok_or(TooLong)?
            .copy_from_slice(words);
        Ok(Message {
            label,
            data,
            words: words.len(),
            caps: [CapTransfer { slot: 0, mode: 0 }; MAX_CAPS],
            cap_count: 0,
            badge: 0,
            flags: 0,
        })
    }

    /// Send a capability with it, at most [`MAX_CAPS`]. The endpoint needs
    /// `GRANT`, and the receiver has to offer a slot. What [`sys::cap_move`] and
    /// [`sys::cap_copy`] refuse, sending refuses with the same errors.
    pub fn attach(&mut self, slot: Slot, how: Transfer) -> Result<(), TooLong> {
        *self.caps.get_mut(self.cap_count).ok_or(TooLong)? = CapTransfer {
            slot: slot.0,
            mode: match how {
                Transfer::Copy => TRANSFER_COPY,
                Transfer::Move => TRANSFER_MOVE,
            },
        };
        self.cap_count += 1;
        Ok(())
    }

    /// The label the sender chose.
    #[must_use]
    pub fn label(&self) -> u64 {
        self.label
    }

    /// The data words.
    #[must_use]
    pub fn words(&self) -> &[u64] {
        &self.data[..self.words]
    }

    /// Received: the slots that now hold the capabilities sent.
    pub fn caps(&self) -> impl Iterator<Item = Slot> + '_ {
        self.caps[..self.cap_count].iter().map(|c| Slot(c.slot))
    }

    /// Received: the badge of the sender's endpoint capability. 0 in a reply.
    #[must_use]
    pub fn badge(&self) -> u64 {
        self.badge
    }

    /// Received: whether the sender waits for a reply.
    #[must_use]
    pub fn wants_reply(&self) -> bool {
        self.flags & MSG_FLAG_CALL != 0
    }

    /// Received: what the kernel says happened to a child, if this is from the
    /// kernel. No process can send a message that looks like one.
    #[must_use]
    pub fn report(&self) -> Option<Report> {
        if self.flags & MSG_FLAG_KERNEL == 0 {
            return None;
        }
        match (ReportLabel::from_code(self.label)?, self.words()) {
            (ReportLabel::Fault, words) => Some(Report::Fault(words.try_into().ok()?)),
            (ReportLabel::Exit, words) => {
                let &[cause, status]: &[u64; EXIT_WORDS] = words.try_into().ok()?;
                let cause = [ExitCause::Exited, ExitCause::Killed, ExitCause::Destroyed]
                    .into_iter()
                    .find(|&c| c as u64 == cause)?;
                Some(Report::Exit { cause, status })
            }
        }
    }

    /// Write it into an IPC buffer.
    pub fn store(&self, to: &mut IpcBuffer) {
        to.label = self.label;
        to.word_count = self.words as u32;
        to.cap_count = self.cap_count as u32;
        to.caps = self.caps;
        to.data[..self.words].copy_from_slice(self.words());
    }

    /// Read what was delivered to an IPC buffer. Counts above the limits, which
    /// the kernel does not write, are cut.
    #[must_use]
    pub fn load(from: &IpcBuffer) -> Message {
        let words = (from.word_count as usize).min(MAX_WORDS);
        let mut data = [0; MAX_WORDS];
        data[..words].copy_from_slice(&from.data[..words]);
        Message {
            label: from.label,
            data,
            words,
            caps: from.caps,
            cap_count: (from.cap_count as usize).min(MAX_CAPS),
            badge: from.badge,
            flags: from.flags,
        }
    }
}

/// The kernel's report about a child process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    /// It faulted: cause, vector, error code, `RIP`, address, thread index.
    Fault([u64; FAULT_WORDS]),
    /// It is dead.
    Exit {
        /// Why.
        cause: ExitCause,
        /// What it gave to `proc_exit`, or 0.
        status: u64,
    },
}

/// The calling thread's side of IPC. Timeouts are in nanoseconds;
/// [`fzkml_abi::TIMEOUT_POLL`] and [`fzkml_abi::TIMEOUT_NEVER`] are special.
#[derive(Debug)]
pub struct Ipc(Buffer);

impl Ipc {
    #[cfg_attr(not(target_os = "none"), allow(dead_code))]
    pub(crate) fn new(buffer: Buffer) -> Ipc {
        Ipc(buffer)
    }

    /// Offer these empty slots for the capabilities of the messages received
    /// from now on. An offer stays until it is replaced; one whose slots are
    /// taken has to be.
    pub fn offer(&mut self, slots: &[Slot]) -> Result<(), TooLong> {
        let mut offered = [0; MAX_CAPS];
        for (i, s) in slots.iter().enumerate() {
            *offered.get_mut(i).ok_or(TooLong)? = s.0;
        }
        self.0.with(|b| b.recv_slots = offered);
        Ok(())
    }

    /// Put a message to send in the buffer, unless it takes away or gives write
    /// access to what this process may refer to. This looks at the slots now,
    /// not in `attach`: what is in them can have changed.
    fn store(&mut self, message: &Message) -> Result<(), Error> {
        for c in &message.caps[..message.cap_count] {
            match (sys::cap_identify(Slot(c.slot)), c.mode) {
                (Ok(id), TRANSFER_MOVE) if !id.movable() => return Err(Error::WrongType),
                (Ok(id), TRANSFER_COPY) if !id.copyable(id.rights) => {
                    return Err(Error::InsufficientRights);
                }
                // Of a type this version does not know.
                (Err(Error::InvalidSyscall), _) => return Err(Error::WrongType),
                // The kernel refuses empty slots and other modes.
                _ => {}
            }
        }
        self.0.with(|b| message.store(b));
        Ok(())
    }

    /// Send, and wait until it is received.
    pub fn send(&mut self, to: Slot, message: &Message, timeout: u64) -> Result<(), Error> {
        self.store(message)?;
        self.make(Syscall::EpSend, to, timeout)
    }

    /// Send, and wait for the reply.
    pub fn call(&mut self, to: Slot, message: &Message, timeout: u64) -> Result<Message, Error> {
        self.store(message)?;
        self.make(Syscall::EpCall, to, timeout)?;
        Ok(self.0.with(|b| Message::load(b)))
    }

    /// Wait for a message. While a call is unanswered this fails with
    /// [`Error::InvalidState`].
    pub fn recv(&mut self, from: Slot, timeout: u64) -> Result<Message, Error> {
        self.make(Syscall::EpRecv, from, timeout)?;
        Ok(self.0.with(|b| Message::load(b)))
    }

    /// Answer the call received last.
    pub fn reply(&mut self, message: &Message) -> Result<(), Error> {
        self.store(message)?;
        self.make(Syscall::EpReply, Slot(0), 0)
    }

    /// Answer the call received last, and wait for the next message.
    pub fn reply_recv(
        &mut self,
        message: &Message,
        from: Slot,
        timeout: u64,
    ) -> Result<Message, Error> {
        self.store(message)?;
        self.make(Syscall::EpReplyRecv, from, timeout)?;
        Ok(self.0.with(|b| Message::load(b)))
    }

    #[allow(unsafe_code)]
    fn make(&mut self, call: Syscall, endpoint: Slot, timeout: u64) -> Result<(), Error> {
        // SAFETY: these calls change the IPC buffer, which nothing refers to now,
        // because `self` is borrowed. What they send away, `store` has checked.
        unsafe { arch::syscall(call, [endpoint.into(), timeout, 0, 0, 0, 0]) }.map(|_| ())
    }
}
