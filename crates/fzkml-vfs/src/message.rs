//! The messages as words, and back. Both directions refuse what is not exactly
//! as described.

use fzkml_runtime::abi::MAX_WORDS;
use fzkml_runtime::ipc::Message;

use crate::path::{MAX_PATH, Path};
use crate::{BEGIN, CLOSE, OPEN, READ};

/// Label of a reply that says only that it is done.
pub const DONE: u64 = 1;
/// Label of a reply with a handle and the size of the file.
pub const OPENED: u64 = 2;
/// Label of a reply with bytes.
pub const DATA: u64 = 3;
/// Label of a reply that says why not.
pub const REFUSED: u64 = 4;

/// Most bytes in one reply.
pub const MAX_READ: usize = (MAX_WORDS - 1) * 8;
const _: () = assert!(MAX_PATH <= MAX_READ);

/// Up to [`MAX_READ`] bytes, as a message has them: their number, then the bytes
/// in as few words as they need, zeros behind them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bytes {
    len: usize,
    bytes: [u8; MAX_READ],
}

impl Bytes {
    /// `len` bytes, all zero. `None` if that is too many.
    #[must_use]
    pub fn zeros(len: usize) -> Option<Bytes> {
        let bytes = [0; MAX_READ];
        (len <= MAX_READ).then_some(Bytes { len, bytes })
    }

    /// These. `None` if they are too many.
    #[must_use]
    pub fn new(from: &[u8]) -> Option<Bytes> {
        let mut b = Bytes::zeros(from.len())?;
        b.as_mut().copy_from_slice(from);
        Some(b)
    }

    fn read(words: &[u64]) -> Option<Bytes> {
        let (&len, words) = words.split_first()?;
        let mut b = Bytes::zeros(usize::try_from(len).ok()?)?;
        if words.len() != b.len.div_ceil(8) {
            return None;
        }
        for (to, word) in b.bytes.as_chunks_mut::<8>().0.iter_mut().zip(words) {
            *to = word.to_le_bytes();
        }
        b.bytes[b.len..].iter().all(|&z| z == 0).then_some(b)
    }

    fn write(&self, label: u64) -> Message {
        let mut words = [0; MAX_WORDS];
        words[0] = self.len as u64;
        for (to, from) in words[1..].iter_mut().zip(self.bytes.as_chunks::<8>().0) {
            *to = u64::from_le_bytes(*from);
        }
        message(label, &words[..1 + self.len.div_ceil(8)])
    }
}

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl AsMut<[u8]> for Bytes {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.bytes[..self.len]
    }
}

/// What a client or the holder of a handle asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "no heap, and one exists at a time"
)]
pub enum Request {
    /// See [`BEGIN`].
    Begin,
    /// See [`OPEN`]. Whether it is a path is still to be seen.
    Open(Bytes),
    /// See [`READ`]. Fewer bytes come if the file ends before.
    Read {
        /// From here.
        offset: u64,
        /// So many, at most [`MAX_READ`].
        len: usize,
    },
    /// See [`CLOSE`].
    Close,
}

impl Request {
    /// `None` if it is no request of this protocol.
    #[must_use]
    pub fn read(m: &Message) -> Option<Request> {
        if m.caps().next().is_some() {
            return None;
        }
        match (m.label(), m.words()) {
            (BEGIN, []) => Some(Request::Begin),
            (OPEN, words) => Bytes::read(words).map(Request::Open),
            (READ, &[offset, len]) => {
                let len = usize::try_from(len).ok().filter(|&l| l <= MAX_READ)?;
                Some(Request::Read { offset, len })
            }
            (CLOSE, []) => Some(Request::Close),
            _ => None,
        }
    }

    /// The request to open a path.
    #[must_use]
    pub fn open(path: Path<'_>) -> Request {
        // A path is never too long, as asserted above.
        let none = Bytes {
            len: 0,
            bytes: [0; MAX_READ],
        };
        Request::Open(Bytes::new(path.as_str().as_bytes()).unwrap_or(none))
    }

    /// The message.
    #[must_use]
    pub fn write(&self) -> Message {
        match self {
            Request::Begin => message(BEGIN, &[]),
            Request::Open(path) => path.write(OPEN),
            Request::Read { offset, len } => message(READ, &[*offset, *len as u64]),
            Request::Close => message(CLOSE, &[]),
        }
    }
}

/// Why a request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// It is no request of this protocol, or not one that this capability is for.
    BadRequest,
    /// The badge is no client's.
    NoClient,
    /// What it wants to open is no path.
    BadPath,
    /// The client has no grant for this path. This does not say whether there is
    /// such a file.
    NotGranted,
    /// The client may open it, but there is no such file.
    NotFound,
    /// The client has as many files open as it may.
    TooMany,
    /// The service has no room for another handle.
    Full,
    /// The caller offered no slot for the handle.
    NoSlot,
    /// The handle was closed.
    Closed,
    /// The medium did not give what it should.
    Unreadable,
}

impl Refusal {
    /// All of them. Each one's code is its place here, from 1.
    pub const ALL: [Refusal; 10] = [
        Refusal::BadRequest,
        Refusal::NoClient,
        Refusal::BadPath,
        Refusal::NotGranted,
        Refusal::NotFound,
        Refusal::TooMany,
        Refusal::Full,
        Refusal::NoSlot,
        Refusal::Closed,
        Refusal::Unreadable,
    ];
}

/// What the service answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "no heap, and one exists at a time"
)]
pub enum Reply {
    /// It is done.
    Done,
    /// The file is open, and so many bytes long. The message brings its handle.
    Opened(u64),
    /// What was read.
    Data(Bytes),
    /// It was not done.
    Refused(Refusal),
}

impl Reply {
    /// `None` if it is no reply of this protocol. Whether a handle came with it
    /// is for the caller to see.
    #[must_use]
    pub fn read(m: &Message) -> Option<Reply> {
        match (m.label(), m.words()) {
            (DONE, []) => Some(Reply::Done),
            (OPENED, &[len]) => Some(Reply::Opened(len)),
            (DATA, words) => Bytes::read(words).map(Reply::Data),
            (REFUSED, &[code]) => {
                let place = usize::try_from(code).ok()?.checked_sub(1)?;
                Refusal::ALL.get(place).copied().map(Reply::Refused)
            }
            _ => None,
        }
    }

    /// The message, without the handle.
    #[must_use]
    pub fn write(&self) -> Message {
        match self {
            Reply::Done => message(DONE, &[]),
            Reply::Opened(len) => message(OPENED, &[*len]),
            Reply::Data(bytes) => bytes.write(DATA),
            Reply::Refused(why) => {
                let place = Refusal::ALL.iter().position(|r| r == why);
                message(REFUSED, &[place.map_or(0, |p| p as u64 + 1)])
            }
        }
    }
}

fn message(label: u64, words: &[u64]) -> Message {
    match Message::new(label, words) {
        Ok(m) => m,
        // The longest are `Bytes`, which fit by the length of `MAX_READ`.
        Err(_) => unreachable!("every message of this protocol fits"),
    }
}
