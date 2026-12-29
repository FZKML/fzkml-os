//! FZKML OS ABI v0: every number and layout the kernel and user space share.
//!
//! The contract is ADR 0008 (syscalls, errors, IPC, processes, StartInfo,
//! entropy) and ADR 0007 (object types and rights). This crate is the only
//! place in the code that defines these values; the kernel's dispatch table
//! and `fzkml-runtime` import them. `tests/adr_tables.rs` reads both ADRs and
//! fails if a table and this crate differ, so either change needs the other.
//!
//! **v0 is unstable until gate G3** (ADR 0008, "Compatibility policy").
//! Numbers are never reused with a different meaning.
//!
//! Only definitions live here: no syscall instruction and no `unsafe`.
#![no_std]

mod layout;

pub use layout::{
    CapEntry, CapTransfer, IpcBuffer, MSG_FLAG_CALL, MSG_FLAG_KERNEL, START_FLAG_ENTROPY_TEST,
    START_FLAG_INIT, START_MAGIC, StartInfoHeader,
};

/// `abi_version` in StartInfo.
pub const ABI_VERSION: u32 = 0;
/// Syscall numbers `0..SYSCALL_SPACE` belong to v0. Unlisted ones fail with
/// [`Error::InvalidSyscall`].
pub const SYSCALL_SPACE: u64 = 128;

/// Most data words in one message.
pub const MAX_WORDS: usize = 64;
/// Most capabilities in one message.
pub const MAX_CAPS: usize = 4;
/// Most bytes in one `log_write` record.
pub const MAX_LOG_RECORD: usize = 256;
/// Most bytes one `log_read` returns.
pub const MAX_LOG_READ: usize = 512;
/// Most bytes in one `entropy_get`.
pub const MAX_ENTROPY: usize = 256;
/// Most bytes in a StartInfo area.
pub const MAX_START_INFO: usize = 65536;
/// Most argument bytes in StartInfo.
pub const MAX_ARGS: usize = 4096;

/// Timeout: do not wait, fail with [`Error::WouldBlock`].
pub const TIMEOUT_POLL: u64 = 0;
/// Timeout: wait for ever.
pub const TIMEOUT_NEVER: u64 = u64::MAX;

/// [`CapTransfer::mode`] from the sender: copy the capability.
pub const TRANSFER_COPY: u32 = 1;
/// [`CapTransfer::mode`] from the sender: move the capability.
pub const TRANSFER_MOVE: u32 = 2;

/// Bit set in `cap_identify`'s rights result if the capability is the
/// original.
pub const IDENTIFY_ORIGINAL: u64 = 1 << 32;

/// Syscall numbers, passed in `RAX` (ADR 0008, "Syscall numbers").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u64)]
#[allow(missing_docs)]
pub enum Syscall {
    CapCopy = 1,
    CapMint = 2,
    CapMove = 3,
    CapDelete = 4,
    CapRevoke = 5,
    CapIdentify = 6,
    ObjCreate = 16,
    ProcCreate = 17,
    ProcKill = 18,
    ProcStatus = 19,
    ProcExit = 20,
    ThreadConfigure = 24,
    ThreadStart = 25,
    ThreadSuspend = 26,
    ThreadResume = 27,
    ThreadSetPriority = 28,
    ThreadYield = 29,
    AsMap = 32,
    AsUnmap = 33,
    EpSend = 40,
    EpCall = 41,
    EpRecv = 42,
    EpReply = 43,
    EpReplyRecv = 44,
    NtfnSignal = 48,
    NtfnWait = 49,
    NtfnPoll = 50,
    IrqBind = 56,
    IrqAck = 57,
    IoportEnable = 58,
    IoportDisable = 59,
    LogWrite = 64,
    LogRead = 65,
    TimeMonotonic = 72,
    EntropyStatus = 73,
    EntropyGet = 74,
}

impl Syscall {
    /// Every value, in ascending order.
    pub const ALL: &[Self] = &[
        Self::CapCopy,
        Self::CapMint,
        Self::CapMove,
        Self::CapDelete,
        Self::CapRevoke,
        Self::CapIdentify,
        Self::ObjCreate,
        Self::ProcCreate,
        Self::ProcKill,
        Self::ProcStatus,
        Self::ProcExit,
        Self::ThreadConfigure,
        Self::ThreadStart,
        Self::ThreadSuspend,
        Self::ThreadResume,
        Self::ThreadSetPriority,
        Self::ThreadYield,
        Self::AsMap,
        Self::AsUnmap,
        Self::EpSend,
        Self::EpCall,
        Self::EpRecv,
        Self::EpReply,
        Self::EpReplyRecv,
        Self::NtfnSignal,
        Self::NtfnWait,
        Self::NtfnPoll,
        Self::IrqBind,
        Self::IrqAck,
        Self::IoportEnable,
        Self::IoportDisable,
        Self::LogWrite,
        Self::LogRead,
        Self::TimeMonotonic,
        Self::EntropyStatus,
        Self::EntropyGet,
    ];

    /// The value with this number, if there is one.
    #[must_use]
    pub const fn from_code(code: u64) -> Option<Self> {
        let mut i = 0;
        while i < Self::ALL.len() {
            if Self::ALL[i].code() == code {
                return Some(Self::ALL[i]);
            }
            i += 1;
        }
        None
    }

    /// Its number in the ABI.
    #[must_use]
    pub const fn code(self) -> u64 {
        self as u64
    }

    /// Its name in the ADR.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::CapCopy => "cap_copy",
            Self::CapMint => "cap_mint",
            Self::CapMove => "cap_move",
            Self::CapDelete => "cap_delete",
            Self::CapRevoke => "cap_revoke",
            Self::CapIdentify => "cap_identify",
            Self::ObjCreate => "obj_create",
            Self::ProcCreate => "proc_create",
            Self::ProcKill => "proc_kill",
            Self::ProcStatus => "proc_status",
            Self::ProcExit => "proc_exit",
            Self::ThreadConfigure => "thread_configure",
            Self::ThreadStart => "thread_start",
            Self::ThreadSuspend => "thread_suspend",
            Self::ThreadResume => "thread_resume",
            Self::ThreadSetPriority => "thread_set_priority",
            Self::ThreadYield => "thread_yield",
            Self::AsMap => "as_map",
            Self::AsUnmap => "as_unmap",
            Self::EpSend => "ep_send",
            Self::EpCall => "ep_call",
            Self::EpRecv => "ep_recv",
            Self::EpReply => "ep_reply",
            Self::EpReplyRecv => "ep_reply_recv",
            Self::NtfnSignal => "ntfn_signal",
            Self::NtfnWait => "ntfn_wait",
            Self::NtfnPoll => "ntfn_poll",
            Self::IrqBind => "irq_bind",
            Self::IrqAck => "irq_ack",
            Self::IoportEnable => "ioport_enable",
            Self::IoportDisable => "ioport_disable",
            Self::LogWrite => "log_write",
            Self::LogRead => "log_read",
            Self::TimeMonotonic => "time_monotonic",
            Self::EntropyStatus => "entropy_status",
            Self::EntropyGet => "entropy_get",
        }
    }
}

impl Syscall {
    /// How many argument registers it uses, from a0 up. The rest must be
    /// zero, or the call fails with [`Error::InvalidArgument`].
    #[must_use]
    pub const fn arg_count(self) -> usize {
        match self {
            Self::ThreadYield | Self::EpReply | Self::TimeMonotonic | Self::EntropyStatus => 0,
            Self::CapDelete
            | Self::CapRevoke
            | Self::CapIdentify
            | Self::ProcKill
            | Self::ProcStatus
            | Self::ProcExit
            | Self::ThreadStart
            | Self::ThreadSuspend
            | Self::ThreadResume
            | Self::NtfnSignal
            | Self::NtfnPoll
            | Self::IrqAck
            | Self::IoportDisable => 1,
            Self::ThreadSetPriority
            | Self::EpSend
            | Self::EpCall
            | Self::EpRecv
            | Self::EpReplyRecv
            | Self::NtfnWait
            | Self::IrqBind
            | Self::EntropyGet => 2,
            Self::CapMove | Self::AsUnmap | Self::IoportEnable | Self::LogWrite => 3,
            Self::CapCopy | Self::ObjCreate | Self::LogRead => 4,
            Self::ThreadConfigure => 5,
            Self::CapMint | Self::ProcCreate | Self::AsMap => 6,
        }
    }

    /// How many bits argument register `i` has, for `i` below
    /// [`arg_count`](Self::arg_count). Slots, type codes, rights and access
    /// bits are `u32`, a table size is as wide as `table_slots` in StartInfo,
    /// and a priority is 0 to 255. Higher bits must be zero, or the call
    /// fails with [`Error::InvalidArgument`].
    #[must_use]
    pub const fn arg_bits(self, i: usize) -> u32 {
        match (self, i) {
            (Self::ThreadSetPriority, 1) => 8,
            (Self::ProcExit | Self::EntropyGet, _)
            | (Self::CapMint, 4 | 5)
            | (Self::ObjCreate, 3)
            | (Self::ProcCreate, 4)
            | (Self::ThreadConfigure, 1..)
            | (Self::AsMap, 2..=4)
            | (Self::AsUnmap | Self::IoportEnable | Self::LogWrite | Self::LogRead, 1..)
            | (
                Self::EpSend | Self::EpCall | Self::EpRecv | Self::EpReplyRecv | Self::NtfnWait,
                1,
            ) => 64,
            _ => 32,
        }
    }

    /// How many result registers it returns on success, from r0 up.
    #[must_use]
    pub const fn result_count(self) -> usize {
        match self {
            Self::CapIdentify => 4,
            Self::ProcStatus => 3,
            Self::LogRead => 2,
            Self::NtfnWait | Self::NtfnPoll | Self::TimeMonotonic | Self::EntropyStatus => 1,
            _ => 0,
        }
    }
}

/// The status in `RAX` on return (ADR 0008, "Error codes"). `Ok` is
/// success.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u64)]
#[allow(missing_docs)]
pub enum Error {
    Ok = 0,
    InvalidSyscall = 1,
    InvalidArgument = 2,
    InvalidAddress = 3,
    InvalidSlot = 4,
    EmptySlot = 5,
    WrongType = 6,
    InsufficientRights = 7,
    UndefinedRights = 8,
    RightsNotSubset = 9,
    BadgeAlreadySet = 10,
    WindowNotSubset = 11,
    SlotOccupied = 12,
    QuotaExceeded = 13,
    TransferRefused = 14,
    Revoked = 15,
    ObjectDestroyed = 16,
    Busy = 17,
    AlreadyMapped = 18,
    Timeout = 19,
    WouldBlock = 20,
    InvalidState = 21,
    NoReplyPending = 22,
    Cancelled = 23,
    NotReady = 24,
}

impl Error {
    /// Every value, in ascending order.
    pub const ALL: &[Self] = &[
        Self::Ok,
        Self::InvalidSyscall,
        Self::InvalidArgument,
        Self::InvalidAddress,
        Self::InvalidSlot,
        Self::EmptySlot,
        Self::WrongType,
        Self::InsufficientRights,
        Self::UndefinedRights,
        Self::RightsNotSubset,
        Self::BadgeAlreadySet,
        Self::WindowNotSubset,
        Self::SlotOccupied,
        Self::QuotaExceeded,
        Self::TransferRefused,
        Self::Revoked,
        Self::ObjectDestroyed,
        Self::Busy,
        Self::AlreadyMapped,
        Self::Timeout,
        Self::WouldBlock,
        Self::InvalidState,
        Self::NoReplyPending,
        Self::Cancelled,
        Self::NotReady,
    ];

    /// The value with this number, if there is one.
    #[must_use]
    pub const fn from_code(code: u64) -> Option<Self> {
        let mut i = 0;
        while i < Self::ALL.len() {
            if Self::ALL[i].code() == code {
                return Some(Self::ALL[i]);
            }
            i += 1;
        }
        None
    }

    /// Its number in the ABI.
    #[must_use]
    pub const fn code(self) -> u64 {
        self as u64
    }

    /// Its name in the ADR.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ok => "Ok",
            Self::InvalidSyscall => "InvalidSyscall",
            Self::InvalidArgument => "InvalidArgument",
            Self::InvalidAddress => "InvalidAddress",
            Self::InvalidSlot => "InvalidSlot",
            Self::EmptySlot => "EmptySlot",
            Self::WrongType => "WrongType",
            Self::InsufficientRights => "InsufficientRights",
            Self::UndefinedRights => "UndefinedRights",
            Self::RightsNotSubset => "RightsNotSubset",
            Self::BadgeAlreadySet => "BadgeAlreadySet",
            Self::WindowNotSubset => "WindowNotSubset",
            Self::SlotOccupied => "SlotOccupied",
            Self::QuotaExceeded => "QuotaExceeded",
            Self::TransferRefused => "TransferRefused",
            Self::Revoked => "Revoked",
            Self::ObjectDestroyed => "ObjectDestroyed",
            Self::Busy => "Busy",
            Self::AlreadyMapped => "AlreadyMapped",
            Self::Timeout => "Timeout",
            Self::WouldBlock => "WouldBlock",
            Self::InvalidState => "InvalidState",
            Self::NoReplyPending => "NoReplyPending",
            Self::Cancelled => "Cancelled",
            Self::NotReady => "NotReady",
        }
    }
}

/// Kernel object types (ADR 0007, "Kernel objects"). 0 is an empty slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
#[allow(missing_docs)]
pub enum ObjectType {
    Process = 1,
    AddressSpace = 2,
    Thread = 3,
    Endpoint = 4,
    Notification = 5,
    MemoryRegion = 6,
    Irq = 7,
    IoPortRange = 8,
    MmioRegion = 9,
    KernelLog = 10,
}

impl ObjectType {
    /// Every value, in ascending order.
    pub const ALL: &[Self] = &[
        Self::Process,
        Self::AddressSpace,
        Self::Thread,
        Self::Endpoint,
        Self::Notification,
        Self::MemoryRegion,
        Self::Irq,
        Self::IoPortRange,
        Self::MmioRegion,
        Self::KernelLog,
    ];

    /// The value with this number, if there is one.
    #[must_use]
    pub const fn from_code(code: u32) -> Option<Self> {
        let mut i = 0;
        while i < Self::ALL.len() {
            if Self::ALL[i].code() == code {
                return Some(Self::ALL[i]);
            }
            i += 1;
        }
        None
    }

    /// Its number in the ABI.
    #[must_use]
    pub const fn code(self) -> u32 {
        self as u32
    }

    /// Its name in the ADR.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Process => "Process",
            Self::AddressSpace => "AddressSpace",
            Self::Thread => "Thread",
            Self::Endpoint => "Endpoint",
            Self::Notification => "Notification",
            Self::MemoryRegion => "MemoryRegion",
            Self::Irq => "Irq",
            Self::IoPortRange => "IoPortRange",
            Self::MmioRegion => "MmioRegion",
            Self::KernelLog => "KernelLog",
        }
    }
}

/// Rights, by bit number (ADR 0007, "Rights mask").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
#[allow(missing_docs)]
pub enum Right {
    Read = 0,
    Write = 1,
    Execute = 2,
    Send = 3,
    Receive = 4,
    Grant = 5,
    Copy = 6,
    Control = 7,
    Create = 8,
}

impl Right {
    /// Every value, in ascending order.
    pub const ALL: &[Self] = &[
        Self::Read,
        Self::Write,
        Self::Execute,
        Self::Send,
        Self::Receive,
        Self::Grant,
        Self::Copy,
        Self::Control,
        Self::Create,
    ];

    /// The value with this number, if there is one.
    #[must_use]
    pub const fn from_code(code: u32) -> Option<Self> {
        let mut i = 0;
        while i < Self::ALL.len() {
            if Self::ALL[i].code() == code {
                return Some(Self::ALL[i]);
            }
            i += 1;
        }
        None
    }

    /// Its number in the ABI.
    #[must_use]
    pub const fn code(self) -> u32 {
        self as u32
    }

    /// Its name in the ADR.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Read => "READ",
            Self::Write => "WRITE",
            Self::Execute => "EXECUTE",
            Self::Send => "SEND",
            Self::Receive => "RECEIVE",
            Self::Grant => "GRANT",
            Self::Copy => "COPY",
            Self::Control => "CONTROL",
            Self::Create => "CREATE",
        }
    }
}

impl Right {
    /// The right as a mask. `as_map`'s access argument uses the same bits.
    #[must_use]
    pub const fn bit(self) -> u32 {
        1 << self as u32
    }
}

impl ObjectType {
    /// Every right defined for this type: what its original carries. Any
    /// other bit fails with [`Error::UndefinedRights`].
    #[must_use]
    pub const fn defined_rights(self) -> u32 {
        const COPY: u32 = Right::Copy.bit();
        const CONTROL: u32 = Right::Control.bit();
        const READ_WRITE: u32 = Right::Read.bit() | Right::Write.bit();
        const SEND_RECEIVE: u32 = Right::Send.bit() | Right::Receive.bit();
        match self {
            Self::Process => COPY | CONTROL | Right::Create.bit(),
            Self::AddressSpace | Self::Thread | Self::Irq | Self::IoPortRange => COPY | CONTROL,
            Self::Endpoint => COPY | SEND_RECEIVE | Right::Grant.bit(),
            Self::Notification => COPY | SEND_RECEIVE,
            Self::MemoryRegion => COPY | READ_WRITE | Right::Execute.bit(),
            Self::MmioRegion | Self::KernelLog => COPY | READ_WRITE,
        }
    }
}

/// Process states (ADR 0008, "Process lifecycle").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u64)]
#[allow(missing_docs)]
pub enum ProcessState {
    Created = 0,
    Running = 1,
    Faulted = 2,
    Dead = 3,
}

impl ProcessState {
    /// Every value, in ascending order.
    pub const ALL: &[Self] = &[Self::Created, Self::Running, Self::Faulted, Self::Dead];

    /// The value with this number, if there is one.
    #[must_use]
    pub const fn from_code(code: u64) -> Option<Self> {
        let mut i = 0;
        while i < Self::ALL.len() {
            if Self::ALL[i].code() == code {
                return Some(Self::ALL[i]);
            }
            i += 1;
        }
        None
    }

    /// Its number in the ABI.
    #[must_use]
    pub const fn code(self) -> u64 {
        self as u64
    }

    /// Its name in the ADR.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Created => "Created",
            Self::Running => "Running",
            Self::Faulted => "Faulted",
            Self::Dead => "Dead",
        }
    }
}

/// Labels of kernel reports (ADR 0008, "Reports"). Only a message with
/// [`MSG_FLAG_KERNEL`] set is one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u64)]
#[allow(missing_docs)]
pub enum ReportLabel {
    Fault = 1,
    Exit = 2,
}

impl ReportLabel {
    /// Every value, in ascending order.
    pub const ALL: &[Self] = &[Self::Fault, Self::Exit];

    /// The value with this number, if there is one.
    #[must_use]
    pub const fn from_code(code: u64) -> Option<Self> {
        let mut i = 0;
        while i < Self::ALL.len() {
            if Self::ALL[i].code() == code {
                return Some(Self::ALL[i]);
            }
            i += 1;
        }
        None
    }

    /// Its number in the ABI.
    #[must_use]
    pub const fn code(self) -> u64 {
        self as u64
    }

    /// Its name in the ADR.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Fault => "FAULT",
            Self::Exit => "EXIT",
        }
    }
}

/// Data words in a FAULT report: cause, vector, CPU error code, `RIP`,
/// faulting address, thread index.
pub const FAULT_WORDS: usize = 6;
/// Data words in an EXIT report: cause, status.
pub const EXIT_WORDS: usize = 2;
/// FAULT word 0: a CPU exception, the only cause in v0.
pub const FAULT_CAUSE_EXCEPTION: u64 = 1;

/// Why a process ended: EXIT word 0, and `proc_status` r1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u64)]
pub enum ExitCause {
    /// It called `proc_exit`.
    Exited = 1,
    /// `proc_kill`.
    Killed = 2,
    /// Its `Process` object was destroyed.
    Destroyed = 3,
}

impl ExitCause {
    /// Every value, in ascending order.
    pub const ALL: &[Self] = &[Self::Exited, Self::Killed, Self::Destroyed];

    /// The value with this number, if there is one.
    #[must_use]
    pub const fn from_code(code: u64) -> Option<Self> {
        let mut i = 0;
        while i < Self::ALL.len() {
            if Self::ALL[i].code() == code {
                return Some(Self::ALL[i]);
            }
            i += 1;
        }
        None
    }

    /// Its number in the ABI.
    #[must_use]
    pub const fn code(self) -> u64 {
        self as u64
    }

    /// Its name in the ADR.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Exited => "Exited",
            Self::Killed => "Killed",
            Self::Destroyed => "Destroyed",
        }
    }
}

/// Entropy states (ADR 0008, "Entropy").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u64)]
#[allow(missing_docs)]
pub enum EntropyState {
    NotReady = 0,
    Ready = 1,
    Unavailable = 2,
    TestDeterministic = 3,
}

impl EntropyState {
    /// Every value, in ascending order.
    pub const ALL: &[Self] = &[
        Self::NotReady,
        Self::Ready,
        Self::Unavailable,
        Self::TestDeterministic,
    ];

    /// The value with this number, if there is one.
    #[must_use]
    pub const fn from_code(code: u64) -> Option<Self> {
        let mut i = 0;
        while i < Self::ALL.len() {
            if Self::ALL[i].code() == code {
                return Some(Self::ALL[i]);
            }
            i += 1;
        }
        None
    }

    /// Its number in the ABI.
    #[must_use]
    pub const fn code(self) -> u64 {
        self as u64
    }

    /// Its name in the ADR.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::NotReady => "NotReady",
            Self::Ready => "Ready",
            Self::Unavailable => "Unavailable",
            Self::TestDeterministic => "TestDeterministic",
        }
    }
}

/// Well-known slots in a new process's table (ADR 0008). A convention
/// between creators and `fzkml-runtime`; the kernel does not enforce it.
pub mod slot {
    /// Always empty; "no capability".
    pub const NONE: u32 = 0;
    /// The process's own `Process`.
    pub const PROCESS: u32 = 1;
    /// Its own `AddressSpace`.
    pub const ADDRESS_SPACE: u32 = 2;
    /// Its first `Thread`.
    pub const THREAD: u32 = 3;
    /// `KernelLog`.
    pub const LOG: u32 = 4;
    /// An endpoint to its supervisor.
    pub const SUPERVISOR: u32 = 5;
    /// The first slot described only by StartInfo entries. The slots
    /// between [`SUPERVISOR`] and this one are reserved.
    pub const FIRST_DESCRIBED: u32 = 16;
}
