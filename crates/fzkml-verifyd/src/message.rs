//! The messages as words, and back. Both directions refuse what is not exactly
//! as described: neither side trusts the other's memory.

use core::fmt;

use fzkml_runtime::ipc::Message;

use crate::{MAX_SEEN, OPEN, VERIFY};

/// Label of a reply that carries a buffer.
pub const LENT: u64 = 1;
/// Label of a reply with a verdict.
pub const VERDICT: u64 = 2;
/// Label of a reply that says why there is none.
pub const REFUSED: u64 = 3;

const CODE_WORDS: usize = 8;
/// Longest rejection code.
pub const MAX_CODE: usize = CODE_WORDS * 8;
/// Accepted or not, the digest, three measurements, the code's length and the
/// code.
const VERDICT_WORDS: usize = 1 + 4 + 3 + 1 + CODE_WORDS;

/// What a client asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// A buffer.
    Open,
    /// The verdict on this many bytes of the buffer.
    Verify(usize),
}

impl Request {
    /// `None` if it is no request of this protocol.
    #[must_use]
    pub fn read(m: &Message) -> Option<Request> {
        match (m.label(), m.words(), m.caps().next()) {
            (OPEN, [], None) => Some(Request::Open),
            (VERIFY, &[len], None) => {
                let len = usize::try_from(len).ok()?;
                (len <= MAX_SEEN).then_some(Request::Verify(len))
            }
            _ => None,
        }
    }

    /// The message.
    #[must_use]
    pub fn write(self) -> Message {
        match self {
            Request::Open => message(OPEN, &[]),
            Request::Verify(len) => message(VERIFY, &[len as u64]),
        }
    }
}

/// A rejection code, such as `stale-parent`: lower-case letters, digits and
/// `-`, from 1 to [`MAX_CODE`] bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Code {
    bytes: [u8; MAX_CODE],
    len: usize,
}

impl Code {
    /// `None` if `text` is no code.
    #[must_use]
    pub fn new(text: &str) -> Option<Code> {
        let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        if text.is_empty() || !text.bytes().all(plain) {
            return None;
        }
        let mut bytes = [0; MAX_CODE];
        bytes
            .get_mut(..text.len())?
            .copy_from_slice(text.as_bytes());
        let len = text.len();
        Some(Code { bytes, len })
    }

    /// Its text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        // `new` took it from a `str` of ASCII bytes.
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Code({})", self.as_str())
    }
}

/// What the service has needed so far, and for this envelope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// The most heap in use since the service started, in bytes.
    pub heap: u64,
    /// The most stack in use since the service started, in bytes.
    pub stack: u64,
    /// How long this check took, in nanoseconds.
    pub nanoseconds: u64,
}

/// What the verifier says about an envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// Why it is refused; `None` if it is accepted.
    pub rejected: Option<Code>,
    /// SHA-256 of the result as the hosted `fzkml-verify` prints it, without the
    /// newline. It is how all of a result is compared, not only its code.
    pub digest: [u8; 32],
    /// What it took.
    pub usage: Usage,
}

/// Why there is no verdict. It says nothing about the envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Refusal {
    /// The badge is none of a client's.
    NoClient = 1,
    /// Not a request of this protocol.
    BadRequest = 2,
    /// The client has no buffer: it has to call [`OPEN`] before each
    /// [`VERIFY`].
    NotOpen = 3,
    /// The client offered no slot for the buffer.
    NoSlot = 4,
    /// The service could not make or take back a buffer.
    NoBuffer = 5,
    /// The service lacks what the check needs, such as a key file. The hosted
    /// verifier ends with status 2 then.
    NoInputs = 6,
}

impl Refusal {
    const ALL: [Refusal; 6] = [
        Refusal::NoClient,
        Refusal::BadRequest,
        Refusal::NotOpen,
        Refusal::NoSlot,
        Refusal::NoBuffer,
        Refusal::NoInputs,
    ];
}

/// What the service answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// The buffer comes with the message.
    Lent,
    /// The verdict.
    Verdict(Verdict),
    /// There is none.
    Refused(Refusal),
}

impl Reply {
    /// `None` if it is no answer of this protocol.
    #[must_use]
    pub fn read(m: &Message) -> Option<Reply> {
        let caps = m.caps().count();
        match (m.label(), m.words(), caps) {
            (LENT, [], 1) => Some(Reply::Lent),
            (REFUSED, &[code], 0) => Refusal::ALL
                .into_iter()
                .find(|&r| r as u64 == code)
                .map(Reply::Refused),
            (VERDICT, words, 0) => {
                let words: &[u64; VERDICT_WORDS] = words.try_into().ok()?;
                read_verdict(words).map(Reply::Verdict)
            }
            _ => None,
        }
    }

    /// The message, without the buffer's capability.
    #[must_use]
    pub fn write(&self) -> Message {
        match self {
            Reply::Lent => message(LENT, &[]),
            Reply::Refused(why) => message(REFUSED, &[*why as u64]),
            Reply::Verdict(v) => message(VERDICT, &write_verdict(v)),
        }
    }
}

fn write_verdict(v: &Verdict) -> [u64; VERDICT_WORDS] {
    let mut words = [0; VERDICT_WORDS];
    words[0] = v.rejected.is_none().into();
    put(&mut words[1..5], &v.digest);
    words[5..8].copy_from_slice(&[v.usage.heap, v.usage.stack, v.usage.nanoseconds]);
    if let Some(code) = &v.rejected {
        words[8] = code.len as u64;
        put(&mut words[9..], &code.bytes);
    }
    words
}

fn read_verdict(words: &[u64; VERDICT_WORDS]) -> Option<Verdict> {
    let mut digest = [0; 32];
    get(&words[1..5], &mut digest);
    let mut bytes = [0; MAX_CODE];
    get(&words[9..], &mut bytes);
    let len = usize::try_from(words[8]).ok()?;
    let (text, rest) = bytes.split_at_checked(len)?;
    if rest.iter().any(|&b| b != 0) {
        return None;
    }
    let rejected = match words[0] {
        1 if len == 0 => None,
        0 => Some(Code::new(core::str::from_utf8(text).ok()?)?),
        _ => return None,
    };
    Some(Verdict {
        rejected,
        digest,
        usage: Usage {
            heap: words[5],
            stack: words[6],
            nanoseconds: words[7],
        },
    })
}

fn put(words: &mut [u64], bytes: &[u8]) {
    let (chunks, _) = bytes.as_chunks();
    for (w, b) in words.iter_mut().zip(chunks) {
        *w = u64::from_le_bytes(*b);
    }
}

fn get(words: &[u64], bytes: &mut [u8]) {
    let (chunks, _) = bytes.as_chunks_mut();
    for (w, b) in words.iter().zip(chunks) {
        *b = w.to_le_bytes();
    }
}

fn message(label: u64, words: &[u64]) -> Message {
    const { assert!(VERDICT_WORDS <= fzkml_runtime::abi::MAX_WORDS) };
    match Message::new(label, words) {
        Ok(m) => m,
        // Checked above: nothing here is longer than a verdict.
        Err(_) => unreachable!("every message of this protocol fits"),
    }
}

/// The one line by which a result is compared with the hosted verifier's:
///
/// ```text
/// fzkml-verdict stale-001 rejected stale-parent 5f70…
/// ```
///
/// Name, verdict, code (`-` if accepted) and the digest of the whole result.
#[derive(Clone, Copy, Debug)]
pub struct Line<'a> {
    /// What the vector is called.
    pub name: &'a str,
    /// The verdict on it.
    pub verdict: &'a Verdict,
}

impl fmt::Display for Line<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (word, code) = match &self.verdict.rejected {
            None => ("accepted", "-"),
            Some(code) => ("rejected", code.as_str()),
        };
        write!(f, "fzkml-verdict {} {word} {code} ", self.name)?;
        self.verdict
            .digest
            .iter()
            .try_for_each(|b| write!(f, "{b:02x}"))
    }
}
