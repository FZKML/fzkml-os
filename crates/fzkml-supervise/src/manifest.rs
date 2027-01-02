//! The service manifest: which services there are, and all that each may do.
//!
//! It is a text file in the initramfs, so whoever makes the image writes it.
//! One statement a line, words separated by single spaces; empty lines and
//! lines that start with `#` mean nothing. For example:
//!
//! ```text
//! fzkml-services 1
//! endpoint answers
//!
//! service echo
//! file bin/echo
//! memory 1M
//! slots 32
//! restart on-failure 3
//! grant 16 answers receive
//!
//! service client
//! file bin/client
//! memory 512K
//! slots 32
//! restart never
//! grant 4 log write
//! grant 16 answers send badge 7
//! args verbose
//!
//! main client
//! ```
//!
//! - First the version, then the objects services share, then the services. An
//!   object is an `endpoint`, a `notification`, or a `region`: read-only memory
//!   with the contents of a file, as in `region inputs etc/inputs.cpio`.
//!   `init` creates the objects and keeps them, so they outlive a service that
//!   is started again, and its clients keep their capabilities.
//! - A service has these lines, in this order: `file`, `memory` (its quota, for
//!   everything it is and uses), `slots` (its capability table), `restart`,
//!   any `grant`s by ascending slot, and `args` if it has any.
//! - **A service holds what its grants list and nothing else.** In v0 that can
//!   be a shared object; `log`, the kernel's log; or the service's own
//!   `process` or `space`. Nobody can be given a right to pass a grant on, with
//!   the one exception below, or a device. A region can only be read, by everyone it is granted to.
//! - A service that lends memory to its clients (ADR 0008) needs `grant 1
//!   process create`, `grant 2 space control` and `grant` on its endpoint. With
//!   the first it can create anything in its own quota, also processes, none of
//!   which can hold more than it does. With the last it can hand to its clients
//!   what it created, and nothing the manifest gave it, unless it moves that
//!   away from itself.
//! - `copy` is only for an unbadged endpoint the service has `receive` on. With
//!   it, a service makes badged capabilities to itself, such as the handles of
//!   `vfs` (KOS-407). What it passes on that way leads to nobody but itself.
//! - `main`, if there is one, is last: when that service has ended for good,
//!   `init` stops the others and ends with its status, or with 1 if it did not
//!   end itself.
//!
//! What is not exactly this is refused, with the line, and nothing is started.

use alloc::vec::Vec;
use core::fmt;

use fzkml_abi::{MAX_ARGS, ObjectType, Right, slot};

use crate::policy::Restart;

/// The names that are no shared object's.
const OWN: [&str; 3] = ["log", "process", "space"];

/// The first line.
pub const VERSION: &str = "fzkml-services 1";
/// Most services.
pub const MAX_SERVICES: usize = 32;
/// Most shared objects.
pub const MAX_OBJECTS: usize = 32;
/// Most capabilities of one service.
pub const MAX_GRANTS: usize = 32;
/// Longest name of a service or an object.
pub const MAX_NAME: usize = 32;
/// Longest manifest.
pub const MAX_SIZE: usize = 64 << 10;
/// Most a service may be given.
pub const MAX_MEMORY: u64 = 1 << 40;
/// Largest capability table, as for `init`.
pub const MAX_SLOTS: u32 = 1024;

/// An object services share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Object<'a> {
    /// What the manifest calls it.
    pub name: &'a str,
    /// `Endpoint`, `Notification` or `MemoryRegion`.
    pub kind: ObjectType,
    /// For a region: the file in the initramfs with its contents. Else empty.
    pub file: &'a str,
}

/// What a grant is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The object with this index.
    Object(usize),
    /// The kernel's log.
    Log,
    /// The service's own process, to create objects in.
    Process,
    /// The service's own address space, to map memory in.
    Space,
}

/// A capability a service is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grant {
    /// The slot it has it in.
    pub slot: u32,
    /// What it is of.
    pub source: Source,
    /// The bits of [`Right`].
    pub rights: u32,
    /// What receivers see of whoever uses it. 0 is none.
    pub badge: u64,
}

/// A service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service<'a> {
    /// What the manifest calls it.
    pub name: &'a str,
    /// Its ELF file in the initramfs.
    pub file: &'a str,
    /// Its quota in bytes.
    pub memory: u64,
    /// The size of its capability table.
    pub slots: u32,
    /// Whether it is started again.
    pub restart: Restart,
    /// All it holds, by ascending slot.
    pub grants: Vec<Grant>,
    /// Its arguments.
    pub args: &'a str,
}

/// A manifest that keeps the rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest<'a> {
    /// What services share.
    pub objects: Vec<Object<'a>>,
    /// At least one, in the order in which they are started.
    pub services: Vec<Service<'a>>,
    /// The index of the one that ends everything.
    pub main: Option<usize>,
}

/// What is wrong with a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Longer than [`MAX_SIZE`].
    TooLong,
    /// Something other than printable ASCII.
    NotText,
    /// Not the [`VERSION`] line.
    Version,
    /// Not a statement that can come here.
    Unexpected,
    /// The wrong number of words, or spaces where none belong.
    Form,
    /// Not a name: lower-case letters, digits and `-`, at most [`MAX_NAME`].
    Name,
    /// The name is taken.
    Duplicate,
    /// No such object, or no such service.
    Unknown,
    /// Not a plain decimal number, or out of range.
    Number,
    /// Not a right of this object, or one twice.
    Rights,
    /// Not a slot of this service that can be given, or not above the last.
    Slot,
    /// More than there can be.
    TooMany,
    /// The last service is not complete, or there is none.
    Incomplete,
}

/// Why a manifest was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ManifestError {
    /// The line, from 1.
    pub line: usize,
    /// What is wrong with it.
    pub problem: Problem,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {:?}", self.line, self.problem)
    }
}

impl core::error::Error for ManifestError {}

/// The statements of a service that come once, in order.
const HEAD: [&str; 4] = ["file", "memory", "slots", "restart"];

/// Read a manifest.
pub fn parse(bytes: &[u8]) -> Result<Manifest<'_>, ManifestError> {
    let whole = |problem| ManifestError { line: 1, problem };
    if bytes.len() > MAX_SIZE {
        return Err(whole(Problem::TooLong));
    }
    let text = core::str::from_utf8(bytes).map_err(|_| whole(Problem::NotText))?;
    let mut p = Parser {
        out: Manifest {
            objects: Vec::new(),
            services: Vec::new(),
            main: None,
        },
        head: HEAD.len(),
        args: false,
    };
    let mut versioned = false;
    let mut last = 1;
    for (i, line) in text.lines().enumerate() {
        last = i + 1;
        let at = |problem| ManifestError {
            line: last,
            problem,
        };
        if !line.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) {
            return Err(at(Problem::NotText));
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if versioned {
            p.line(line).map_err(at)?;
        } else if line == VERSION {
            versioned = true;
        } else {
            return Err(at(Problem::Version));
        }
    }
    let end = |problem| ManifestError {
        line: last,
        problem,
    };
    if !versioned {
        return Err(end(Problem::Version));
    }
    if p.head < HEAD.len() || p.out.services.is_empty() {
        return Err(end(Problem::Incomplete));
    }
    Ok(p.out)
}

struct Parser<'a> {
    out: Manifest<'a>,
    /// How many lines of [`HEAD`] the last service has.
    head: usize,
    /// Whether it has its arguments, which come last.
    args: bool,
}

impl<'a> Parser<'a> {
    fn line(&mut self, line: &'a str) -> Result<(), Problem> {
        let (word, rest) = line.split_once(' ').ok_or(Problem::Form)?;
        if self.out.main.is_some() {
            return Err(Problem::Unexpected);
        }
        if self.head < HEAD.len() {
            if word != HEAD[self.head] {
                return Err(Problem::Unexpected);
            }
            self.head(rest)?;
            self.head += 1;
            return Ok(());
        }
        match word {
            "endpoint" => self.object(rest, ObjectType::Endpoint, ""),
            "notification" => self.object(rest, ObjectType::Notification, ""),
            "region" => {
                let (name, file) = rest.split_once(' ').ok_or(Problem::Form)?;
                self.object(name, ObjectType::MemoryRegion, path(file)?)
            }
            "service" => self.service(rest),
            "grant" => self.grant(rest),
            "args" => self.args(rest),
            "main" => {
                let main = self.out.services.iter().position(|s| s.name == rest);
                self.out.main = Some(main.ok_or(Problem::Unknown)?);
                Ok(())
            }
            _ => Err(Problem::Unexpected),
        }
    }

    fn object(&mut self, text: &'a str, kind: ObjectType, file: &'a str) -> Result<(), Problem> {
        if !self.out.services.is_empty() {
            return Err(Problem::Unexpected);
        }
        let name = name(text)?;
        // A grant could not tell it from the log.
        if OWN.contains(&name) || self.out.objects.iter().any(|o| o.name == name) {
            return Err(Problem::Duplicate);
        }
        if self.out.objects.len() == MAX_OBJECTS {
            return Err(Problem::TooMany);
        }
        self.out.objects.push(Object { name, kind, file });
        Ok(())
    }

    fn service(&mut self, text: &'a str) -> Result<(), Problem> {
        let name = name(text)?;
        if self.out.services.iter().any(|s| s.name == name) {
            return Err(Problem::Duplicate);
        }
        if self.out.services.len() == MAX_SERVICES {
            return Err(Problem::TooMany);
        }
        self.out.services.push(Service {
            name,
            file: "",
            memory: 0,
            slots: 0,
            restart: Restart::Never,
            grants: Vec::new(),
            args: "",
        });
        (self.head, self.args) = (0, false);
        Ok(())
    }

    /// The next line of [`HEAD`].
    fn head(&mut self, text: &'a str) -> Result<(), Problem> {
        let s = self.out.services.last_mut().ok_or(Problem::Unexpected)?;
        match HEAD[self.head] {
            "file" => s.file = path(text)?,
            "memory" => {
                let (digits, unit) = match text.strip_suffix('K') {
                    Some(digits) => (digits, 1 << 10),
                    None => (text.strip_suffix('M').ok_or(Problem::Number)?, 1 << 20),
                };
                s.memory = number(digits, 1, MAX_MEMORY / unit)? * unit;
            }
            "slots" => {
                let least = u64::from(slot::FIRST_DESCRIBED);
                s.slots = number(text, least, MAX_SLOTS.into())? as u32;
            }
            _ => {
                s.restart = match text.split_once(' ') {
                    None if text == "never" => Restart::Never,
                    Some(("on-failure", times)) => {
                        Restart::OnFailure(number(times, 1, u32::MAX.into())? as u32)
                    }
                    _ => return Err(Problem::Form),
                }
            }
        }
        Ok(())
    }

    /// `<slot> <object> <right>... [badge <number>]`
    fn grant(&mut self, text: &'a str) -> Result<(), Problem> {
        let objects = &self.out.objects;
        let s = self.out.services.last_mut().ok_or(Problem::Unexpected)?;
        if self.args {
            return Err(Problem::Unexpected);
        }
        let (text, badge) = match text.split_once(" badge ") {
            Some((text, badge)) => (text, number(badge, 1, u64::MAX)?),
            None => (text, 0),
        };
        let mut words = text.split(' ');
        let (Some(at), Some(name)) = (words.next(), words.next()) else {
            return Err(Problem::Form);
        };
        let at = number(at, 0, u32::MAX.into())? as u32;
        let (source, allowed): (_, &[Right]) = match name {
            "log" => (Source::Log, &[Right::Read, Right::Write]),
            "process" => (Source::Process, &[Right::Create]),
            "space" => (Source::Space, &[Right::Control]),
            _ => {
                let i = objects.iter().position(|o| o.name == name);
                let i = i.ok_or(Problem::Unknown)?;
                let allowed: &[Right] = match objects[i].kind {
                    ObjectType::Endpoint => {
                        &[Right::Send, Right::Receive, Right::Grant, Right::Copy]
                    }
                    ObjectType::MemoryRegion => &[Right::Read],
                    _ => &[Right::Send, Right::Receive],
                };
                (Source::Object(i), allowed)
            }
        };
        // Slots below the first free one have a meaning (ADR 0008).
        let placed = match source {
            Source::Log => at == slot::LOG,
            Source::Process => at == slot::PROCESS,
            Source::Space => at == slot::ADDRESS_SPACE,
            Source::Object(_) => at >= slot::FIRST_DESCRIBED && at < s.slots,
        };
        if !placed || s.grants.last().is_some_and(|g| g.slot >= at) {
            return Err(Problem::Slot);
        }
        // Only what sends or signals has one.
        let badged = match source {
            Source::Log | Source::Process | Source::Space => false,
            Source::Object(i) => objects[i].kind != ObjectType::MemoryRegion,
        };
        if !badged && badge != 0 {
            return Err(Problem::Form);
        }
        let mut rights = 0;
        for word in words {
            let right = allowed.iter().find(|&&r| right_name(r) == word);
            let bit = right.ok_or(Problem::Rights)?.bit();
            if rights & bit != 0 {
                return Err(Problem::Rights);
            }
            rights |= bit;
        }
        // To copy anything else would be to pass on what others gave.
        let own = rights & Right::Receive.bit() != 0 && badge == 0;
        if rights == 0 || rights & Right::Copy.bit() != 0 && !own {
            return Err(Problem::Rights);
        }
        if s.grants.len() == MAX_GRANTS {
            return Err(Problem::TooMany);
        }
        s.grants.push(Grant {
            slot: at,
            source,
            rights,
            badge,
        });
        Ok(())
    }

    fn args(&mut self, text: &'a str) -> Result<(), Problem> {
        let s = self.out.services.last_mut().ok_or(Problem::Unexpected)?;
        if self.args {
            return Err(Problem::Unexpected);
        }
        if text.is_empty() || text.len() > MAX_ARGS {
            return Err(Problem::Form);
        }
        s.args = text;
        self.args = true;
        Ok(())
    }
}

fn right_name(right: Right) -> &'static str {
    match right {
        Right::Read => "read",
        Right::Write => "write",
        Right::Send => "send",
        Right::Receive => "receive",
        Right::Grant => "grant",
        Right::Copy => "copy",
        Right::Control => "control",
        Right::Create => "create",
        // Never allowed above.
        Right::Execute => "",
    }
}

fn name(text: &str) -> Result<&str, Problem> {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    if text.is_empty() || text.len() > MAX_NAME || !text.bytes().all(plain) {
        return Err(Problem::Name);
    }
    Ok(text)
}

/// The name of a file in the initramfs.
fn path(text: &str) -> Result<&str, Problem> {
    if text.is_empty() || text.contains(' ') {
        return Err(Problem::Form);
    }
    Ok(text)
}

/// A decimal number, written in the one way there is.
fn number(text: &str, least: u64, most: u64) -> Result<u64, Problem> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits || (text.len() > 1 && text.starts_with('0')) {
        return Err(Problem::Number);
    }
    let n = text.parse().map_err(|_| Problem::Number)?;
    if n < least || n > most {
        return Err(Problem::Number);
    }
    Ok(n)
}
