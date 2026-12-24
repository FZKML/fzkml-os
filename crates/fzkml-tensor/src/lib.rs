//! Tensors of 32-bit integers and the scalar operators of `fzkos-int-1`
//! (KOS-602, [ADR 0013], which is proposed and not accepted).
//!
//! Every result is exact: products and sums are 64-bit, [`rescale`] rounds to
//! nearest with ties to even, and nothing wraps or saturates. A planner proves
//! before a run that nothing can overflow (`fzkml-graph`). The operators check it
//! all the same and answer [`OpError::Overflow`].
//!
//! Operators read their inputs through [`Values`], so constants can stay in the
//! file they came in, and write to memory their caller reserved.
//!
//! [ADR 0013]: https://github.com/FZKML/fzkml-os/pull/182
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod ops;
mod shape;

pub use ops::{OpError, argmax, matmul, relu, rescale, round_shift};
pub use shape::{MAX_ELEMENTS, MAX_RANK, Shape, ShapeError};

use alloc::vec::Vec;

/// Where an operator reads integers from.
pub trait Values {
    /// How many there are.
    fn count(&self) -> usize;
    /// The one at `i`, `None` behind the end.
    fn at(&self, i: usize) -> Option<i32>;
}

impl Values for [i32] {
    fn count(&self) -> usize {
        self.len()
    }
    fn at(&self, i: usize) -> Option<i32> {
        self.get(i).copied()
    }
}

/// Integers as they are in a file: little-endian, at any address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packed<'a>(&'a [[u8; 4]]);

impl<'a> Packed<'a> {
    /// `None` if the length is not a multiple of four.
    #[must_use]
    pub fn new(bytes: &'a [u8]) -> Option<Self> {
        match bytes.as_chunks() {
            (values, []) => Some(Packed(values)),
            _ => None,
        }
    }

    /// All of them, in order.
    pub fn iter(&self) -> impl Iterator<Item = i32> + 'a {
        self.0.iter().map(|b| i32::from_le_bytes(*b))
    }
}

impl Values for Packed<'_> {
    fn count(&self) -> usize {
        self.0.len()
    }
    fn at(&self, i: usize) -> Option<i32> {
        self.0.get(i).map(|b| i32::from_le_bytes(*b))
    }
}

/// Why there is no tensor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TensorError {
    /// More elements than the caller allows.
    OverLimit,
    /// The allocator has no room.
    NoMemory,
}

/// A tensor with memory of its own.
#[derive(Debug, PartialEq, Eq)]
pub struct Tensor {
    shape: Shape,
    data: Vec<i32>,
}

impl Tensor {
    /// All zero. It allocates exactly the elements, or nothing if they are more
    /// than `most` or there is no memory: it never ends the process.
    pub fn zeroed(shape: Shape, most: usize) -> Result<Tensor, TensorError> {
        let n = shape.elements();
        if n > most {
            return Err(TensorError::OverLimit);
        }
        let mut data = Vec::new();
        data.try_reserve_exact(n)
            .map_err(|_| TensorError::NoMemory)?;
        data.resize(n, 0);
        Ok(Tensor { shape, data })
    }

    /// Its shape.
    #[must_use]
    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    /// Its elements, the last dimension's next to each other.
    #[must_use]
    pub fn data(&self) -> &[i32] {
        &self.data
    }

    /// The same, to write to.
    pub fn data_mut(&mut self) -> &mut [i32] {
        &mut self.data
    }
}
