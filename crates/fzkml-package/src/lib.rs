//! `.fzpkg`, version 1: software that is not part of the system image, as one file
//! (KOS-708, after ADR 0014, which is proposed and not accepted). [`read`] reads
//! one, [`decide`] says whether it may be installed. **Nothing uses this yet:** there
//! is no package manager and nothing to store a package in.
//!
//! # The file
//!
//! | Bytes | What |
//! |---|---|
//! | 8 | `FZPKG001` |
//! | 4 | Length of the manifest, little-endian, at most [`MAX_MANIFEST`] |
//! | 4 | 0 |
//! | 8 | Length of the contents, little-endian |
//! | | The manifest |
//! | | The contents: an archive as `fzkml-cpio` reads it |
//! | 32 | Which key signed it |
//! | 64 | The signature, over [`SIGNATURE_LABEL`] and the SHA-256 of the manifest |
//!
//! The manifest names the contents by their SHA-256, so the signature covers them.
//!
//! # The manifest
//!
//! ```text
//! fzkml-package 1
//! name receipt-watch
//! version 3
//! arch x86_64
//! needs verify-tools 2
//! contents 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08
//! uses verifyd
//! fzkml-services 1
//! endpoint verifyd
//! service watch
//! file bin/watch
//! memory 1M
//! slots 32
//! restart on-failure 3
//! grant 4 log write
//! grant 16 verifyd send
//! ```
//!
//! - The lines are in this order. `needs` and `uses` come as often as they have to,
//!   each time by ascending name.
//! - `needs` is another package and its lowest version.
//! - From `fzkml-services 1` on it is a manifest as `init` reads it
//!   (`fzkml_supervise::manifest`), with its files taken from the contents. **It is
//!   also the list of what the package asks for:** a service holds what its grants
//!   list and nothing else.
//! - `uses` names the objects of the system. The others are the package's own, and
//!   nobody else can reach them.
//!
//! # What no package gets, whoever approves it
//!
//! - `receive` or `grant` on an object of the system. It could answer in the place
//!   of the service whose endpoint it is.
//! - A badge of its choice on one. A badge tells a service who calls; the package
//!   manager gives each package its own.
//! - The kernel's log to read: every service writes there.
//! - To be `main`: that ends the system.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

use fzkml_abi::{ObjectType, Right};
use fzkml_cpio::{Archive, CpioError};
use fzkml_supervise::manifest::{self, Manifest, ManifestError, Source};
use sha2::{Digest, Sha256};

#[doc(hidden)]
pub mod fuzz;

/// The first bytes of a package.
pub const MAGIC: [u8; 8] = *b"FZPKG001";
/// Bytes before the manifest.
pub const HEADER: usize = 24;
/// Bytes after the contents.
pub const TRAILER: usize = 96;
/// Longest manifest.
pub const MAX_MANIFEST: usize = 64 << 10;
/// Most `needs` lines, and most `uses` lines.
pub const MAX_LINES: usize = 32;
/// Comes before the manifest's digest in what is signed, so that no signature
/// made for something else fits.
pub const SIGNATURE_LABEL: &[u8] = b"fzkml-os package v1\0";

/// Decides whether a signature is good.
pub trait Judge {
    /// Whether the key with this ID may sign packages and `signature` is its
    /// signature over [`SIGNATURE_LABEL`] and `digest`.
    fn accepts(&self, key_id: &[u8; 32], digest: &[u8; 32], signature: &[u8; 64]) -> bool;
}

/// A package that passed every check of [`read`].
#[derive(Clone, Debug)]
pub struct Package<'a> {
    /// Its name.
    pub name: &'a str,
    /// Its version. Later ones are greater.
    pub version: u64,
    /// The key that signed it.
    pub key_id: [u8; 32],
    /// The packages it needs, with their lowest versions, by name.
    pub needs: Vec<(&'a str, u64)>,
    /// The objects of the system it uses, by name.
    pub uses: Vec<&'a str>,
    /// Its services.
    pub services: Manifest<'a>,
    /// Its files.
    pub contents: Archive<'a>,
    /// SHA-256 of the manifest: this names the package.
    pub digest: [u8; 32],
}

/// Why a file is not a package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageError {
    /// Longer than the caller allows.
    TooLarge,
    /// Not [`MAGIC`], or a byte that has to be 0 is not.
    Magic,
    /// The lengths do not add up to the file.
    Size,
    /// The signature is not accepted.
    Signature,
    /// Not exactly the lines there have to be. The line, from 1.
    Line(usize),
    /// For another architecture.
    Arch,
    /// The part `init` reads is not right. Its lines count from its own first.
    Services(ManifestError),
    /// It asks for something no package gets.
    Forbidden,
    /// It says it uses an object it does not name later, or no service is granted.
    Unused,
    /// The contents are not what the manifest names.
    Contents,
    /// The contents are not an archive.
    Archive(CpioError),
    /// A file of a service is not in the contents.
    Missing,
}

/// Read a package of at most `limit` bytes. Nothing in the manifest is looked at
/// before `judge` accepted its signature, and nothing in the contents before their
/// digest is right.
pub fn read<'a>(
    file: &'a [u8],
    limit: usize,
    judge: &dyn Judge,
) -> Result<Package<'a>, PackageError> {
    use PackageError as E;
    if file.len() > limit {
        return Err(E::TooLarge);
    }
    let (header, rest) = file.split_first_chunk::<HEADER>().ok_or(E::Size)?;
    let (body, trailer) = rest.split_last_chunk::<TRAILER>().ok_or(E::Size)?;
    let [m0, m1, m2, m3, zero @ ..] = field::<8>(header, 8);
    if header[..8] != MAGIC || zero != [0; 4] {
        return Err(E::Magic);
    }
    let length = u32::from_le_bytes([m0, m1, m2, m3]) as usize;
    let contents_length = u64::from_le_bytes(field(header, 16));
    if length > MAX_MANIFEST {
        return Err(E::Size);
    }
    let (text, contents) = body.split_at_checked(length).ok_or(E::Size)?;
    if contents.len() as u64 != contents_length {
        return Err(E::Size);
    }
    let digest: [u8; 32] = Sha256::digest(text).into();
    let key_id = field(trailer, 0);
    if !judge.accepts(&key_id, &digest, &field(trailer, 32)) {
        return Err(E::Signature);
    }

    let head = Head::read(text)?;
    let services = manifest::parse(head.services).map_err(E::Services)?;
    check_grants(&head.uses, &services)?;

    if Sha256::digest(contents)[..] != head.contents {
        return Err(E::Contents);
    }
    let contents = fzkml_cpio::parse(contents).map_err(E::Archive)?;
    let regions = services.objects.iter().map(|o| o.file);
    let mut files = regions
        .filter(|f| !f.is_empty())
        .chain(services.services.iter().map(|s| s.file));
    if files.any(|f| contents.get(f).is_none()) {
        return Err(E::Missing);
    }
    Ok(Package {
        name: head.name,
        version: head.version,
        key_id,
        needs: head.needs,
        uses: head.uses,
        services,
        contents,
        digest,
    })
}

fn field<const N: usize>(from: &[u8], at: usize) -> [u8; N] {
    let mut out = [0; N];
    out.copy_from_slice(&from[at..at + N]);
    out
}

/// The manifest up to the services.
struct Head<'a> {
    name: &'a str,
    version: u64,
    needs: Vec<(&'a str, u64)>,
    contents: [u8; 32],
    uses: Vec<&'a str>,
    services: &'a [u8],
}

impl<'a> Head<'a> {
    fn read(text: &'a [u8]) -> Result<Head<'a>, PackageError> {
        let mut lines = Lines { rest: text, at: 0 };
        let bad = |l: &Lines<'_>| PackageError::Line(l.at);
        if lines.next_line() != Some("fzkml-package 1") {
            return Err(bad(&lines));
        }
        let name = lines.word("name").filter(|n| is_name(n));
        let name = name.ok_or(bad(&lines))?;
        let version = lines.word("version").and_then(number);
        let version = version.ok_or(bad(&lines))?;
        match lines.word("arch") {
            Some("x86_64") => {}
            Some(other) if is_name(&other.replace('_', "-")) => return Err(PackageError::Arch),
            _ => return Err(bad(&lines)),
        }
        let mut needs: Vec<(&str, u64)> = Vec::new();
        let mut line = lines.next_line();
        while let Some(rest) = line.and_then(|l| l.strip_prefix("needs ")) {
            let need = rest
                .split_once(' ')
                .and_then(|(n, v)| Some((n, number(v)?)))
                // A package that needs itself could never be installed.
                .filter(|&(n, _)| is_name(n) && n != name)
                .filter(|&(n, _)| needs.last().is_none_or(|l| l.0 < n) && needs.len() < MAX_LINES);
            needs.push(need.ok_or(bad(&lines))?);
            line = lines.next_line();
        }
        let contents = line.and_then(|l| digest(l.strip_prefix("contents ")?));
        let contents = contents.ok_or(bad(&lines))?;
        let mut uses: Vec<&str> = Vec::new();
        // The services start with their version line, which their own reader checks.
        while !lines.rest.starts_with(manifest::VERSION.as_bytes()) {
            let used = lines
                .word("uses")
                .filter(|n| is_name(n) && uses.last().is_none_or(|l| l < n))
                .filter(|_| uses.len() < MAX_LINES);
            uses.push(used.ok_or(bad(&lines))?);
        }
        Ok(Head {
            name,
            version,
            needs,
            contents,
            uses,
            services: lines.rest,
        })
    }
}

/// Lines that each end with a line feed.
struct Lines<'a> {
    rest: &'a [u8],
    /// The number of the last one, from 1.
    at: usize,
}

impl<'a> Lines<'a> {
    fn next_line(&mut self) -> Option<&'a str> {
        self.at += 1;
        let end = self.rest.iter().position(|&b| b == b'\n')?;
        let line = &self.rest[..end];
        self.rest = &self.rest[end + 1..];
        core::str::from_utf8(line).ok()
    }

    /// What follows `word` and a space on the next line.
    fn word(&mut self, word: &str) -> Option<&'a str> {
        self.next_line()?.strip_prefix(word)?.strip_prefix(' ')
    }
}

/// The names `init` allows.
fn is_name(text: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    !text.is_empty() && text.len() <= manifest::MAX_NAME && text.bytes().all(plain)
}

/// Decimal, from 1, as one would write it.
fn number(text: &str) -> Option<u64> {
    let plain = !text.starts_with('0') && text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|_| plain)
}

/// 64 lower-case hex digits.
fn digest(text: &str) -> Option<[u8; 32]> {
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if pairs.len() != 32 || !rest.is_empty() {
        return None;
    }
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut out = [0; 32];
    for (o, &[a, b]) in out.iter_mut().zip(pairs) {
        *o = digit(a)? << 4 | digit(b)?;
    }
    Some(out)
}

/// What no package gets, and that `uses` says what is used.
fn check_grants(uses: &[&str], services: &Manifest<'_>) -> Result<(), PackageError> {
    if services.main.is_some() {
        return Err(PackageError::Forbidden);
    }
    let mut used: Vec<&str> = Vec::new();
    for grant in services.services.iter().flat_map(|s| &s.grants) {
        match grant.source {
            Source::Log if grant.rights != Right::Write.bit() => {
                return Err(PackageError::Forbidden);
            }
            Source::Object(i) => {
                let object = &services.objects[i];
                if !uses.contains(&object.name) {
                    continue;
                }
                if grant.rights != Right::Send.bit() || grant.badge != 0 {
                    return Err(PackageError::Forbidden);
                }
                used.push(object.name);
            }
            _ => {}
        }
    }
    if uses.iter().any(|u| !used.contains(u)) {
        return Err(PackageError::Unused);
    }
    Ok(())
}

/// A package that is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Installed<'a> {
    /// Its name.
    pub name: &'a str,
    /// Its version.
    pub version: u64,
    /// The key that signed it.
    pub key_id: [u8; 32],
}

/// An object of the system that packages may use, if an operator agrees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offered<'a> {
    /// What the system calls it.
    pub name: &'a str,
    /// What it is.
    pub kind: ObjectType,
}

/// What an operator approved for this package. All of what it asks for has to be in
/// here: a package that gets less than it asked for would fail later, and nobody
/// would know why.
#[derive(Clone, Copy, Debug, Default)]
pub struct Approved<'a> {
    /// The objects of the system it may use.
    pub uses: &'a [&'a str],
    /// The most memory its services may have together, in bytes.
    pub memory: u64,
}

/// Why a package is not installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused<'a> {
    /// The package of this name is signed by another key. A name belongs to the key
    /// that had it first; to change it, an operator removes the package.
    Key,
    /// This version or a later one is there.
    Version,
    /// It needs this package, at this version or later.
    Needs(&'a str, u64),
    /// The system has no such object for packages, or it is something else.
    NotOffered(&'a str),
    /// The operator has not approved this object.
    NotApproved(&'a str),
    /// Its services want this much memory, which is more than was approved.
    Memory(u64),
    /// Another package or the system has a service of this name.
    Service(&'a str),
}

/// Whether `package` may be installed or take the place of its earlier version.
/// `taken` are the names of all services but those of that earlier version.
///
/// Going back to the version before is not this: that one was decided on when it was
/// installed, and the package manager keeps it until the next update.
pub fn decide<'a>(
    package: &Package<'a>,
    installed: &[Installed<'_>],
    taken: &[&str],
    offered: &[Offered<'_>],
    approved: &Approved<'_>,
) -> Result<(), Refused<'a>> {
    if let Some(old) = installed.iter().find(|i| i.name == package.name) {
        if old.key_id != package.key_id {
            return Err(Refused::Key);
        }
        if old.version >= package.version {
            return Err(Refused::Version);
        }
    }
    let there = |n: &str, v| installed.iter().any(|i| i.name == n && i.version >= v);
    if let Some(&(n, v)) = package.needs.iter().find(|(n, v)| !there(n, *v)) {
        return Err(Refused::Needs(n, v));
    }
    for object in &package.services.objects {
        if !package.uses.contains(&object.name) {
            continue;
        }
        let same = |o: &Offered<'_>| o.name == object.name && o.kind == object.kind;
        if !offered.iter().any(same) {
            return Err(Refused::NotOffered(object.name));
        }
        if !approved.uses.contains(&object.name) {
            return Err(Refused::NotApproved(object.name));
        }
    }
    let services = &package.services.services;
    // 32 services of at most 2^40 bytes.
    let memory = services.iter().map(|s| s.memory).sum();
    if memory > approved.memory {
        return Err(Refused::Memory(memory));
    }
    match services.iter().find(|s| taken.contains(&s.name)) {
        Some(s) => Err(Refused::Service(s.name)),
        None => Ok(()),
    }
}
