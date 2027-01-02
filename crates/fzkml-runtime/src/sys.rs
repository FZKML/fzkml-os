//! The system calls (ADR 0008, "Syscall numbers"), one function each. IPC is in
//! [`crate::ipc`], because it goes through the thread's buffer.
//!
//! A function is `unsafe` if the call can change this process's memory map or
//! where its threads run. The others can fail, but not break Rust's rules:
//! the kernel checks every slot, address and number.
//!
//! Memory that this process refers to depends on capabilities in slots that
//! safe code knows. So the safe calls neither move such a capability away, where
//! it could be deleted, nor give anyone else the right to write that memory.
//! See `movable` and `copyable`.

use fzkml_abi::{EntropyState, Error, IDENTIFY_ORIGINAL, ObjectType, ProcessState, Right, Syscall};

use crate::arch::syscall;

/// A slot of this process's capability table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Slot(pub u32);

impl From<Slot> for u64 {
    fn from(s: Slot) -> u64 {
        u64::from(s.0)
    }
}

/// Where a new capability goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A slot of this process.
    Own(Slot),
    /// A slot of the process this one holds with `CONTROL`.
    In(Slot, Slot),
}

impl Place {
    fn args(self) -> [u64; 2] {
        match self {
            Place::Own(slot) => [0, slot.into()],
            Place::In(process, slot) => [process.into(), slot.into()],
        }
    }
}

/// What `cap_identify` tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The object's type.
    pub kind: ObjectType,
    /// Rights.
    pub rights: u32,
    /// Whether the object ends with this capability.
    pub original: bool,
    /// The badge, or the window's offset.
    pub badge: u64,
    /// The window's length.
    pub window: u64,
}

/// What `proc_status` tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    /// How far it is.
    pub state: ProcessState,
    /// An [`fzkml_abi::ExitCause`] code, once it is dead.
    pub cause: u64,
    /// Its exit status.
    pub exit: u64,
}

impl Identity {
    /// Whether safe code may move it to another slot or process, which may then
    /// delete it.
    ///
    /// Not a process, address space or thread: [`Running`] and others delete or
    /// use what is in the slot they remember. Of memory, only what this process
    /// never has references to: they are made only through originals
    /// ([`Loan`]) and through capabilities without `WRITE` (the initramfs,
    /// [`Memory::input`]).
    ///
    /// [`Running`]: crate::spawn::Running
    /// [`Loan`]: crate::memory::Loan
    /// [`Memory::input`]: crate::memory::Memory::input
    pub(crate) fn movable(&self) -> bool {
        match self.kind {
            ObjectType::Endpoint
            | ObjectType::Notification
            | ObjectType::KernelLog
            | ObjectType::Irq
            | ObjectType::IoPortRange => true,
            ObjectType::MemoryRegion => !self.original && self.rights & Right::Write.bit() != 0,
            ObjectType::Process
            | ObjectType::AddressSpace
            | ObjectType::Thread
            | ObjectType::MmioRegion => false,
        }
    }

    /// Whether safe code may copy it with these rights. Not an original region
    /// with `WRITE`: [`Loan::take_back`] relies on nobody else having that.
    ///
    /// [`Loan::take_back`]: crate::memory::Loan::take_back
    pub(crate) fn copyable(&self, rights: u32) -> bool {
        self.kind != ObjectType::MemoryRegion
            || !self.original
            || self.rights & rights & Right::Write.bit() == 0
    }
}

fn args<const N: usize>(given: [u64; N]) -> [u64; 6] {
    const { assert!(N <= 6) };
    let mut all = [0; 6];
    all[..N].copy_from_slice(&given);
    all
}

/// Copy a capability, with some or all of its rights. An original region is not
/// copied with `WRITE`: that fails with `InsufficientRights`. To share memory,
/// use [`Memory::loan`](crate::memory::Memory::loan).
#[allow(unsafe_code)]
pub fn cap_copy(from: Slot, to: Place, rights: u32) -> Result<(), Error> {
    if !cap_identify(from)?.copyable(rights) {
        return Err(Error::InsufficientRights);
    }
    // SAFETY: nobody gets to write what this process may refer to.
    unsafe { cap_copy_any(from, to, rights) }
}

/// Copy any capability.
///
/// # Safety
///
/// If it is a region that this process has references to, nobody may write it
/// through the copy while they exist.
#[allow(unsafe_code)]
pub(crate) unsafe fn cap_copy_any(from: Slot, to: Place, rights: u32) -> Result<(), Error> {
    let [process, slot] = to.args();
    let a = args([from.into(), process, slot, rights.into()]);
    // SAFETY: changes capability tables only; the caller promises the rest.
    unsafe { syscall(Syscall::CapCopy, a) }.map(|_| ())
}

/// Copy a capability to an endpoint or a notification with a badge.
#[allow(unsafe_code)]
pub fn cap_mint_badge(from: Slot, to: Place, rights: u32, badge: u64) -> Result<(), Error> {
    let [process, slot] = to.args();
    let a = [from.into(), process, slot, rights.into(), badge, 0];
    // SAFETY: changes capability tables only. A region has no badge, so this is
    // no way to copy one.
    unsafe { syscall(Syscall::CapMint, a) }.map(|_| ())
}

/// Copy a capability to part of a region or port range. As with [`cap_copy`],
/// not to an original region with `WRITE`.
#[allow(unsafe_code)]
pub fn cap_mint_window(
    from: Slot,
    to: Place,
    rights: u32,
    offset: u64,
    length: u64,
) -> Result<(), Error> {
    if length == 0 {
        // The kernel would take the offset for a badge.
        return Err(Error::WindowNotSubset);
    }
    if !cap_identify(from)?.copyable(rights) {
        return Err(Error::InsufficientRights);
    }
    let [process, slot] = to.args();
    let a = [from.into(), process, slot, rights.into(), offset, length];
    // SAFETY: changes capability tables only, and nobody gets to write what this
    // process may refer to.
    unsafe { syscall(Syscall::CapMint, a) }.map(|_| ())
}

/// Move a capability. This process may depend on where a process, address space
/// or thread is, and on memory that is mapped through a region, so those stay:
/// that fails with `WrongType`. Only a region that is not the original and has
/// `WRITE` can go, as one that was lent.
#[allow(unsafe_code)]
pub fn cap_move(from: Slot, to: Place) -> Result<(), Error> {
    if !cap_identify(from)?.movable() {
        return Err(Error::WrongType);
    }
    let [process, slot] = to.args();
    // SAFETY: changes capability tables only, and nothing of this process
    // depends on this capability.
    unsafe { syscall(Syscall::CapMove, args([from.into(), process, slot])) }.map(|_| ())
}

/// Delete a capability and all derived from it. With an original, its object
/// ends.
///
/// # Safety
///
/// This unmaps what was mapped through any of them: nothing in this process
/// may still use that memory. If it ends a thread of this process, nothing may
/// depend on what that thread would have done.
#[allow(unsafe_code)]
pub unsafe fn cap_delete(slot: Slot) -> Result<(), Error> {
    // SAFETY: the caller's promise.
    unsafe { syscall(Syscall::CapDelete, args([slot.into()])) }.map(|_| ())
}

/// Delete an endpoint, notification or log capability and all derived from it.
/// Any other fails with `WrongType`. No memory depends on these, so this is
/// safe, unlike [`cap_delete`].
#[allow(unsafe_code)]
pub fn release(slot: Slot) -> Result<(), Error> {
    match cap_identify(slot)?.kind {
        // SAFETY: nothing is unmapped and no thread stops for good.
        ObjectType::Endpoint | ObjectType::Notification | ObjectType::KernelLog => unsafe {
            cap_delete(slot)
        },
        _ => Err(Error::WrongType),
    }
}

/// Delete all that is derived from a capability, but not the capability.
///
/// # Safety
///
/// As for [`cap_delete`].
#[allow(unsafe_code)]
pub unsafe fn cap_revoke(slot: Slot) -> Result<(), Error> {
    // SAFETY: the caller's promise.
    unsafe { syscall(Syscall::CapRevoke, args([slot.into()])) }.map(|_| ())
}

/// What a slot holds.
#[allow(unsafe_code)]
pub fn cap_identify(slot: Slot) -> Result<Identity, Error> {
    // SAFETY: changes nothing.
    let [kind, rights, badge, window] =
        unsafe { syscall(Syscall::CapIdentify, args([slot.into()])) }?;
    Ok(Identity {
        kind: u32::try_from(kind)
            .ok()
            .and_then(ObjectType::from_code)
            .ok_or(Error::InvalidSyscall)?,
        rights: rights as u32,
        original: rights & IDENTIFY_ORIGINAL != 0,
        badge,
        window,
    })
}

/// Create a thread, endpoint, notification or region of `pages`, paid for by
/// `process`.
#[allow(unsafe_code)]
pub fn obj_create(process: Slot, kind: ObjectType, to: Slot, pages: u64) -> Result<(), Error> {
    let a = args([process.into(), kind.code().into(), to.into(), pages]);
    // SAFETY: a new object is not mapped and does not run.
    unsafe { syscall(Syscall::ObjCreate, a) }.map(|_| ())
}

/// Create a process, which holds nothing and runs nothing yet. Its reports go
/// to `reports`.
#[allow(unsafe_code)]
pub fn proc_create(
    parent: Slot,
    reports: Slot,
    to: Slot,
    space_to: Slot,
    quota: u64,
    table_slots: u32,
) -> Result<(), Error> {
    let a = [
        parent.into(),
        reports.into(),
        to.into(),
        space_to.into(),
        quota,
        table_slots.into(),
    ];
    // SAFETY: changes nothing of this process's but its table and quota.
    unsafe { syscall(Syscall::ProcCreate, a) }.map(|_| ())
}

/// End a process.
#[allow(unsafe_code)]
pub fn proc_kill(process: Slot) -> Result<(), Error> {
    // SAFETY: another process's memory is not ours, and if it is this one,
    // nothing of it runs any more.
    unsafe { syscall(Syscall::ProcKill, args([process.into()])) }.map(|_| ())
}

/// How a process is.
#[allow(unsafe_code)]
pub fn proc_status(process: Slot) -> Result<Status, Error> {
    // SAFETY: changes nothing.
    let [state, cause, exit, _] = unsafe { syscall(Syscall::ProcStatus, args([process.into()])) }?;
    Ok(Status {
        state: ProcessState::from_code(state).ok_or(Error::InvalidSyscall)?,
        cause,
        exit,
    })
}

/// End this process.
#[allow(unsafe_code)]
pub fn proc_exit(status: u64) -> ! {
    loop {
        // SAFETY: nothing of this process runs any more. It does not return.
        let _ = unsafe { syscall(Syscall::ProcExit, args([status])) };
    }
}

/// Set where a thread that does not run enters, with which stack, IPC buffer
/// and argument.
///
/// # Safety
///
/// If the thread is of this process, code at `entry` must be sound to run with
/// that stack and argument, next to the threads there are.
#[allow(unsafe_code)]
pub unsafe fn thread_configure(
    thread: Slot,
    entry: u64,
    stack: u64,
    ipc_buffer: u64,
    argument: u64,
) -> Result<(), Error> {
    let a = args([thread.into(), entry, stack, ipc_buffer, argument]);
    // SAFETY: the caller's promise.
    unsafe { syscall(Syscall::ThreadConfigure, a) }.map(|_| ())
}

/// Start a configured thread.
#[allow(unsafe_code)]
pub fn thread_start(thread: Slot) -> Result<(), Error> {
    // SAFETY: `thread_configure`'s caller promised that it may run.
    unsafe { syscall(Syscall::ThreadStart, args([thread.into()])) }.map(|_| ())
}

/// Stop a thread until it is resumed.
#[allow(unsafe_code)]
pub fn thread_suspend(thread: Slot) -> Result<(), Error> {
    // SAFETY: a thread that waits is always possible.
    unsafe { syscall(Syscall::ThreadSuspend, args([thread.into()])) }.map(|_| ())
}

/// Let a suspended thread go on.
#[allow(unsafe_code)]
pub fn thread_resume(thread: Slot) -> Result<(), Error> {
    // SAFETY: as for `thread_start`.
    unsafe { syscall(Syscall::ThreadResume, args([thread.into()])) }.map(|_| ())
}

/// Set a thread's priority, at most to the caller's own.
#[allow(unsafe_code)]
pub fn thread_set_priority(thread: Slot, priority: u8) -> Result<(), Error> {
    let a = args([thread.into(), priority.into()]);
    // SAFETY: changes only when it runs.
    unsafe { syscall(Syscall::ThreadSetPriority, a) }.map(|_| ())
}

/// Let another thread of the same priority run.
#[allow(unsafe_code)]
pub fn thread_yield() {
    // SAFETY: changes only when this one runs. It cannot fail.
    let _ = unsafe { syscall(Syscall::ThreadYield, args([])) };
}

/// Map `pages` pages of a region, from `offset` pages into its window, at
/// `at`. `access` is made of the bits of [`fzkml_abi::Right`].
///
/// # Safety
///
/// If the address space is this process's: whoever else can write the region
/// must not do so while Rust references to it exist, nor may its capability be
/// deleted or revoked while the mapping is used.
#[allow(unsafe_code)]
pub unsafe fn as_map(
    space: Slot,
    region: Slot,
    at: u64,
    offset: u64,
    pages: u64,
    access: u32,
) -> Result<(), Error> {
    let a = [
        space.into(),
        region.into(),
        at,
        offset,
        pages,
        access.into(),
    ];
    // SAFETY: the caller's promise. It never replaces a mapping.
    unsafe { syscall(Syscall::AsMap, a) }.map(|_| ())
}

/// Unmap what is mapped in a range.
///
/// # Safety
///
/// Nothing in this process may still use it, if the space is its own.
#[allow(unsafe_code)]
pub unsafe fn as_unmap(space: Slot, at: u64, pages: u64) -> Result<(), Error> {
    // SAFETY: the caller's promise.
    unsafe { syscall(Syscall::AsUnmap, args([space.into(), at, pages])) }.map(|_| ())
}

/// Signal a notification with the capability's badge.
#[allow(unsafe_code)]
pub fn ntfn_signal(ntfn: Slot) -> Result<(), Error> {
    // SAFETY: changes the notification only.
    unsafe { syscall(Syscall::NtfnSignal, args([ntfn.into()])) }.map(|_| ())
}

/// Wait for signals, at most `timeout` nanoseconds, and clear them.
#[allow(unsafe_code)]
pub fn ntfn_wait(ntfn: Slot, timeout: u64) -> Result<u64, Error> {
    // SAFETY: changes the notification only.
    unsafe { syscall(Syscall::NtfnWait, args([ntfn.into(), timeout])) }.map(|r| r[0])
}

/// The signals there are, or 0, and clear them.
#[allow(unsafe_code)]
pub fn ntfn_poll(ntfn: Slot) -> Result<u64, Error> {
    // SAFETY: changes the notification only.
    unsafe { syscall(Syscall::NtfnPoll, args([ntfn.into()])) }.map(|r| r[0])
}

/// Have an interrupt signal a notification, or nothing any more.
#[allow(unsafe_code)]
pub fn irq_bind(irq: Slot, ntfn: Option<Slot>) -> Result<(), Error> {
    let a = args([irq.into(), ntfn.map_or(0, u64::from)]);
    // SAFETY: changes the interrupt's binding only.
    unsafe { syscall(Syscall::IrqBind, a) }.map(|_| ())
}

/// Let an interrupt come again.
#[allow(unsafe_code)]
pub fn irq_ack(irq: Slot) -> Result<(), Error> {
    // SAFETY: changes the interrupt's mask only.
    unsafe { syscall(Syscall::IrqAck, args([irq.into()])) }.map(|_| ())
}

/// Allow this process `count` ports from `first`, an offset in the window.
#[allow(unsafe_code)]
pub fn ioport_enable(ports: Slot, first: u16, count: u32) -> Result<(), Error> {
    let a = args([ports.into(), first.into(), count.into()]);
    // SAFETY: only allows port instructions, which are unsafe themselves.
    unsafe { syscall(Syscall::IoportEnable, a) }.map(|_| ())
}

/// Take back the ports enabled through this capability.
#[allow(unsafe_code)]
pub fn ioport_disable(ports: Slot) -> Result<(), Error> {
    // SAFETY: as for `ioport_enable`.
    unsafe { syscall(Syscall::IoportDisable, args([ports.into()])) }.map(|_| ())
}

/// Append one record to the kernel's log.
#[allow(unsafe_code)]
pub fn log_write(log: Slot, record: &[u8]) -> Result<(), Error> {
    let a = args([log.into(), record.as_ptr() as u64, record.len() as u64]);
    // SAFETY: only reads `record`.
    unsafe { syscall(Syscall::LogWrite, a) }.map(|_| ())
}

/// Read the kernel's log from `cursor`: the bytes read, and the next cursor.
#[allow(unsafe_code)]
pub fn log_read(log: Slot, into: &mut [u8], cursor: u64) -> Result<(usize, u64), Error> {
    let at = into.as_mut_ptr() as u64;
    let a = args([log.into(), at, into.len() as u64, cursor]);
    // SAFETY: only writes `into`, which is borrowed for the call.
    let [read, next, ..] = unsafe { syscall(Syscall::LogRead, a) }?;
    Ok(((read as usize).min(into.len()), next))
}

/// Nanoseconds since some moment before this process started.
#[allow(unsafe_code)]
#[must_use]
pub fn time_monotonic() -> u64 {
    // SAFETY: changes nothing. It cannot fail.
    unsafe { syscall(Syscall::TimeMonotonic, args([])) }.map_or(0, |r| r[0])
}

/// Whether there is entropy.
#[allow(unsafe_code)]
#[must_use]
pub fn entropy_status() -> EntropyState {
    // SAFETY: changes nothing. It cannot fail; a state this version does not
    // know is no reason to trust the source.
    unsafe { syscall(Syscall::EntropyStatus, args([])) }
        .ok()
        .and_then(|r| EntropyState::from_code(r[0]))
        .unwrap_or(EntropyState::Unavailable)
}

/// Fill `into`, at most [`fzkml_abi::MAX_ENTROPY`] bytes, with random ones. On
/// an error it must not be used.
#[allow(unsafe_code)]
pub fn entropy_get(into: &mut [u8]) -> Result<(), Error> {
    let a = args([into.as_mut_ptr() as u64, into.len() as u64]);
    // SAFETY: only writes `into`, which is borrowed for the call.
    unsafe { syscall(Syscall::EntropyGet, a) }.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(kind: ObjectType, rights: u32, original: bool) -> Identity {
        Identity {
            kind,
            rights,
            original,
            badge: 0,
            window: 1,
        }
    }

    const READ: u32 = Right::Read.bit();
    const WRITE: u32 = Right::Write.bit();
    const ALL: u32 = u32::MAX;

    #[test]
    fn what_this_process_depends_on_stays_where_it_is() {
        for &kind in ObjectType::ALL {
            let may = match kind {
                ObjectType::Endpoint
                | ObjectType::Notification
                | ObjectType::KernelLog
                | ObjectType::Irq
                | ObjectType::IoPortRange => [true; 2],
                // A lent one can go, its original cannot.
                ObjectType::MemoryRegion => [true, false],
                _ => [false; 2],
            };
            let got = [false, true].map(|original| held(kind, ALL, original).movable());
            assert_eq!(got, may, "{kind:?}");
        }
        // The initramfs, and what a supervisor gives to read.
        assert!(!held(ObjectType::MemoryRegion, ALL & !WRITE, false).movable());
    }

    #[test]
    fn nobody_else_gets_to_write_an_original_region() {
        for &kind in ObjectType::ALL {
            let region = kind == ObjectType::MemoryRegion;
            assert_eq!(held(kind, ALL, true).copyable(ALL), !region, "{kind:?}");
            assert_eq!(held(kind, ALL, true).copyable(WRITE), !region, "{kind:?}");
            assert!(held(kind, ALL, true).copyable(READ), "{kind:?}");
            assert!(held(kind, ALL, false).copyable(ALL), "{kind:?}");
        }
        assert!(held(ObjectType::MemoryRegion, READ, true).copyable(ALL));
    }
}
