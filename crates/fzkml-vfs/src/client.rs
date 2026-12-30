//! The client's side.

use fzkml_runtime::abi::Error;
use fzkml_runtime::ipc::{Ipc, Message};
use fzkml_runtime::{Slot, sys};

use crate::message::{MAX_READ, Refusal, Reply, Request};
use crate::path::Path;

/// Why a client did not get what it asked for.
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

/// The files this process may open.
#[derive(Debug)]
pub struct Files {
    endpoint: Slot,
    timeout: u64,
}

impl Files {
    /// Through `endpoint`, waiting at most `timeout` nanoseconds for every
    /// answer. This closes what an earlier run of this process had open.
    pub fn begin(ipc: &mut Ipc, endpoint: Slot, timeout: u64) -> Result<Files, ClientError> {
        match call(ipc, endpoint, &Request::Begin, timeout)?.1 {
            Reply::Done => Ok(Files { endpoint, timeout }),
            other => Err(wrong(other)),
        }
    }

    /// Open a file. Its handle goes to the empty slot `slot`.
    pub fn open(&self, ipc: &mut Ipc, path: &str, slot: Slot) -> Result<File, ClientError> {
        let bad = ClientError::Refused(Refusal::BadPath);
        let path = Path::new(path.as_bytes()).ok_or(bad)?;
        // One slot always fits.
        let _ = ipc.offer(&[slot]);
        let (m, reply) = call(ipc, self.endpoint, &Request::open(path), self.timeout)?;
        match reply {
            Reply::Opened(len) if m.caps().next() == Some(slot) => {
                Ok(File::from_handle(slot, len, self.timeout))
            }
            other => Err(wrong(other)),
        }
    }
}

/// An open file.
#[derive(Debug)]
pub struct File {
    slot: Slot,
    len: u64,
    timeout: u64,
}

impl File {
    /// From a handle that is in `slot`, however it came there.
    #[must_use]
    pub fn from_handle(slot: Slot, len: u64, timeout: u64) -> File {
        File { slot, len, timeout }
    }

    /// Its size, as the service or whoever gave the handle said.
    #[expect(clippy::len_without_is_empty, reason = "a size, not a collection")]
    #[must_use]
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Read from `offset` until `into` is full or the file ends, and say how much
    /// that was.
    pub fn read(&self, ipc: &mut Ipc, offset: u64, into: &mut [u8]) -> Result<usize, ClientError> {
        let mut done = 0;
        while done < into.len() {
            let len = (into.len() - done).min(MAX_READ);
            let Some(offset) = offset.checked_add(done as u64) else {
                break;
            };
            let request = Request::Read { offset, len };
            let bytes = match call(ipc, self.slot, &request, self.timeout)?.1 {
                Reply::Data(b) if b.as_ref().len() <= len => b,
                other => return Err(wrong(other)),
            };
            let bytes = bytes.as_ref();
            into[done..done + bytes.len()].copy_from_slice(bytes);
            done += bytes.len();
            if bytes.len() < len {
                break;
            }
        }
        Ok(done)
    }

    /// Close it and empty the slot. Whoever else has the handle loses the file
    /// too.
    pub fn close(self, ipc: &mut Ipc) -> Result<(), ClientError> {
        let answer = call(ipc, self.slot, &Request::Close, self.timeout);
        sys::release(self.slot)?;
        match answer?.1 {
            Reply::Done => Ok(()),
            other => Err(wrong(other)),
        }
    }
}

fn call(
    ipc: &mut Ipc,
    to: Slot,
    request: &Request,
    timeout: u64,
) -> Result<(Message, Reply), ClientError> {
    let m = ipc.call(to, &request.write(), timeout)?;
    let reply = Reply::read(&m).ok_or(ClientError::Protocol)?;
    Ok((m, reply))
}

fn wrong(reply: Reply) -> ClientError {
    match reply {
        Reply::Refused(why) => ClientError::Refused(why),
        _ => ClientError::Protocol,
    }
}
