//! The model runtime (KOS-605) without its process: the list of models with the
//! limits of each, the messages, the server and the client.
//!
//! - **The capability names the model.** Its badge is the model's number in the
//!   list, so a client can use the models it was given and cannot ask for others.
//! - A model is known by its digest, which the list has. A file that is not the one
//!   listed is not read any further.
//! - Memory and steps are known from the plan, before anything runs. A model that
//!   needs more than the list allows is refused when it is loaded.
//! - The time is looked at **between operations.** One operation can overrun it, by
//!   as much as the limit on steps allows.
//! - Working memory exists during a run only. It is overwritten before it is given
//!   back, as far as safe code can make sure of that. The message with the input is
//!   overwritten by the next one. So this limits what stays; it is no erasure.
//!
//! Inputs and outputs travel in the message, so a model has at most [`MAX_VALUES`]
//! of each. Larger ones need lent memory, as `verifyd` has it, and are refused.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod client;
pub mod list;
pub mod message;
pub mod server;

pub use client::{ClientError, Model};
pub use list::{Entry, List, ListError};
pub use message::{About, MAX_VALUES, Refusal, Reply, Request, Values};
pub use server::{Loaded, Server, Unusable, serve};
