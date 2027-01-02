//! A bounded reader for the initramfs: an uncompressed cpio archive in the
//! "newc" format (KOS-308).
//!
//! `fzkml-mkimage` writes the archive, the kernel takes `init` from it, and
//! `init` everything else (ADR 0008). This accepts only what `fzkml-mkimage`
//! writes: regular files with plain relative names, each once. Everything is
//! checked by [`parse`]; reading the files afterwards cannot fail.
//!
//! `no_std`, no `alloc`, no `unsafe` code and no dependencies.
//!
//! # Format
//!
//! Each file is a header of 110 bytes (`070701` and 13 fields of 8 hex
//! digits), its name with a NUL, and its bytes. The header with the name, and
//! the bytes, are each padded with zeros to a multiple of 4 from the start of
//! the archive. A file named `TRAILER!!!` ends it. Only zeros may follow.
#![no_std]

#[doc(hidden)]
pub mod fuzz;

/// The size of a header.
pub const HEADER: usize = 110;
/// The name of the entry that ends an archive.
pub const TRAILER: &str = "TRAILER!!!";
/// Most files.
pub const MAX_FILES: usize = 256;
/// Longest name, in bytes.
pub const MAX_NAME: usize = 255;
/// Mode bits: a regular file.
const REGULAR: u32 = 0o100_000;

/// Why an archive was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum CpioError {
    /// A header, a name or a file goes past the end, or there is no trailer.
    Truncated = 1,
    /// A header does not start with `070701`.
    BadMagic = 2,
    /// A field is not 8 hex digits, or the checksum, which this format does
    /// not use, is not 0.
    BadField = 3,
    /// A name is empty, longer than [`MAX_NAME`], not terminated, or has
    /// anything but printable ASCII; starts or ends with `/`; or has an empty
    /// part, `.` or `..`.
    BadName = 4,
    /// Not a regular file with one link.
    BadType = 5,
    /// Padding, or what follows the trailer, is not zero.
    BadPadding = 6,
    /// More than [`MAX_FILES`].
    TooManyFiles = 7,
    /// Two files have the same name.
    DuplicateName = 8,
    /// The trailer has contents.
    BadTrailer = 9,
}

impl CpioError {
    /// Every error, in code order.
    pub const ALL: [CpioError; 9] = [
        CpioError::Truncated,
        CpioError::BadMagic,
        CpioError::BadField,
        CpioError::BadName,
        CpioError::BadType,
        CpioError::BadPadding,
        CpioError::TooManyFiles,
        CpioError::DuplicateName,
        CpioError::BadTrailer,
    ];

    /// Its name, as in this enum.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            CpioError::Truncated => "Truncated",
            CpioError::BadMagic => "BadMagic",
            CpioError::BadField => "BadField",
            CpioError::BadName => "BadName",
            CpioError::BadType => "BadType",
            CpioError::BadPadding => "BadPadding",
            CpioError::TooManyFiles => "TooManyFiles",
            CpioError::DuplicateName => "DuplicateName",
            CpioError::BadTrailer => "BadTrailer",
        }
    }
}

impl core::fmt::Display for CpioError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name())
    }
}

impl core::error::Error for CpioError {}

/// A file in an archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct File<'a> {
    /// Its path, such as `init` or `services/echo`.
    pub name: &'a str,
    /// Its contents.
    pub data: &'a [u8],
}

/// An archive that passed every check.
#[derive(Clone, Copy, Debug)]
pub struct Archive<'a> {
    bytes: &'a [u8],
}

impl<'a> Archive<'a> {
    /// The files, in the archive's order.
    pub fn files(&self) -> Files<'a> {
        Files {
            bytes: self.bytes,
            at: 0,
        }
    }

    /// The file with this name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<File<'a>> {
        self.files().find(|f| f.name == name)
    }
}

/// The files of an [`Archive`].
#[derive(Clone, Debug)]
pub struct Files<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Iterator for Files<'a> {
    type Item = File<'a>;

    fn next(&mut self) -> Option<File<'a>> {
        // `parse` found every entry good.
        let (file, next) = entry(self.bytes, self.at).ok()?;
        self.at = next;
        file
    }
}

/// Check an archive.
///
/// # Errors
///
/// The first problem found, reading from the start.
pub fn parse(bytes: &[u8]) -> Result<Archive<'_>, CpioError> {
    let archive = Archive { bytes };
    let mut at = 0;
    let mut count = 0;
    loop {
        let (file, next) = entry(bytes, at)?;
        at = next;
        let Some(file) = file else { break };
        if count == MAX_FILES {
            return Err(CpioError::TooManyFiles);
        }
        if archive.files().take(count).any(|f| f.name == file.name) {
            return Err(CpioError::DuplicateName);
        }
        count += 1;
    }
    if bytes[at..].iter().any(|b| *b != 0) {
        return Err(CpioError::BadPadding);
    }
    Ok(archive)
}

/// The entry at `at`, `None` for the trailer, and where the next one starts.
fn entry(bytes: &[u8], at: usize) -> Result<(Option<File<'_>>, usize), CpioError> {
    let header = slice(bytes, at, HEADER)?;
    if !header.starts_with(b"070701") {
        return Err(CpioError::BadMagic);
    }
    let mut fields = [0; 13];
    for (field, digits) in fields.iter_mut().zip(header[6..].as_chunks::<8>().0) {
        *field = hex(digits)?;
    }
    // Inode, mode, user, group, links, time, size, four device numbers, the
    // size of the name, checksum.
    let [_, mode, _, _, links, _, size, _, _, _, _, name_size, check] = fields;
    if check != 0 {
        return Err(CpioError::BadField);
    }
    let name_size = name_size as usize;
    if !(2..=MAX_NAME + 1).contains(&name_size) {
        return Err(CpioError::BadName);
    }
    let name = slice(bytes, at + HEADER, name_size)?;
    let (Some(0), Ok(name)) = (name.last(), core::str::from_utf8(&name[..name_size - 1])) else {
        return Err(CpioError::BadName);
    };
    let start = pad(bytes, at + HEADER + name_size)?;
    if name == TRAILER {
        return if size == 0 {
            Ok((None, start))
        } else {
            Err(CpioError::BadTrailer)
        };
    }
    let plain = |part: &str| !matches!(part, "" | "." | "..");
    if !name.bytes().all(|b| b.is_ascii_graphic()) || !name.split('/').all(plain) {
        return Err(CpioError::BadName);
    }
    if mode & !0o7777 != REGULAR || links != 1 {
        return Err(CpioError::BadType);
    }
    let data = slice(bytes, start, size as usize)?;
    let next = pad(bytes, start + data.len())?;
    Ok((Some(File { name, data }), next))
}

fn slice(bytes: &[u8], at: usize, len: usize) -> Result<&[u8], CpioError> {
    let end = at.checked_add(len).ok_or(CpioError::Truncated)?;
    bytes.get(at..end).ok_or(CpioError::Truncated)
}

/// The next multiple of 4 from `at`, over zeros.
fn pad(bytes: &[u8], at: usize) -> Result<usize, CpioError> {
    let len = at.next_multiple_of(4) - at;
    if slice(bytes, at, len)?.iter().any(|b| *b != 0) {
        return Err(CpioError::BadPadding);
    }
    Ok(at + len)
}

fn hex(digits: &[u8; 8]) -> Result<u32, CpioError> {
    digits.iter().try_fold(0, |n, d| {
        let d = char::from(*d).to_digit(16).ok_or(CpioError::BadField)?;
        Ok(n << 4 | d)
    })
}
