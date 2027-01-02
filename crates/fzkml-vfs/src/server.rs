//! The service's side.

use fzkml_runtime::abi::{Error, Right, TIMEOUT_NEVER};
use fzkml_runtime::ipc::{Ipc, Message, Transfer};
use fzkml_runtime::sys::{self, Place};
use fzkml_runtime::{Context, Slot};

use crate::MAX_CLIENTS;
use crate::fs::Mount;
use crate::grants::Grants;
use crate::handles::{Full, Handles, Open};
use crate::message::{Bytes, Refusal, Reply, Request};
use crate::path::Path;

/// What the service decides by.
#[derive(Debug)]
pub struct Server<'a> {
    mounts: &'a [Mount<'a>],
    grants: Grants<'a>,
    handles: Handles,
}

/// An answer, and the badge of the handle that has to go with it, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    /// The message, but for the handle.
    pub reply: Reply,
    /// A capability with this badge belongs into the message. If it does not
    /// reach the caller, [`Server::undo`] closes the file again.
    pub handle: Option<u64>,
}

impl<'a> Server<'a> {
    /// With nothing open. `now` is for [`Handles::new`].
    #[must_use]
    pub fn new(mounts: &'a [Mount<'a>], grants: Grants<'a>, now: u64) -> Server<'a> {
        Server {
            mounts,
            grants,
            handles: Handles::new(now),
        }
    }

    /// Answer a request.
    pub fn answer(&mut self, request: &Message) -> Answer {
        let badge = request.badge();
        let answer = if Handles::is_handle(badge) {
            self.with_handle(badge, request).map(|r| (r, None))
        } else {
            self.with_client(badge, request)
        };
        let (reply, handle) = answer.unwrap_or_else(|why| (Reply::Refused(why), None));
        Answer { reply, handle }
    }

    /// The handle with this badge reached nobody.
    pub fn undo(&mut self, badge: u64) {
        self.handles.remove(badge);
    }

    fn with_client(&mut self, client: u64, m: &Message) -> Result<(Reply, Option<u64>), Refusal> {
        if client == 0 || client > MAX_CLIENTS as u64 {
            return Err(Refusal::NoClient);
        }
        match Request::read(m).ok_or(Refusal::BadRequest)? {
            Request::Begin => {
                self.handles.forget(client);
                Ok((Reply::Done, None))
            }
            Request::Open(path) => {
                let path = Path::new(path.as_ref()).ok_or(Refusal::BadPath)?;
                // Before anything else, so that it says nothing about the files.
                if !self.grants.allow(client, path) {
                    return Err(Refusal::NotGranted);
                }
                let mut mounts = self.mounts.iter().enumerate();
                let (mount, inside) = mounts
                    .find_map(|(i, m)| Some((i, path.below(m.at)?)))
                    .ok_or(Refusal::NotFound)?;
                // The mount itself is a directory.
                let inside = Path::new(inside.as_bytes()).ok_or(Refusal::NotFound)?;
                let node = self.mounts[mount]
                    .fs
                    .find(inside)
                    .map_err(|_| Refusal::Unreadable)?
                    .ok_or(Refusal::NotFound)?;
                let open = Open {
                    client,
                    mount,
                    node,
                };
                let badge = self.handles.add(open).map_err(|full| match full {
                    Full::Client => Refusal::TooMany,
                    Full::All => Refusal::Full,
                })?;
                Ok((Reply::Opened(node.len), Some(badge)))
            }
            Request::Read { .. } | Request::Close => Err(Refusal::BadRequest),
        }
    }

    fn with_handle(&mut self, badge: u64, m: &Message) -> Result<Reply, Refusal> {
        let open = *self.handles.get(badge).ok_or(Refusal::Closed)?;
        match Request::read(m).ok_or(Refusal::BadRequest)? {
            Request::Read { offset, len } => {
                let left = open.node.len.saturating_sub(offset);
                let len = usize::try_from(left).unwrap_or(usize::MAX).min(len);
                let mut bytes = Bytes::zeros(len).ok_or(Refusal::BadRequest)?;
                if len > 0 {
                    let fs = self.mounts[open.mount].fs;
                    fs.read(open.node, offset, bytes.as_mut())
                        .map_err(|_| Refusal::Unreadable)?;
                }
                Ok(Reply::Data(bytes))
            }
            Request::Close => {
                self.handles.remove(badge);
                Ok(Reply::Done)
            }
            Request::Begin | Request::Open(_) => Err(Refusal::BadRequest),
        }
    }
}

/// Answer the calls that come through `endpoint` until that fails, and say why.
/// The capability needs `RECEIVE`, `GRANT` to send handles, and `SEND` and
/// `COPY` to make them. The slot `empty` is empty.
pub fn serve(cx: &mut Context, server: &mut Server<'_>, endpoint: Slot, empty: Slot) -> Error {
    loop {
        let request = match cx.ipc.recv(endpoint, TIMEOUT_NEVER) {
            Ok(m) => m,
            Err(e) => return e,
        };
        if !request.wants_reply() {
            continue;
        }
        let Answer { reply, handle } = server.answer(&request);
        // If the client has gone, the reply fails and concerns nobody.
        let Some(badge) = handle else {
            let _ = cx.ipc.reply(&reply.write());
            continue;
        };
        if give(&mut cx.ipc, &reply, endpoint, empty, badge).is_err() {
            server.undo(badge);
            // Not moved, or not even made.
            let _ = sys::release(empty);
            // If the caller offered no slot, it is still waiting (ADR 0008).
            let _ = cx.ipc.reply(&Reply::Refused(Refusal::NoSlot).write());
        }
    }
}

fn give(ipc: &mut Ipc, reply: &Reply, from: Slot, empty: Slot, badge: u64) -> Result<(), Error> {
    sys::cap_mint_badge(from, Place::Own(empty), Right::Send.bit(), badge)?;
    let mut message = reply.write();
    message
        .attach(empty, Transfer::Move)
        .map_err(|_| Error::InvalidArgument)?;
    ipc.reply(&message)
}
