//! The BootInfo encoder the loaders use (ADR 0003, "Consequences": one
//! encoder and one validator, both here).

use zerocopy::IntoBytes;
use zerocopy::little_endian::U32;

use crate::{
    BootInfoError, BootInfoV1, HEADER_SIZE, MAGIC, MAX_TOTAL_SIZE, MEMORY_MAP_ENTRY_SIZE,
    MemoryMapEntry, VERSION, parse,
};

/// What a loader knows; [`BootInfoParts::encode`] decides the layout.
///
/// The encoder owns these header fields and overwrites whatever `header`
/// holds in them: `magic`, `version`, `header_size`, `total_size`,
/// `memory_map_off`, `memory_map_count`, `memory_map_entry_size`, and the
/// offset and length of each string. Everything else is copied.
#[derive(Clone, Copy, Debug)]
pub struct BootInfoParts<'a> {
    /// Every other header field.
    pub header: BootInfoV1,
    /// The memory map, already canonical (sorted, merged, no overlaps).
    pub memory_map: &'a [MemoryMapEntry],
    /// Loader name and version. Must not be empty.
    pub loader_name: &'a str,
    /// Firmware vendor; empty on BIOS.
    pub firmware_vendor: &'a str,
    /// Kernel command line; may be empty.
    pub cmdline: &'a str,
}

/// Why [`BootInfoParts::encode`] produced nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    /// The output buffer is smaller than [`BootInfoParts::encoded_len`].
    BufferTooSmall,
    /// The encoding would exceed 65536 bytes.
    TooLarge,
    /// The encoding is well formed but the validator rejects it; the
    /// buffer holds the rejected bytes, for diagnostics.
    Invalid(BootInfoError),
}

impl BootInfoParts<'_> {
    /// The encoding's `total_size`: the header, the map at offset 320, then
    /// loader name, firmware vendor and command line back to back, padded
    /// with zeros to a multiple of 8. `None` past 65536 bytes.
    pub fn encoded_len(&self) -> Option<usize> {
        let len = (HEADER_SIZE as usize)
            .checked_add(
                self.memory_map
                    .len()
                    .checked_mul(MEMORY_MAP_ENTRY_SIZE as usize)?,
            )?
            .checked_add(self.loader_name.len())?
            .checked_add(self.firmware_vendor.len())?
            .checked_add(self.cmdline.len())?
            .next_multiple_of(8);
        (len <= MAX_TOTAL_SIZE as usize).then_some(len)
    }

    /// Write the encoding to the start of `out`, check it with [`parse`], and
    /// return its length. Bytes of `out` past that length are untouched.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        let total = self.encoded_len().ok_or(EncodeError::TooLarge)?;
        let out = out.get_mut(..total).ok_or(EncodeError::BufferTooSmall)?;
        out.fill(0);

        let mut h = self.header;
        h.magic = MAGIC;
        h.version = U32::new(VERSION);
        h.header_size = U32::new(HEADER_SIZE);
        h.total_size = U32::new(total as u32);
        h.memory_map_off = U32::new(HEADER_SIZE);
        h.memory_map_count = U32::new(self.memory_map.len() as u32);
        h.memory_map_entry_size = U32::new(MEMORY_MAP_ENTRY_SIZE);

        let mut at = HEADER_SIZE as usize;
        let map = self.memory_map.as_bytes();
        out[at..at + map.len()].copy_from_slice(map);
        at += map.len();
        let mut place = |s: &str, off: &mut U32, len: &mut U32| {
            if s.is_empty() {
                (*off, *len) = (U32::ZERO, U32::ZERO);
            } else {
                (*off, *len) = (U32::new(at as u32), U32::new(s.len() as u32));
                out[at..at + s.len()].copy_from_slice(s.as_bytes());
                at += s.len();
            }
        };
        place(
            self.loader_name,
            &mut h.loader_name_off,
            &mut h.loader_name_len,
        );
        place(
            self.firmware_vendor,
            &mut h.firmware_vendor_off,
            &mut h.firmware_vendor_len,
        );
        place(self.cmdline, &mut h.cmdline_off, &mut h.cmdline_len);
        out[..HEADER_SIZE as usize].copy_from_slice(h.as_bytes());

        match parse(out) {
            Ok(_) => Ok(total),
            Err(e) => Err(EncodeError::Invalid(e)),
        }
    }
}
