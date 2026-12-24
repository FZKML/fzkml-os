//! The client's side.

use fzkml_runtime::Slot;
use fzkml_runtime::abi::Error;
use fzkml_runtime::ipc::{Ipc, Message};
use fzkml_runtime::memory::{Borrowed, Memory};

use crate::MAX_SEEN;
use crate::message::{Refusal, Reply, Request, Verdict};

/// Why a client has no verdict. None of these says anything about the envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientError {
    /// The kernel refused, or the service did not answer in time.
    System(Error),
    /// The service refused.
    Refused(Refusal),
    /// The service did not keep to the protocol.
    Protocol,
}

impl From<Error> for ClientError {
    fn from(e: Error) -> Self {
        ClientError::System(e)
    }
}

/// A client of `verifyd`.
#[derive(Debug)]
pub struct Client {
    endpoint: Slot,
    slot: Slot,
    timeout: u64,
    buffer: Option<Borrowed>,
}

impl Client {
    /// Through `endpoint`, with buffers in the empty slot `slot`. Every call
    /// waits at most `timeout` nanoseconds.
    #[must_use]
    pub fn new(endpoint: Slot, slot: Slot, timeout: u64) -> Client {
        Client {
            endpoint,
            slot,
            timeout,
            buffer: None,
        }
    }

    /// Get a buffer to write to. It is the service's again with the next call.
    pub fn open(
        &mut self,
        ipc: &mut Ipc,
        memory: &mut Memory,
    ) -> Result<&mut Borrowed, ClientError> {
        // One slot always fits.
        let _ = ipc.offer(&[self.slot]);
        let m = self.call(ipc, &Request::Open)?;
        if Reply::read(&m) != Some(Reply::Lent) {
            return Err(refusal(&m));
        }
        if let Some(b) = &mut self.buffer {
            b.replace(self.slot)?;
        } else {
            self.buffer = Some(memory.borrow(self.slot)?);
        }
        self.buffer.as_mut().ok_or(ClientError::Protocol)
    }

    /// Have the first `len` bytes of the buffer checked.
    pub fn check(&mut self, ipc: &mut Ipc, len: usize) -> Result<Verdict, ClientError> {
        let m = self.call(ipc, &Request::Verify(len))?;
        match Reply::read(&m) {
            Some(Reply::Verdict(v)) => Ok(v),
            _ => Err(refusal(&m)),
        }
    }

    /// Have an envelope checked. Of one that is too long in any case, the service
    /// gets as much as it needs to see that.
    pub fn verify(
        &mut self,
        ipc: &mut Ipc,
        memory: &mut Memory,
        envelope: &[u8],
    ) -> Result<Verdict, ClientError> {
        let seen = &envelope[..envelope.len().min(MAX_SEEN)];
        let buffer = self.open(ipc, memory)?;
        buffer.write(0, seen).map_err(|_| ClientError::Protocol)?;
        self.check(ipc, seen.len())
    }

    /// The buffer, whether it is still this client's or not.
    #[must_use]
    pub fn into_buffer(self) -> Option<Borrowed> {
        self.buffer
    }

    fn call(&self, ipc: &mut Ipc, request: &Request) -> Result<Message, ClientError> {
        Ok(ipc.call(self.endpoint, &request.write(), self.timeout)?)
    }
}

fn refusal(m: &Message) -> ClientError {
    match Reply::read(m) {
        Some(Reply::Refused(why)) => ClientError::Refused(why),
        _ => ClientError::Protocol,
    }
}
