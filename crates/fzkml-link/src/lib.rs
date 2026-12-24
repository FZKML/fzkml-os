//! What a session between two nodes does with bytes, except for the handshake and the
//! cipher (KOS-505, after ADR 0011, which is proposed and not accepted): records,
//! messages in several records, how a session ends, and its limits.
//!
//! **There is no cryptography in here.** [`Seal`] and [`Open`] stand for a Noise
//! transport state in one direction. Which library provides it is ADR 0011's question
//! N3. Nothing here says anything about secrecy until one does.
//!
//! # Records
//!
//! A record is a length of two bytes, big-endian, and that many bytes of ciphertext:
//! a kind, a piece of a message, and the cipher's tag. A record of kind
//! [`Kind::Part`] is followed by more of the same message, one of kind [`Kind::Last`]
//! ends it, and one of kind [`Kind::Close`] ends the session.
//!
//! # Rules
//!
//! - **The first failure is the end.** After any error a [`Receiver`] gives nothing more,
//!   whatever comes.
//! - A length is checked as soon as it is there, before anything is kept for it.
//!   A receiver has one buffer for a record and one for a message, made at the start.
//! - A message is given out whole or not at all.
//! - A stream that stops without [`Kind::Close`] was cut off: [`Receiver::end`] says so.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

#[doc(hidden)]
pub mod fuzz;

/// Bytes of a record's length.
pub const LENGTH: usize = 2;
/// Bytes of the cipher's tag.
pub const TAG: usize = 16;
/// Most bytes of a record after its length: a Noise message.
pub const MAX_RECORD: usize = 65_535;
/// Most bytes of a message that fit in one record.
pub const MAX_PIECE: usize = MAX_RECORD - TAG - 1;
/// Most bytes of a message: upstream's `transport::MAX_FRAME`.
pub const MAX_MESSAGE: usize = 65_536;
/// Bytes of a record with nothing in it.
const EMPTY: usize = LENGTH + 1 + TAG;
/// Most bytes in one direction before a new handshake.
pub const MAX_BYTES: u64 = 1 << 30;

/// What a record is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// A part of a message, and more follows.
    Part = 0,
    /// The last part of a message, or all of it.
    Last = 1,
    /// The sender will send nothing more. It has no contents.
    Close = 2,
}

/// The cipher in the direction to the other node.
pub trait Seal {
    /// Encrypt `buffer` in place and add the tag of [`TAG`] bytes. Each call uses the
    /// next nonce. `None` ends the session.
    fn seal(&mut self, buffer: &mut Vec<u8>) -> Option<()>;
}

/// The cipher in the direction from the other node.
pub trait Open {
    /// Check and decrypt `buffer` in place, and take its tag away. Each call uses the
    /// next nonce. `None` if the record is not the one the other node sealed at this
    /// place, and then `buffer` is not looked at again.
    fn open(&mut self, buffer: &mut Vec<u8>) -> Option<()>;
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkError {
    /// A record that is too short to have a kind and a tag.
    Short,
    /// The cipher refused a record: it was changed, repeated, left out, moved or made up.
    Cipher,
    /// Not a [`Kind`], or its contents are not right for it.
    Kind,
    /// A message, or a part of one, with nothing in it.
    Empty,
    /// A message longer than [`MAX_MESSAGE`].
    TooLong,
    /// More than [`MAX_BYTES`]. A new handshake is due, and nothing is wrong.
    Used,
    /// The session is closed or has failed before.
    Ended,
    /// The stream ended, or something came, where the session was not closed.
    CutOff,
    /// Not enough memory for the buffers.
    NoMemory,
}

fn buffer(size: usize) -> Result<Vec<u8>, LinkError> {
    let mut v = Vec::new();
    v.try_reserve_exact(size).map_err(|_| LinkError::NoMemory)?;
    Ok(v)
}

/// Makes records out of messages.
#[derive(Debug)]
pub struct Sender<C> {
    cipher: C,
    record: Vec<u8>,
    /// Bytes given out, or `None` when the session has ended.
    sent: Option<u64>,
}

impl<C: Seal> Sender<C> {
    /// For a session whose handshake is complete.
    pub fn new(cipher: C) -> Result<Sender<C>, LinkError> {
        Ok(Sender {
            cipher,
            record: buffer(MAX_RECORD)?,
            sent: Some(0),
        })
    }

    /// Hand the records of `message` to `write`, which returns whether it took all of
    /// them. If it did not, the session has ended: the other node misses something.
    ///
    /// [`LinkError::Used`] comes before anything is written, and [`Sender::close`]
    /// still works then.
    pub fn send(
        &mut self,
        message: &[u8],
        mut write: impl FnMut(&[u8]) -> bool,
    ) -> Result<(), LinkError> {
        let sent = self.sent.ok_or(LinkError::Ended)?;
        if message.is_empty() {
            return Err(LinkError::Empty);
        }
        if message.len() > MAX_MESSAGE {
            return Err(LinkError::TooLong);
        }
        let records = message.len().div_ceil(MAX_PIECE);
        let size = message.len() + records * EMPTY;
        // Closing has to fit as well.
        if sent + (size + EMPTY) as u64 > MAX_BYTES {
            return Err(LinkError::Used);
        }
        for (i, piece) in message.chunks(MAX_PIECE).enumerate() {
            let last = i + 1 == records;
            let kind = if last { Kind::Last } else { Kind::Part };
            self.record(kind, piece, &mut write)?;
        }
        Ok(())
    }

    /// Tell the other node that nothing more comes, and end the session.
    pub fn close(&mut self, mut write: impl FnMut(&[u8]) -> bool) -> Result<(), LinkError> {
        self.sent.ok_or(LinkError::Ended)?;
        let r = self.record(Kind::Close, &[], &mut write);
        self.sent = None;
        r
    }

    fn record(
        &mut self,
        kind: Kind,
        piece: &[u8],
        write: &mut impl FnMut(&[u8]) -> bool,
    ) -> Result<(), LinkError> {
        // Until this record is out, the session has ended.
        let sent = self.sent.take().ok_or(LinkError::Ended)?;
        self.record.clear();
        self.record.push(kind as u8);
        self.record.extend_from_slice(piece);
        let sealed = self.cipher.seal(&mut self.record);
        let length = u16::try_from(self.record.len()).map_err(|_| LinkError::TooLong)?;
        if sealed.is_none() || self.record.len() != 1 + piece.len() + TAG {
            return Err(LinkError::Cipher);
        }
        if !write(&length.to_be_bytes()) || !write(&self.record) {
            return Err(LinkError::CutOff);
        }
        self.sent = Some(sent + LENGTH as u64 + u64::from(length));
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Open,
    Closed,
    Failed,
}

/// Makes messages out of a stream of bytes.
#[derive(Debug)]
pub struct Receiver<C> {
    cipher: C,
    state: State,
    length: [u8; LENGTH],
    /// Bytes of the current record that are here, its length included.
    have: usize,
    record: Vec<u8>,
    message: Vec<u8>,
    /// Whether `message` was given out and is to be cleared.
    given: bool,
    received: u64,
}

impl<C: Open> Receiver<C> {
    /// For a session whose handshake is complete.
    pub fn new(cipher: C) -> Result<Receiver<C>, LinkError> {
        Ok(Receiver {
            cipher,
            state: State::Open,
            length: [0; LENGTH],
            have: 0,
            record: buffer(MAX_RECORD)?,
            message: buffer(MAX_MESSAGE)?,
            given: false,
            received: 0,
        })
    }

    /// Take bytes from `stream`, up to the end of the next message. What is left in
    /// `stream` belongs to the next call. `None`: all bytes were taken, and there is no
    /// whole message yet.
    ///
    /// Bytes after [`Kind::Close`] are an error, and so is everything after an error.
    pub fn receive(&mut self, stream: &mut &[u8]) -> Result<Option<&[u8]>, LinkError> {
        if self.given {
            self.given = false;
            self.message.clear();
        }
        while !stream.is_empty() {
            match self.state {
                State::Open => {}
                State::Closed => return Err(self.fail(LinkError::CutOff)),
                State::Failed => return Err(LinkError::Ended),
            }
            match self.take(stream) {
                Ok(true) => {
                    self.given = true;
                    return Ok(Some(&self.message));
                }
                Ok(false) => {}
                Err(e) => return Err(self.fail(e)),
            }
        }
        if self.state == State::Failed {
            return Err(LinkError::Ended);
        }
        Ok(None)
    }

    /// Whether the other node has closed the session.
    #[must_use]
    pub fn closed(&self) -> bool {
        self.state == State::Closed
    }

    /// The stream has ended. `Ok` only if the other node said that it would.
    pub fn end(&mut self) -> Result<(), LinkError> {
        match self.state {
            State::Closed => Ok(()),
            State::Open => Err(self.fail(LinkError::CutOff)),
            State::Failed => Err(LinkError::Ended),
        }
    }

    fn fail(&mut self, e: LinkError) -> LinkError {
        self.state = State::Failed;
        self.message.clear();
        self.record.clear();
        e
    }

    /// Take the bytes of one record, or as many as there are. Whether a message is whole.
    fn take(&mut self, stream: &mut &[u8]) -> Result<bool, LinkError> {
        while self.have < LENGTH {
            let Some((&byte, rest)) = stream.split_first() else {
                return Ok(false);
            };
            self.length[self.have] = byte;
            self.have += 1;
            *stream = rest;
        }
        let length = usize::from(u16::from_be_bytes(self.length));
        if length < 1 + TAG {
            return Err(LinkError::Short);
        }
        if self.received + (LENGTH + length) as u64 > MAX_BYTES {
            return Err(LinkError::Used);
        }
        let missing = LENGTH + length - self.have;
        let (now, rest) = stream.split_at(missing.min(stream.len()));
        self.record.extend_from_slice(now);
        self.have += now.len();
        *stream = rest;
        if now.len() < missing {
            return Ok(false);
        }
        self.received += (LENGTH + length) as u64;
        self.have = 0;
        let r = self.opened(length);
        self.record.clear();
        r
    }

    /// A whole record.
    fn opened(&mut self, length: usize) -> Result<bool, LinkError> {
        self.cipher
            .open(&mut self.record)
            .ok_or(LinkError::Cipher)?;
        if self.record.len() != length - TAG {
            return Err(LinkError::Cipher);
        }
        let (kind, piece) = self.record.split_first().ok_or(LinkError::Kind)?;
        let last = match kind {
            0 => false,
            1 => true,
            2 if piece.is_empty() && self.message.is_empty() => {
                self.state = State::Closed;
                return Ok(false);
            }
            _ => return Err(LinkError::Kind),
        };
        if piece.is_empty() {
            return Err(LinkError::Empty);
        }
        if piece.len() > MAX_MESSAGE - self.message.len() {
            return Err(LinkError::TooLong);
        }
        self.message.extend_from_slice(piece);
        Ok(last)
    }
}
