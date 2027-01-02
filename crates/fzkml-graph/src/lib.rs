//! From a package to a result (KOS-604, [ADR 0013], which is proposed and not
//! accepted).
//!
//! [`Plan::new`] checks that the operations make sense together and decides,
//! before anything runs and without running anything:
//!
//! - where each tensor lives in one piece of memory, and so the most memory a run
//!   needs;
//! - the least and the greatest value each tensor can have for any allowed input,
//!   from the actual weights, and so that nothing overflows;
//! - how many steps a run takes.
//!
//! A graph over a limit is refused. [`Session`] then reserves the memory once and
//! runs the plan with the scalar operators of `fzkml-tensor`. It allocates nothing
//! more, and asks between operations whether to stop.
//!
//! The result says what this model computes for this input. It says nothing about
//! how the model was trained or whether it is any good.
//!
//! [ADR 0013]: https://github.com/FZKML/fzkml-os/pull/182
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

#[doc(hidden)]
pub mod fuzz;
mod plan;
mod run;

pub use plan::{Fault, GraphError, Limits, Plan, Range};
pub use run::{RunError, Session};
