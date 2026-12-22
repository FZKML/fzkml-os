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

/// An enum of numbered values, with lookup by number and the ADR's name.
macro_rules! codes {
    ($(#[$meta:meta])* $name:ident: $repr:ty { $($variant:ident = $value:literal $adr:literal,)* }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr($repr)]
        #[allow(missing_docs)]
        pub enum $name { $($variant = $value,)* }

        impl $name {
            /// Every value, in ascending order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];

            /// The value with this number, if there is one.
            #[must_use]
            pub const fn from_code(code: $repr) -> Option<Self> {
                match code { $($value => Some(Self::$variant),)* _ => None }
            }

            /// Its number in the ABI.
            #[must_use]
            pub const fn code(self) -> $repr { self as $repr }

            /// Its name in the ADR.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $adr,)* }
            }
        }
    };
}

codes! {
    /// Syscall numbers, passed in `RAX` (ADR 0008, "Syscall numbers").
    Syscall: u64 {
        CapCopy = 1 "cap_copy",
        CapMint = 2 "cap_mint",
        CapMove = 3 "cap_move",
        CapDelete = 4 "cap_delete",
        CapRevoke = 5 "cap_revoke",
        CapIdentify = 6 "cap_identify",
        ObjCreate = 16 "obj_create",
        ProcCreate = 17 "proc_create",
        ProcKill = 18 "proc_kill",
        ProcStatus = 19 "proc_status",
        ProcExit = 20 "proc_exit",
        ThreadConfigure = 24 "thread_configure",
        ThreadStart = 25 "thread_start",
        ThreadSuspend = 26 "thread_suspend",
        ThreadResume = 27 "thread_resume",
        ThreadSetPriority = 28 "thread_set_priority",
        ThreadYield = 29 "thread_yield",
        AsMap = 32 "as_map",
        AsUnmap = 33 "as_unmap",
        EpSend = 40 "ep_send",
        EpCall = 41 "ep_call",
        EpRecv = 42 "ep_recv",
        EpReply = 43 "ep_reply",
        EpReplyRecv = 44 "ep_reply_recv",
        NtfnSignal = 48 "ntfn_signal",
        NtfnWait = 49 "ntfn_wait",
        NtfnPoll = 50 "ntfn_poll",
        IrqBind = 56 "irq_bind",
        IrqAck = 57 "irq_ack",
        IoportEnable = 58 "ioport_enable",
        IoportDisable = 59 "ioport_disable",
        LogWrite = 64 "log_write",
        LogRead = 65 "log_read",
        TimeMonotonic = 72 "time_monotonic",
        EntropyStatus = 73 "entropy_status",
        EntropyGet = 74 "entropy_get",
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

codes! {
    /// The status in `RAX` on return (ADR 0008, "Error codes"). `Ok` is
    /// success.
    Error: u64 {
        Ok = 0 "Ok",
        InvalidSyscall = 1 "InvalidSyscall",
        InvalidArgument = 2 "InvalidArgument",
        InvalidAddress = 3 "InvalidAddress",
        InvalidSlot = 4 "InvalidSlot",
        EmptySlot = 5 "EmptySlot",
        WrongType = 6 "WrongType",
        InsufficientRights = 7 "InsufficientRights",
        UndefinedRights = 8 "UndefinedRights",
        RightsNotSubset = 9 "RightsNotSubset",
        BadgeAlreadySet = 10 "BadgeAlreadySet",
        WindowNotSubset = 11 "WindowNotSubset",
        SlotOccupied = 12 "SlotOccupied",
        QuotaExceeded = 13 "QuotaExceeded",
        TransferRefused = 14 "TransferRefused",
        Revoked = 15 "Revoked",
        ObjectDestroyed = 16 "ObjectDestroyed",
        Busy = 17 "Busy",
        AlreadyMapped = 18 "AlreadyMapped",
        Timeout = 19 "Timeout",
        WouldBlock = 20 "WouldBlock",
        InvalidState = 21 "InvalidState",
        NoReplyPending = 22 "NoReplyPending",
        Cancelled = 23 "Cancelled",
        NotReady = 24 "NotReady",
    }
}

codes! {
    /// Kernel object types (ADR 0007, "Kernel objects"). 0 is an empty slot.
    ObjectType: u32 {
        Process = 1 "Process",
        AddressSpace = 2 "AddressSpace",
        Thread = 3 "Thread",
        Endpoint = 4 "Endpoint",
        Notification = 5 "Notification",
        MemoryRegion = 6 "MemoryRegion",
        Irq = 7 "Irq",
        IoPortRange = 8 "IoPortRange",
        MmioRegion = 9 "MmioRegion",
        KernelLog = 10 "KernelLog",
    }
}

codes! {
    /// Rights, by bit number (ADR 0007, "Rights mask").
    Right: u32 {
        Read = 0 "READ",
        Write = 1 "WRITE",
        Execute = 2 "EXECUTE",
        Send = 3 "SEND",
        Receive = 4 "RECEIVE",
        Grant = 5 "GRANT",
        Copy = 6 "COPY",
        Control = 7 "CONTROL",
        Create = 8 "CREATE",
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

codes! {
    /// Process states (ADR 0008, "Process lifecycle").
    ProcessState: u64 {
        Created = 0 "Created",
        Running = 1 "Running",
        Faulted = 2 "Faulted",
        Dead = 3 "Dead",
    }
}

codes! {
    /// Labels of kernel reports (ADR 0008, "Reports"). Only a message with
    /// [`MSG_FLAG_KERNEL`] set is one.
    ReportLabel: u64 {
        Fault = 1 "FAULT",
        Exit = 2 "EXIT",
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

codes! {
    /// Entropy states (ADR 0008, "Entropy").
    EntropyState: u64 {
        NotReady = 0 "NotReady",
        Ready = 1 "Ready",
        Unavailable = 2 "Unavailable",
        TestDeterministic = 3 "TestDeterministic",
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
