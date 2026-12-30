//! Who may open what: a text file, written by whoever makes the image, like the
//! service manifest.
//!
//! ```text
//! fzkml-files 1
//! # The model runtime reads its models, and one setting.
//! client 1 boot/models
//! client 1 boot/etc/model-runtime
//! ```
//!
//! A path is that file, or that directory with all below it. Nothing is granted
//! by default. Empty lines and lines that start with `#` mean nothing; anything
//! else that is not exactly this is refused, with its line.

use crate::MAX_CLIENTS;
use crate::path::Path;

/// The first line.
pub const VERSION: &str = "fzkml-files 1";
/// Most grants.
pub const MAX_GRANTS: usize = 64;

/// The line, from 1, that is not as it should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrantsError(pub usize);

/// A list of grants that [`Grants::parse`] found good.
#[derive(Clone, Copy, Debug)]
pub struct Grants<'a>(&'a str);

impl<'a> Grants<'a> {
    /// Check a list. It may be in a region, and so have zeros behind it.
    pub fn parse(bytes: &'a [u8]) -> Result<Grants<'a>, GrantsError> {
        let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        let text = core::str::from_utf8(&bytes[..end]).map_err(|_| GrantsError(1))?;
        let mut lines = (1..).zip(text.split('\n'));
        if lines.next().map(|(_, l)| l) != Some(VERSION) {
            return Err(GrantsError(1));
        }
        let mut count = 0;
        for (n, line) in lines.filter(|(_, l)| is_statement(l)) {
            count += 1;
            if count > MAX_GRANTS || grant(line).is_none() {
                return Err(GrantsError(n));
            }
        }
        Ok(Grants(text))
    }

    /// Whether this client may open this path.
    #[must_use]
    pub fn allow(&self, client: u64, path: Path<'_>) -> bool {
        self.0
            .split('\n')
            .skip(1)
            .filter_map(grant)
            .any(|(who, what)| who == client && path.below(what).is_some())
    }
}

fn is_statement(line: &str) -> bool {
    !line.is_empty() && !line.starts_with('#')
}

fn grant(line: &str) -> Option<(u64, Path<'_>)> {
    let (who, path) = line.strip_prefix("client ")?.split_once(' ')?;
    let good = who.bytes().all(|b| b.is_ascii_digit()) && !who.starts_with('0');
    let who: u64 = who.parse().ok().filter(|_| good)?;
    (who <= MAX_CLIENTS as u64).then_some(())?;
    Some((who, Path::new(path.as_bytes())?))
}
