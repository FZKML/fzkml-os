//! The messages as words, and back. Both directions refuse what is not exactly
//! as described.

use fzkml_runtime::abi::MAX_WORDS;
use fzkml_runtime::ipc::Message;

/// What is this model? The answer is [`Reply::About`].
pub const ABOUT: u64 = 1;
/// Run it on these values. The answer is [`Reply::Output`].
pub const RUN: u64 = 2;

/// Label of a reply that says what a model is.
pub const IS: u64 = 1;
/// Label of a reply with values.
pub const OUTPUT: u64 = 2;
/// Label of a reply that says why not.
pub const REFUSED: u64 = 3;

/// Most values in one message: two in a word, after their number.
pub const MAX_VALUES: usize = (MAX_WORDS - 1) * 2;

/// Up to [`MAX_VALUES`] values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Values {
    len: usize,
    values: [i32; MAX_VALUES],
}

impl Values {
    /// These. `None` if they are too many.
    #[must_use]
    pub fn new(from: &[i32]) -> Option<Values> {
        let mut values = [0; MAX_VALUES];
        values.get_mut(..from.len())?.copy_from_slice(from);
        let len = from.len();
        Some(Values { len, values })
    }

    fn read(words: &[u64]) -> Option<Values> {
        let (&len, words) = words.split_first()?;
        let len = usize::try_from(len).ok().filter(|&l| l <= MAX_VALUES)?;
        if words.len() != len.div_ceil(2) {
            return None;
        }
        let mut values = [0; MAX_VALUES];
        for (to, &word) in values.as_chunks_mut::<2>().0.iter_mut().zip(words) {
            let [a, b, c, d, e, f, g, h] = word.to_le_bytes();
            *to = [
                i32::from_le_bytes([a, b, c, d]),
                i32::from_le_bytes([e, f, g, h]),
            ];
        }
        let rest = values[len..].iter().all(|&v| v == 0);
        rest.then_some(Values { len, values })
    }

    fn write(&self, label: u64) -> Message {
        let mut words = [0; MAX_WORDS];
        words[0] = self.len as u64;
        for (to, &[a, b]) in words[1..].iter_mut().zip(self.values.as_chunks::<2>().0) {
            *to = u64::from(a.cast_unsigned()) | u64::from(b.cast_unsigned()) << 32;
        }
        message(label, &words[..1 + self.len.div_ceil(2)])
    }
}

impl AsRef<[i32]> for Values {
    fn as_ref(&self) -> &[i32] {
        &self.values[..self.len]
    }
}

/// What a client asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "no heap, and one exists at a time"
)]
pub enum Request {
    /// See [`ABOUT`].
    About,
    /// See [`RUN`].
    Run(Values),
}

impl Request {
    /// `None` if it is no request of this protocol.
    #[must_use]
    pub fn read(m: &Message) -> Option<Request> {
        if m.caps().next().is_some() {
            return None;
        }
        match (m.label(), m.words()) {
            (ABOUT, []) => Some(Request::About),
            (RUN, words) => Values::read(words).map(Request::Run),
            _ => None,
        }
    }

    /// The message.
    #[must_use]
    pub fn write(&self) -> Message {
        match self {
            Request::About => message(ABOUT, &[]),
            Request::Run(input) => input.write(RUN),
        }
    }
}

/// What a client has to know of a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct About {
    /// Its name.
    pub digest: [u8; 32],
    /// How many values it takes.
    pub inputs: usize,
    /// How many it gives.
    pub outputs: usize,
    /// The least value it takes.
    pub min: i32,
    /// The greatest.
    pub max: i32,
}

/// Why a request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// It is no request of this protocol.
    BadRequest,
    /// The badge is no model's.
    NoModel,
    /// The model was refused when it was loaded. The log says why.
    Unusable,
    /// Not as many values as the model takes.
    InputLength,
    /// A value the model does not take.
    InputRange,
    /// It took longer than it may.
    TimeLimit,
    /// There was no memory for the run.
    NoMemory,
    /// The run failed, which the plan rules out.
    Failed,
}

impl Refusal {
    /// All of them. Each one's code is its place here, from 1.
    pub const ALL: [Refusal; 8] = [
        Refusal::BadRequest,
        Refusal::NoModel,
        Refusal::Unusable,
        Refusal::InputLength,
        Refusal::InputRange,
        Refusal::TimeLimit,
        Refusal::NoMemory,
        Refusal::Failed,
    ];
}

/// What the service answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "no heap, and one exists at a time"
)]
pub enum Reply {
    /// What the model is.
    About(About),
    /// What it computed.
    Output(Values),
    /// It was not done.
    Refused(Refusal),
}

impl Reply {
    /// `None` if it is no reply of this protocol.
    #[must_use]
    pub fn read(m: &Message) -> Option<Reply> {
        match (m.label(), m.words()) {
            (IS, &[a, b, c, d, inputs, outputs, min, max]) => {
                let mut digest = [0; 32];
                for (to, word) in digest.as_chunks_mut::<8>().0.iter_mut().zip([a, b, c, d]) {
                    *to = word.to_le_bytes();
                }
                Some(Reply::About(About {
                    digest,
                    inputs: usize::try_from(inputs).ok()?,
                    outputs: usize::try_from(outputs).ok()?,
                    min: i32::try_from(min.cast_signed()).ok()?,
                    max: i32::try_from(max.cast_signed()).ok()?,
                }))
            }
            (OUTPUT, words) => Values::read(words).map(Reply::Output),
            (REFUSED, &[code]) => {
                let place = usize::try_from(code).ok()?.checked_sub(1)?;
                Refusal::ALL.get(place).copied().map(Reply::Refused)
            }
            _ => None,
        }
    }

    /// The message.
    #[must_use]
    pub fn write(&self) -> Message {
        match self {
            Reply::About(is) => {
                let mut words = [0; 8];
                for (to, from) in words.iter_mut().zip(is.digest.as_chunks::<8>().0) {
                    *to = u64::from_le_bytes(*from);
                }
                words[4] = is.inputs as u64;
                words[5] = is.outputs as u64;
                words[6] = i64::from(is.min).cast_unsigned();
                words[7] = i64::from(is.max).cast_unsigned();
                message(IS, &words)
            }
            Reply::Output(values) => values.write(OUTPUT),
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
        // The longest are `Values`, which fit by `MAX_VALUES`.
        Err(_) => unreachable!("every message of this protocol fits"),
    }
}
