//! What `init` decides by (KOS-310), without anything that needs a kernel: the
//! service manifest, when a service is started again, and the lines that say
//! what happened.
//!
//! `services/init` does what this says.
#![no_std]

extern crate alloc;

pub mod event;
pub mod manifest;
pub mod policy;

pub use event::Event;
pub use manifest::{Manifest, ManifestError};
pub use policy::{Decision, End, Restart, Runs};
