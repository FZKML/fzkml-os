//! The kernel's log (ADR 0008, "Kernel log and console"): the last [`SIZE`]
//! bytes of what the kernel printed, and how a program's record looks in it.
//!
//! The log is lines of text. A position in it, a *cursor*, counts the bytes
//! since boot, so it stays valid while older lines are overwritten.
//!
//! `no_std`, no `alloc` and no `unsafe` code.
#![cfg_attr(not(test), no_std)]

use core::fmt::{self, Write as _};

/// How much is kept (ADR 0008, A14).
pub const SIZE: usize = 64 << 10;
/// What every line written by a program starts with, and no line of the
/// kernel's own.
pub const USER_PREFIX: &str = "user: ";

/// The cursor is past the end of the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PastEnd;

/// The last `N` bytes of the log.
#[derive(Debug)]
pub struct Ring<const N: usize = SIZE> {
    bytes: [u8; N],
    /// The cursor behind the last byte.
    end: u64,
}

impl<const N: usize> Ring<N> {
    /// An empty log.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            bytes: [0; N],
            end: 0,
        }
    }

    /// The cursor behind the last byte.
    #[must_use]
    pub const fn end(&self) -> u64 {
        self.end
    }

    fn at(&self, cursor: u64) -> u8 {
        self.bytes[(cursor % N as u64) as usize]
    }

    /// Copy what is at `cursor` into `out`, as much as there is and fits.
    /// Returns how much that was, and the cursor behind it. If what was at
    /// `cursor` is overwritten, it goes on at the first whole line that is
    /// left; then the new cursor is further on than the count says.
    pub fn read(&self, cursor: u64, out: &mut [u8]) -> Result<(usize, u64), PastEnd> {
        if cursor > self.end {
            return Err(PastEnd);
        }
        let oldest = self.end.saturating_sub(N as u64);
        let start = if cursor < oldest {
            (oldest..self.end)
                .find(|&c| self.at(c) == b'\n')
                .map_or(self.end, |c| c + 1)
        } else {
            cursor
        };
        let mut next = start;
        for b in out.iter_mut() {
            if next == self.end {
                break;
            }
            *b = self.at(next);
            next += 1;
        }
        Ok(((next - start) as usize, next))
    }
}

impl<const N: usize> Default for Ring<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> fmt::Write for Ring<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for &b in s.as_bytes() {
            self.bytes[(self.end % N as u64) as usize] = b;
            self.end += 1;
        }
        Ok(())
    }
}

/// A program's record, as one line without its end. Printable ASCII stays as
/// it is; a backslash becomes `\\`, and every other byte `\x` and two hex
/// digits. So a record cannot start a line of its own or send a terminal
/// anything but text.
#[derive(Clone, Copy, Debug)]
pub struct User<'a>(pub &'a [u8]);

impl fmt::Display for User<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(USER_PREFIX)?;
        for &b in self.0 {
            match b {
                b'\\' => f.write_str("\\\\")?,
                b' '..=b'~' => f.write_char(char::from(b))?,
                _ => write!(f, "\\x{b:02x}")?,
            }
        }
        Ok(())
    }
}
