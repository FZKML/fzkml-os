//! `.fzmodel`, version 1: a model as one file, and its bounded reader (KOS-603,
//! [ADR 0013], which is proposed and not accepted, so **the format can still
//! change**).
//!
//! The reader allocates nothing and believes nothing: every number in the file is
//! held to a limit, every byte has a meaning or is zero, and there is exactly one
//! file for a given model. [`read`] checks in this order, and the first failure
//! is the error:
//!
//! 1. the size is within the limit;
//! 2. the header is exact, and its counts are within their limits;
//! 3. the digest is the one the caller wants, if it names one;
//! 4. the signature is good, if the caller has a judge of signatures;
//! 5. each entry of both tables is in range, and the data has no gap.
//!
//! Whether the operations make sense together is for `fzkml-graph`.
//!
//! # Layout
//!
//! Everything is little-endian. The parts follow each other without a gap.
//!
//! | Part | Bytes |
//! |---|---|
//! | Header | [`HEADER`] |
//! | Tensors | [`TENSOR`] each |
//! | Operations | [`OP`] each |
//! | Data of the constants, in the tensors' order | 4 for each element |
//! | Trailer: key ID (32), signature (64) | [`TRAILER`] |
//!
//! | Header, at | Size | Field |
//! |---|---|---|
//! | 0 | 8 | `FZMODEL1` |
//! | 8 | 4 | Version, 1 |
//! | 12 | 4 | Zero |
//! | 16 | 16 | Numeric contract: `fzkos-int-1`, then zeroes |
//! | 32 | 4 | Number of tensors |
//! | 36 | 4 | Number of operations |
//! | 40 | 8 | Bytes of data |
//! | 48 | 8 | Working memory the model may use, in bytes |
//! | 56 | 4 | The tensor that is the input |
//! | 60 | 4 | The tensor that is the output |
//!
//! | Tensor, at | Size | Field |
//! |---|---|---|
//! | 0 | 1 | 0: constant, 1: input, 2: computed |
//! | 1 | 1 | Number of dimensions, 1 to 4 |
//! | 2 | 2 | Zero |
//! | 4 | 4 | Scale: a value `v` means `v / 2^scale`; at most [`MAX_SCALE`] |
//! | 8 | 16 | Dimensions, the unused ones zero |
//! | 24 | 8 | Constant: where its data starts, from the first byte of data. Else zero |
//! | 32 | 4 | Input: the least value allowed. Else zero |
//! | 36 | 4 | Input: the greatest value allowed. Else zero |
//!
//! | Operation, at | Size | Field |
//! |---|---|---|
//! | 0 | 4 | Code: 1 matrix product with bias, 2 rescale, 3 ReLU, 4 argmax |
//! | 4 | 12 | Tensors it reads, `0xFFFFFFFF` for none. Product: x, weights, bias |
//! | 16 | 4 | The tensor it writes |
//! | 20 | 4 | Rescale: how many bits, 1 to [`MAX_SCALE`]. Else zero |
//!
//! The digest is SHA-256 of everything before the trailer. The signature is over
//! [`SIGNATURE_LABEL`] and the digest.
#![no_std]
#![forbid(unsafe_code)]

use fzkml_tensor::{Packed, Shape};
use sha2::{Digest, Sha256};

#[doc(hidden)]
pub mod fuzz;

/// The first bytes.
pub const MAGIC: [u8; 8] = *b"FZMODEL1";
/// The version.
pub const VERSION: u32 = 1;
/// The numeric contract.
pub const CONTRACT: [u8; 16] = *b"fzkos-int-1\0\0\0\0\0";
/// Bytes of the header.
pub const HEADER: usize = 64;
/// Bytes of a tensor's entry.
pub const TENSOR: usize = 40;
/// Bytes of an operation's entry.
pub const OP: usize = 24;
/// Bytes of the trailer.
pub const TRAILER: usize = 96;
/// What a signature covers in front of the digest, so that no signature made for
/// something else is one of a model.
pub const SIGNATURE_LABEL: &[u8] = b"FZKML-OS-MODEL-V1\0";
/// Largest scale and shift.
pub const MAX_SCALE: u32 = 31;
/// No tensor.
const NONE: u32 = u32::MAX;

/// What a file may ask for. The file cannot raise any of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Bytes of the whole file.
    pub file: usize,
    /// Tensors.
    pub tensors: usize,
    /// Operations.
    pub ops: usize,
    /// Bytes of working memory it may declare.
    pub working_memory: u64,
}

impl Limits {
    /// ADR 0013's. A service may use lower ones.
    pub const V1: Limits = Limits {
        file: 16 << 20,
        tensors: 256,
        ops: 256,
        working_memory: 64 << 20,
    };
}

/// Decides whether a signature is good.
pub trait Judge {
    /// Whether the key with this ID may sign models and `signature` is its
    /// signature over [`SIGNATURE_LABEL`] and `digest`.
    fn accepts(&self, key_id: &[u8; 32], digest: &[u8; 32], signature: &[u8; 64]) -> bool;
}

/// Why the caller believes in a file. There is no way to read one without a
/// reason: a file that only agrees with itself proves nothing.
#[derive(Clone, Copy)]
pub enum Trust<'a> {
    /// It is the file with this digest. A signature is not looked at.
    Digest([u8; 32]),
    /// It has a good signature.
    Signature(&'a dyn Judge),
    /// Both.
    Both([u8; 32], &'a dyn Judge),
}

impl core::fmt::Debug for Trust<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Trust::Digest(_) => "Digest",
            Trust::Signature(_) => "Signature",
            Trust::Both(..) => "Both",
        })
    }
}

/// Why a file is refused, in the order of the checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatError {
    /// Larger than the limit.
    TooLarge,
    /// Too short for the header and the trailer.
    Truncated,
    /// Not a `.fzmodel` file.
    Magic,
    /// A version or a numeric contract this reader does not know.
    Version,
    /// A field that has to be zero is not.
    Reserved,
    /// No tensors, no operations, or more than allowed.
    Count,
    /// More working memory than allowed.
    WorkingMemory,
    /// The parts do not add up to the size of the file.
    Size,
    /// The input or the output is no tensor of this file.
    Ends,
    /// Not the file the caller wants.
    Digest,
    /// No good signature.
    Signature,
    /// This tensor's entry is wrong.
    Tensor(u16),
    /// This operation's entry is wrong.
    Op(u16),
    /// There is data that belongs to no tensor.
    Data,
}

/// Where a tensor's values come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind<'a> {
    /// The file.
    Constant(Packed<'a>),
    /// The caller, each of them in this range.
    Input {
        /// The least.
        min: i32,
        /// The greatest.
        max: i32,
    },
    /// An operation.
    Computed,
}

/// A tensor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tensor<'a> {
    /// Its shape.
    pub shape: Shape,
    /// A value `v` means `v / 2^scale`.
    pub scale: u32,
    /// Where its values come from.
    pub kind: Kind<'a>,
}

/// What an operation does. The numbers are tensors of the same file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// `x · weights + bias`.
    MatMul {
        /// Rows to transform.
        x: usize,
        /// A row for each element of a row of `x`.
        weights: usize,
        /// One value for each column of `weights`.
        bias: usize,
    },
    /// `x / 2^shift`, to nearest, ties to even.
    Rescale {
        /// What to divide.
        x: usize,
        /// How many bits.
        shift: u32,
    },
    /// Negative values become 0.
    Relu {
        /// Of what.
        x: usize,
    },
    /// The index of the largest element of each row, the lowest if equal.
    ArgMax {
        /// Of what.
        x: usize,
    },
}

/// An operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Op {
    /// What it does.
    pub action: Action,
    /// The tensor it writes.
    pub out: usize,
}

/// A file that passed every check.
#[derive(Clone, Copy, Debug)]
pub struct Package<'a> {
    tensors: &'a [[u8; TENSOR]],
    ops: &'a [[u8; OP]],
    data: &'a [u8],
    /// SHA-256 of everything but the trailer: the model's name.
    pub digest: [u8; 32],
    /// Bytes of working memory it may use.
    pub working_memory: u64,
    /// The tensor that is the input.
    pub input: usize,
    /// The tensor that is the output.
    pub output: usize,
}

/// Read a file.
pub fn read<'a>(
    file: &'a [u8],
    limits: &Limits,
    trust: Trust<'_>,
) -> Result<Package<'a>, FormatError> {
    if file.len() > limits.file {
        return Err(FormatError::TooLarge);
    }
    let (body, trailer) = file
        .split_last_chunk::<TRAILER>()
        .ok_or(FormatError::Truncated)?;
    let (h, rest) = body
        .split_first_chunk::<HEADER>()
        .ok_or(FormatError::Truncated)?;
    if h[..8] != MAGIC {
        return Err(FormatError::Magic);
    }
    if word(h, 8) != VERSION || h[16..32] != CONTRACT {
        return Err(FormatError::Version);
    }
    if word(h, 12) != 0 {
        return Err(FormatError::Reserved);
    }
    let (tensors, ops) = (word(h, 32) as usize, word(h, 36) as usize);
    let most = |n: usize, limit: usize| n > 0 && n <= limit && n <= usize::from(u16::MAX);
    if !most(tensors, limits.tensors) || !most(ops, limits.ops) {
        return Err(FormatError::Count);
    }
    let working_memory = long(h, 48);
    if working_memory > limits.working_memory {
        return Err(FormatError::WorkingMemory);
    }
    // At most 65,535 of each.
    let tables = tensors * TENSOR + ops * OP;
    if (rest.len() as u64).checked_sub(tables as u64) != Some(long(h, 40)) {
        return Err(FormatError::Size);
    }
    let (input, output) = (word(h, 56) as usize, word(h, 60) as usize);
    if input >= tensors || output >= tensors || input == output {
        return Err(FormatError::Ends);
    }

    let digest: [u8; 32] = Sha256::digest(body).into();
    let (wanted, judge) = match trust {
        Trust::Digest(d) => (Some(d), None),
        Trust::Signature(j) => (None, Some(j)),
        Trust::Both(d, j) => (Some(d), Some(j)),
    };
    if wanted.is_some_and(|d| d != digest) {
        return Err(FormatError::Digest);
    }
    if let Some(judge) = judge {
        let good = trailer
            .split_first_chunk::<32>()
            .and_then(|(id, signature)| Some((id, signature.first_chunk::<64>()?)))
            .is_some_and(|(id, signature)| judge.accepts(id, &digest, signature));
        if !good {
            return Err(FormatError::Signature);
        }
    }

    let (tables, data) = rest.split_at(tables);
    let (t, o) = tables.split_at(tensors * TENSOR);
    let package = Package {
        tensors: t.as_chunks().0,
        ops: o.as_chunks().0,
        data,
        digest,
        working_memory,
        input,
        output,
    };
    let mut at = 0;
    for (i, entry) in package.tensors.iter().enumerate() {
        let t = tensor(entry, data).ok_or(FormatError::Tensor(i as u16))?;
        // One after the other, so none overlap and nothing is left out.
        if let Kind::Constant(_) = t.kind {
            if long(entry, 24) != at {
                return Err(FormatError::Tensor(i as u16));
            }
            at += 4 * t.shape.elements() as u64;
        }
        // Exactly one tensor is the input, and it is the one the header names.
        if matches!(t.kind, Kind::Input { .. }) != (i == input) {
            return Err(FormatError::Tensor(i as u16));
        }
    }
    for (i, entry) in package.ops.iter().enumerate() {
        op(entry, tensors).ok_or(FormatError::Op(i as u16))?;
    }
    if at != data.len() as u64 {
        return Err(FormatError::Data);
    }
    Ok(package)
}

impl<'a> Package<'a> {
    /// The tensors, by their number.
    pub fn tensors(&self) -> impl ExactSizeIterator<Item = Tensor<'a>> + use<'a> {
        let data = self.data;
        self.tensors.iter().map(move |t| match tensor(t, data) {
            Some(t) => t,
            None => unreachable!("`read` found every entry good"),
        })
    }

    /// The operations, in the order they run.
    pub fn ops(&self) -> impl ExactSizeIterator<Item = Op> + use<'a> {
        let tensors = self.tensors.len();
        self.ops.iter().map(move |o| match op(o, tensors) {
            Some(o) => o,
            None => unreachable!("`read` found every entry good"),
        })
    }
}

fn word(bytes: &[u8], at: usize) -> u32 {
    let mut b = [0; 4];
    b.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(b)
}

fn long(bytes: &[u8], at: usize) -> u64 {
    u64::from(word(bytes, at)) | u64::from(word(bytes, at + 4)) << 32
}

fn tensor<'a>(e: &[u8; TENSOR], data: &'a [u8]) -> Option<Tensor<'a>> {
    let rank = usize::from(e[1]);
    let all: [usize; 4] = core::array::from_fn(|i| word(e, 8 + 4 * i) as usize);
    let (dims, unused) = all.split_at_checked(rank)?;
    let shape = Shape::new(dims).ok()?;
    let scale = word(e, 4);
    let (at, min, max) = (long(e, 24), word(e, 32) as i32, word(e, 36) as i32);
    if e[2..4] != [0; 2] || unused.iter().any(|&d| d != 0) || scale > MAX_SCALE {
        return None;
    }
    let kind = match (e[0], at, min, max) {
        (0, _, 0, 0) => {
            let end = at.checked_add(4 * shape.elements() as u64)?;
            let bytes = data.get(usize::try_from(at).ok()?..usize::try_from(end).ok()?)?;
            Kind::Constant(Packed::new(bytes)?)
        }
        (1, 0, _, _) if min <= max => Kind::Input { min, max },
        (2, 0, 0, 0) => Kind::Computed,
        _ => return None,
    };
    Some(Tensor { shape, scale, kind })
}

fn op(e: &[u8; OP], tensors: usize) -> Option<Op> {
    let known = |n: u32| Some(n as usize).filter(|&n| n < tensors);
    let read = [word(e, 4), word(e, 8), word(e, 12)];
    let x = known(read[0])?;
    let action = match (word(e, 0), read, word(e, 20)) {
        (1, [_, w, b], 0) => Action::MatMul {
            x,
            weights: known(w)?,
            bias: known(b)?,
        },
        (2, [_, NONE, NONE], shift @ 1..=MAX_SCALE) => Action::Rescale { x, shift },
        (3, [_, NONE, NONE], 0) => Action::Relu { x },
        (4, [_, NONE, NONE], 0) => Action::ArgMax { x },
        _ => return None,
    };
    let out = known(word(e, 16))?;
    Some(Op { action, out })
}
