//! The service's side.

use fzkml_runtime::abi::{Error, TIMEOUT_NEVER};
use fzkml_runtime::ipc::{Ipc, Message};
use fzkml_runtime::memory::Loan;
use fzkml_runtime::{Slot, sys};

use crate::message::{Refusal, Reply, Request, Verdict};
use crate::{MAX_CLIENTS, MAX_SEEN};

/// Memory that is lent to a client and taken back. [`Loan`], but for tests.
pub trait Buffer {
    /// Put a capability to it into a message.
    fn lend(&mut self, message: &mut Message) -> Result<(), Error>;
    /// Whether the client may have it.
    fn is_out(&self) -> bool;
    /// Take it away from the client, and read it.
    fn take_back(&mut self) -> Result<&[u8], Error>;
}

impl Buffer for Loan {
    fn lend(&mut self, message: &mut Message) -> Result<(), Error> {
        Loan::lend(self, message)
    }
    fn is_out(&self) -> bool {
        Loan::is_out(self)
    }
    fn take_back(&mut self) -> Result<&[u8], Error> {
        Loan::take_back(self)
    }
}

/// Every client's buffer, made when it first asks.
#[derive(Debug, Default)]
pub struct Buffers<B> {
    all: [Option<B>; MAX_CLIENTS],
}

impl<B: Buffer> Buffers<B> {
    /// No buffers yet.
    #[must_use]
    pub fn new() -> Self {
        Buffers {
            all: [const { None }; MAX_CLIENTS],
        }
    }

    /// Answer a request. `make` makes the buffer with this index, and `check` is
    /// the verifier, which gets an envelope that nobody can change any more, and
    /// answers `None` if it lacks something other than the envelope.
    pub fn answer(
        &mut self,
        request: &Message,
        make: impl FnOnce(usize) -> Result<B, Error>,
        check: impl FnOnce(&[u8]) -> Option<Verdict>,
    ) -> Message {
        match self.try_answer(request, make, check) {
            Ok(reply) => reply,
            Err(why) => Reply::Refused(why).write(),
        }
    }

    fn try_answer(
        &mut self,
        request: &Message,
        make: impl FnOnce(usize) -> Result<B, Error>,
        check: impl FnOnce(&[u8]) -> Option<Verdict>,
    ) -> Result<Message, Refusal> {
        let index = usize::try_from(request.badge())
            .ok()
            .and_then(|b| b.checked_sub(1))
            .filter(|&i| i < MAX_CLIENTS)
            .ok_or(Refusal::NoClient)?;
        let slot = &mut self.all[index];
        match Request::read(request).ok_or(Refusal::BadRequest)? {
            Request::Open => {
                let buffer = match slot {
                    Some(b) => b,
                    None => slot.insert(make(index).map_err(|_| Refusal::NoBuffer)?),
                };
                // The client may have ended and come back, or changed its mind.
                if buffer.is_out() {
                    buffer.take_back().map_err(|_| Refusal::NoBuffer)?;
                }
                let mut reply = Reply::Lent.write();
                buffer.lend(&mut reply).map_err(|_| Refusal::NoBuffer)?;
                Ok(reply)
            }
            Request::Verify(len) => {
                let buffer = slot.as_mut().filter(|b| b.is_out());
                let bytes = buffer
                    .ok_or(Refusal::NotOpen)?
                    .take_back()
                    .map_err(|_| Refusal::NoBuffer)?;
                let envelope = bytes.get(..len).ok_or(Refusal::NoBuffer)?;
                let verdict = check(envelope).ok_or(Refusal::NoInputs)?;
                Ok(Reply::Verdict(verdict).write())
            }
        }
    }
}

/// Answer the calls that come through `endpoint`, which needs `RECEIVE` and
/// `GRANT`, until that fails, and say why. The `2 *` [`MAX_CLIENTS`] slots from
/// `first` are empty.
pub fn serve(
    ipc: &mut Ipc,
    memory: &mut fzkml_runtime::memory::Memory,
    endpoint: Slot,
    first: Slot,
    mut check: impl FnMut(&[u8]) -> Option<Verdict>,
) -> Error {
    let mut buffers: Buffers<Loan> = Buffers::new();
    loop {
        let request = match ipc.recv(endpoint, TIMEOUT_NEVER) {
            Ok(m) => m,
            Err(e) => return e,
        };
        // A capability nobody asked for. None can come: no slot is offered.
        debug_assert_eq!(request.caps().count(), 0);
        if !request.wants_reply() {
            continue;
        }
        let make = |index: usize| {
            let at = first.0 + 2 * index as u32;
            memory.loan(Slot(at), Slot(at + 1), MAX_SEEN)
        };
        let reply = buffers.answer(&request, make, |envelope| {
            let start = sys::time_monotonic();
            let mut verdict = check(envelope)?;
            verdict.usage.nanoseconds = sys::time_monotonic().saturating_sub(start);
            Some(verdict)
        });
        // If the client has gone, both fail. If it offered no slot, it is still
        // waiting (ADR 0008), and its next `OPEN` ends the loan.
        if ipc.reply(&reply).is_err() {
            let _ = ipc.reply(&Reply::Refused(Refusal::NoSlot).write());
        }
    }
}
