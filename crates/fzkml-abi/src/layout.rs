//! Memory layouts of ABI v0: the IPC buffer and StartInfo (ADR 0008).
//!
//! Every field is at its natural alignment and there is no padding: the
//! derives reject a type that has any. Integers are native, which is
//! little-endian on every target this ABI is defined for.

use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use crate::{MAX_CAPS, MAX_WORDS};

const _: () = assert!(cfg!(target_endian = "little"));

/// [`IpcBuffer::flags`]: a report from the kernel. No sender can set it.
pub const MSG_FLAG_KERNEL: u32 = 1 << 0;
/// [`IpcBuffer::flags`]: the sender waits for a reply.
pub const MSG_FLAG_CALL: u32 = 1 << 1;

/// One capability in a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct CapTransfer {
    /// Sender: the slot to transfer. On delivery: the receiver's slot that
    /// now holds it.
    pub slot: u32,
    /// Sender: [`crate::TRANSFER_COPY`] or [`crate::TRANSFER_MOVE`]. On
    /// delivery: 0.
    pub mode: u32,
}

/// A thread's IPC buffer: one page.
// Not `Copy`: it is a page, and the kernel writes to it.
#[derive(Clone, Debug, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct IpcBuffer {
    /// Chosen by the sender, or a [`crate::ReportLabel`].
    pub label: u64,
    /// Data words in use, at most [`MAX_WORDS`].
    pub word_count: u32,
    /// Capabilities in use, at most [`MAX_CAPS`].
    pub cap_count: u32,
    /// The capabilities.
    pub caps: [CapTransfer; MAX_CAPS],
    /// Empty slots the receiver offers. 0 offers nothing.
    pub recv_slots: [u32; MAX_CAPS],
    /// Badge of the sender's endpoint capability.
    pub badge: u64,
    /// `MSG_FLAG_*`, written only by the kernel.
    pub flags: u32,
    /// Zero.
    pub reserved0: u32,
    /// Not used in v0.
    pub reserved1: [u8; 176],
    /// Data words.
    pub data: [u64; MAX_WORDS],
    /// Free for the thread's own use.
    pub user: [u8; 3328],
}

const _: () = assert!(size_of::<IpcBuffer>() == 4096);

/// [`StartInfoHeader::magic`].
pub const START_MAGIC: [u8; 8] = *b"FZKSTART";
/// [`StartInfoHeader::flags`]: this process is `init`.
pub const START_FLAG_INIT: u32 = 1 << 0;
/// [`StartInfoHeader::flags`]: entropy is the deterministic test source.
pub const START_FLAG_ENTROPY_TEST: u32 = 1 << 1;

/// The start of the read-only StartInfo area a new process finds in `RDI`.
/// The kernel does not check it for a creator: the reader validates it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct StartInfoHeader {
    /// [`START_MAGIC`].
    pub magic: [u8; 8],
    /// [`crate::ABI_VERSION`].
    pub abi_version: u32,
    /// Header, entries and arguments, at most [`crate::MAX_START_INFO`].
    pub total_size: u32,
    /// `START_FLAG_*`.
    pub flags: u32,
    /// Slots in this process's capability table.
    pub table_slots: u32,
    /// The first thread's IPC buffer.
    pub ipc_buffer_virt: u64,
    /// Lowest address of the first thread's stack.
    pub stack_virt: u64,
    /// Its size in bytes.
    pub stack_size: u64,
    /// Offset of the [`CapEntry`] array.
    pub caps_off: u32,
    /// Entries in it.
    pub caps_count: u32,
    /// Offset of the argument bytes.
    pub args_off: u32,
    /// Their length, at most [`crate::MAX_ARGS`].
    pub args_len: u32,
}

const _: () = assert!(size_of::<StartInfoHeader>() == 64);

/// One non-empty slot at start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout)]
#[repr(C)]
pub struct CapEntry {
    /// Slot index.
    pub slot: u32,
    /// [`crate::ObjectType`] code (`type` in the ADR).
    pub object_type: u32,
    /// Rights at start.
    pub rights: u32,
    /// A tag the creator chose; 0 for none.
    pub role: u32,
    /// Device capabilities: physical address, first port or GSI. Else 0.
    pub base: u64,
    /// Device capabilities: bytes, ports, or 1. Else 0.
    pub length: u64,
}

const _: () = assert!(size_of::<CapEntry>() == 32);
