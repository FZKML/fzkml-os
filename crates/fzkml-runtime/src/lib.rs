//! What every FZKML service is built on (KOS-309): the entry point, a bounded
//! heap, the system calls of ADR 0008, typed IPC and the panic handler.
//!
//! A service is a `no_std`, `no_main` binary without unsafe code:
//!
//! ```text
//! fzkml_runtime::service!(main, heap = 1 << 20);
//!
//! fn main(mut cx: Context) -> u64 { 0 }
//! ```
//!
//! Its build script links it with `user.ld`. What `main` returns is the exit
//! status its supervisor sees; a panic ends it with [`PANIC_STATUS`].
//!
//! # What v0 does not do
//!
//! - **One thread.** A second thread of the process must not use the heap or
//!   the [`Context`]; creating one needs `unsafe`.
//! - **A fixed heap,** part of the image's zeroed data, so it counts against the
//!   process's memory from the start and cannot grow.
//! - **Soft-float,** like the kernel (ADR 0008, A1).
#![no_std]

mod arch;
pub mod buddy;
mod heap;
pub mod ipc;
mod log;
pub mod memory;
pub mod spawn;
pub mod start;
pub mod sys;

pub use fzkml_abi as abi;
pub use heap::{Heap, HeapStats};
pub use log::Log;
pub use sys::Slot;

use start::StartInfo;

/// Exit status after a panic, as for a Rust program elsewhere.
pub const PANIC_STATUS: u64 = 101;
/// Exit status if the StartInfo area is not one this runtime accepts.
pub const BAD_START_STATUS: u64 = 102;

/// The well-known slots (ADR 0008, "StartInfo").
pub mod slots {
    use crate::Slot;
    use crate::abi::slot;

    /// The process itself.
    pub const PROCESS: Slot = Slot(slot::PROCESS);
    /// Its address space.
    pub const ADDRESS_SPACE: Slot = Slot(slot::ADDRESS_SPACE);
    /// Its first thread.
    pub const THREAD: Slot = Slot(slot::THREAD);
    /// The kernel's log.
    pub const LOG: Slot = Slot(slot::LOG);
    /// An endpoint to its supervisor.
    pub const SUPERVISOR: Slot = Slot(slot::SUPERVISOR);
    /// The first one a creator assigns freely. For `init`, the initramfs.
    pub const FIRST_FREE: Slot = Slot(slot::FIRST_DESCRIBED);
}

/// What `main` gets.
#[derive(Debug)]
pub struct Context {
    /// What its creator said about it, checked.
    pub start: StartInfo<'static>,
    /// The thread's IPC buffer.
    pub ipc: ipc::Ipc,
    /// The kernel's log, if the creator granted it.
    pub log: Log,
    /// To share memory with other processes.
    pub memory: memory::Memory,
    /// To start other processes, if slots 1 and 2 allow it.
    pub spawner: spawn::Spawner,
    /// `init` only: the initramfs, with zeroes behind it up to a whole page.
    pub initramfs: Option<&'static [u8]>,
    // Private: reading it relies on what the creator wrote.
    stack: start::Stack,
}

impl Context {
    /// The first thread's stack, to see how much of it is used.
    #[must_use]
    pub fn stack(&self) -> start::Stack {
        self.stack
    }
}

/// The type of `main`.
pub type Main = fn(Context) -> u64;

/// Make this binary a service: `service!(main, heap = BYTES)`.
///
/// Defines the heap and the static through which the runtime finds `main`.
/// `heap` is a constant, rounded down to blocks of [`buddy::BLOCK`] bytes.
#[macro_export]
macro_rules! service {
    ($main:path, heap = $bytes:expr) => {
        #[global_allocator]
        static FZKML_SERVICE_HEAP: $crate::Heap<{ $bytes / $crate::buddy::BLOCK }> =
            $crate::Heap::new();
        // `user.ld` finds this one by its name.
        #[used]
        static FZKML_SERVICE_MAIN: $crate::Main = $main;
    };
}
