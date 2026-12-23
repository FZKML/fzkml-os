//! Logging through the `KernelLog` capability, if there is one. A service that
//! was not given it cannot log (KOS-309: not ambient output).

use core::fmt::{self, Write};

use fzkml_abi::MAX_LOG_RECORD;

use crate::{Slot, sys};

/// Where a service's log goes.
#[derive(Debug)]
pub struct Log(Option<Slot>);

impl Log {
    /// A log through this capability, or nowhere.
    #[must_use]
    pub const fn new(slot: Option<Slot>) -> Log {
        Log(slot)
    }

    /// Write one record: `log.record(format_args!("ready"))`. It is cut at
    /// [`MAX_LOG_RECORD`] bytes. Failures are ignored, as there is nowhere to
    /// report them.
    pub fn record(&self, message: fmt::Arguments<'_>) {
        if let Some(slot) = self.0 {
            let mut r = Record::default();
            // It takes everything.
            let _ = r.write_fmt(message);
            let _ = sys::log_write(slot, r.bytes());
        }
    }
}

/// A record being written, without a heap. What does not fit is dropped, at a
/// character boundary.
#[derive(Debug)]
struct Record {
    buf: [u8; MAX_LOG_RECORD],
    len: usize,
    full: bool,
}

impl Default for Record {
    fn default() -> Self {
        Record {
            buf: [0; MAX_LOG_RECORD],
            len: 0,
            full: false,
        }
    }
}

impl Record {
    fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl Write for Record {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.full {
            return Ok(());
        }
        let take = s.floor_char_boundary(self.buf.len() - self.len);
        self.buf[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
        self.len += take;
        self.full = take < s.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_cut_at_a_character() {
        let mut r = Record::default();
        for _ in 0..MAX_LOG_RECORD - 1 {
            r.write_str("a").unwrap();
        }
        r.write_str("é").unwrap();
        r.write_str("b").unwrap();
        assert_eq!(r.bytes(), [b'a'; MAX_LOG_RECORD - 1]);
    }
}
