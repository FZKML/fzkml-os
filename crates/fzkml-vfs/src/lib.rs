//! Read-only files for services (KOS-407): names, who may open what, handles,
//! and the messages. `services/vfs` is this with a kernel around it.
//!
//! # Who may do what
//!
//! - A **client** is whoever calls through an endpoint capability with a badge
//!   from 1 to [`MAX_CLIENTS`]. It can [`OPEN`] the paths that the
//!   [grants](grants) list for its badge. Of any other it learns only that it has
//!   no grant, not whether there is such a file.
//! - An open file is a **capability**: the same endpoint with a badge that names
//!   the handle. Whoever holds it can read that file and nothing else, and can
//!   give it away. The kernel delivers the badge, so nobody can make one up.
//! - Nothing here writes. Durable state is KOS-408.
//!
//! # When a handle ends
//!
//! With [`CLOSE`], or when the client that opened it says [`BEGIN`], as each new
//! run of a service does first: so a client that crashed leaves nothing behind.
//! No badge is used twice, not even after the service itself was started again
//! ([`Handles::new`]), so an old capability never reaches another file.
//!
//! # Size
//!
//! What is read comes in the reply, at most [`MAX_READ`] bytes at once. Sharing
//! memory would be faster for large files; that is left until something needs it.
#![no_std]
#![forbid(unsafe_code)]

pub mod client;
pub mod fs;
pub mod grants;
pub mod handles;
pub mod message;
pub mod path;
pub mod server;

pub use client::{ClientError, File, Files};
pub use fs::{FileSystem, Mount, Node};
pub use grants::{Grants, GrantsError};
pub use handles::Handles;
pub use message::{MAX_READ, Refusal, Reply, Request};
pub use path::Path;
pub use server::{Server, serve};

/// Label of a client's call: I have just begun, so forget what I had open.
pub const BEGIN: u64 = 1;
/// Label of a client's call: open this path. The caller offers a slot.
pub const OPEN: u64 = 2;
/// Label of a call through a handle: from this offset, so many bytes.
pub const READ: u64 = 3;
/// Label of a call through a handle: it is not needed any more.
pub const CLOSE: u64 = 4;

/// Most clients, and so the highest badge of one.
pub const MAX_CLIENTS: usize = 16;
/// Most handles at once.
pub const MAX_HANDLES: usize = 64;
/// Most handles that one client can have open.
pub const MAX_OPEN: usize = 8;
