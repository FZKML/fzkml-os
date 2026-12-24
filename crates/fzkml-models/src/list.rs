//! Which models there are: a text file, written by whoever makes the image.
//!
//! ```text
//! fzkml-models 1
//! # number, file, digest, bytes of working memory, steps, microseconds
//! model 1 boot/models/glyphs.fzmodel 6e0f… 65536 100000 50000
//! ```
//!
//! The digest is the model's name, SHA-256 of the file without its trailer. Empty
//! lines and lines that start with `#` mean nothing; anything else that is not
//! exactly this is refused, with its line.

/// The first line.
pub const VERSION: &str = "fzkml-models 1";
/// Most models.
pub const MAX_MODELS: usize = 16;

/// One model, and what a run of it may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// The badge of the capabilities to it, from 1.
    pub number: u64,
    /// Its file. Whether that is a path is for the file service to say.
    pub path: &'a str,
    /// Its name.
    pub digest: [u8; 32],
    /// Most bytes of working memory.
    pub memory: u64,
    /// Most steps.
    pub steps: u64,
    /// Longest time, in microseconds.
    pub micros: u32,
}

/// The line, from 1, that is not as it should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListError(pub usize);

/// A list that [`List::parse`] found good.
#[derive(Clone, Copy, Debug)]
pub struct List<'a>(&'a str);

impl<'a> List<'a> {
    /// Check a list. It may be in a region, and so have zeros behind it. The models
    /// are numbered in ascending order.
    pub fn parse(bytes: &'a [u8]) -> Result<List<'a>, ListError> {
        let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        let text = core::str::from_utf8(&bytes[..end]).map_err(|_| ListError(1))?;
        let mut lines = (1..).zip(text.split('\n'));
        if lines.next().map(|(_, l)| l) != Some(VERSION) {
            return Err(ListError(1));
        }
        let (mut last, mut count) = (0, 0);
        for (n, line) in lines.filter(|(_, l)| is_statement(l)) {
            count += 1;
            let entry = entry(line).filter(|e| e.number > last && count <= MAX_MODELS);
            last = entry.ok_or(ListError(n))?.number;
        }
        Ok(List(text))
    }

    /// The models, in the order of their numbers.
    pub fn entries(&self) -> impl Iterator<Item = Entry<'a>> + use<'a> {
        self.0.split('\n').skip(1).filter_map(entry)
    }
}

fn is_statement(line: &str) -> bool {
    !line.is_empty() && !line.starts_with('#')
}

fn entry(line: &str) -> Option<Entry<'_>> {
    let mut words = line.strip_prefix("model ")?.split(' ');
    let mut word = || words.next().filter(|w| !w.is_empty());
    let entry = Entry {
        number: number(word()?).filter(|&n| n > 0)?,
        path: word()?,
        digest: digest(word()?)?,
        memory: number(word()?)?,
        steps: number(word()?)?,
        micros: number(word()?)?.try_into().ok()?,
    };
    words.next().is_none().then_some(entry)
}

/// Decimal, written in the one way there is.
fn number(text: &str) -> Option<u64> {
    let good = text.bytes().all(|b| b.is_ascii_digit()) && (text == "0" || !text.starts_with('0'));
    text.parse().ok().filter(|_| good)
}

fn digest(text: &str) -> Option<[u8; 32]> {
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
        return None;
    };
    let pairs: &[[u8; 2]; 32] = pairs.try_into().ok()?;
    let mut out = [0; 32];
    for (to, &[high, low]) in out.iter_mut().zip(pairs) {
        *to = nibble(high)? << 4 | nibble(low)?;
    }
    Some(out)
}
