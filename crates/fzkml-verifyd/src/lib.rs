//! `verifyd` without its verifier (KOS-315): what the service and its clients
//! say to each other, whose memory an envelope travels in, and the lines that
//! results are compared by. The verifier itself is a function the service is
//! given, so all of this is tested without it.
//!
//! # An exchange
//!
//! 1. The client calls [`OPEN`] and gets a buffer that belongs to the service.
//! 2. It writes the envelope there and calls [`VERIFY`] with its length.
//! 3. The service **takes the buffer back,** which unmaps it from the client,
//!    and only then reads it (ADR 0008, "Sharing memory with a client"). So
//!    nobody can change an envelope while it is checked, or make the service
//!    fault by taking the memory away.
//!
//! Each client has one buffer, by the badge of its endpoint capability, from 1
//! to [`MAX_CLIENTS`]. No client can use or see another's.
//!
//! # Size
//!
//! The verifier has to refuse a too long envelope itself, with its own code. So a
//! buffer holds [`MAX_SEEN`] bytes, one more than the longest envelope that can
//! be accepted, and of anything longer the client writes that many: the verdict
//! is the same.
#![no_std]
#![forbid(unsafe_code)]

pub mod client;
pub mod message;
pub mod server;

pub use client::{Client, ClientError};
pub use message::{Code, Refusal, Reply, Request, Usage, Verdict};
pub use server::{Buffer, Buffers, serve};

/// Label of a call: lend me a buffer. No words. The caller offers a slot.
pub const OPEN: u64 = 1;
/// Label of a call: check what is in my buffer. One word, the length.
pub const VERIFY: u64 = 2;

/// Longest envelope that can be accepted (`MAX_ENVELOPE_BYTES` upstream).
pub const MAX_ENVELOPE: usize = 65_536;
/// How much of an envelope the service looks at.
pub const MAX_SEEN: usize = MAX_ENVELOPE + 1;
/// Most clients, and so the highest badge.
pub const MAX_CLIENTS: usize = 4;
