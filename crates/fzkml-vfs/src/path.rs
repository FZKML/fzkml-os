//! Names of files.

/// Longest path, as in the initramfs.
pub const MAX_PATH: usize = 255;

/// The path of a file or directory from the root, such as `etc/services`: names
/// with one `/` between them. There is no other way to write the same path, so
/// comparing it is enough to decide who may open it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Path<'a>(&'a str);

impl<'a> Path<'a> {
    /// `None` for what is no such path: empty or too long, with an empty name,
    /// `.` or `..`, or with anything but printable ASCII without spaces and `\`.
    #[must_use]
    pub fn new(bytes: &'a [u8]) -> Option<Path<'a>> {
        let text = core::str::from_utf8(bytes).ok()?;
        let good = bytes.len() <= MAX_PATH
            && bytes.iter().all(|b| b.is_ascii_graphic() && *b != b'\\')
            && text.split('/').all(|name| !matches!(name, "" | "." | ".."));
        good.then_some(Path(text))
    }

    /// As text.
    #[must_use]
    pub fn as_str(self) -> &'a str {
        self.0
    }

    /// What is left of this path below `directory`; empty if it is the same.
    /// `None` if it is not there: `etcetera` is not in `etc`.
    #[must_use]
    pub fn below(self, directory: Path<'_>) -> Option<&'a str> {
        let rest = self.0.strip_prefix(directory.0)?;
        if rest.is_empty() {
            Some(rest)
        } else {
            rest.strip_prefix('/')
        }
    }
}
