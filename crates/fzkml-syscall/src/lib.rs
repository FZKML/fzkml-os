//! The system call dispatcher (KOS-304), as a function on registers.
//!
//! [`handle`] takes the registers a user thread made the call with and leaves
//! in them what the thread gets back (ADR 0008, "Syscall convention"). It
//! checks what it can by itself, in the ADR's order: the number, the unused
//! argument registers and the width of the used ones. Then it asks the
//! [`Kernel`] for the rest.
//!
//! No input makes it panic.
#![cfg_attr(not(test), no_std)]

pub mod fuzz;

use fzkml_abi::{EntropyState, Error, MAX_ENTROPY, Syscall};

/// The registers of the convention, in the order the kernel's entry code
/// stores them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Registers {
    /// The number; on return the status.
    pub rax: u64,
    /// a0 and r0.
    pub rdi: u64,
    /// a1 and r1.
    pub rsi: u64,
    /// a2 and r2.
    pub rdx: u64,
    /// a3 and r3.
    pub r10: u64,
    /// a4.
    pub r8: u64,
    /// a5.
    pub r9: u64,
}

/// What the dispatcher needs from the kernel, all for the calling thread.
pub trait Kernel {
    /// Carry out a call that needs a capability, or a pending reply. The
    /// argument registers have their right widths, and the unused ones are
    /// zero; every other check of ADR 0008's order is the kernel's.
    ///
    /// # Errors
    ///
    /// The first check that failed. Nothing has changed then.
    fn capability_call(&mut self, call: Syscall, args: &[u64; 6]) -> Result<[u64; 4], Error>;

    /// Let threads of the same priority run.
    fn yield_now(&mut self);

    /// End the calling process. The thread does not return to user code.
    fn exit(&mut self, status: u64);

    /// Nanoseconds since the clock started.
    fn now_ns(&mut self) -> u64;

    /// The state of the kernel's generator.
    fn entropy_state(&mut self) -> EntropyState;

    /// Fill `buf` from the generator, which is `Ready` or
    /// `TestDeterministic`.
    ///
    /// # Errors
    ///
    /// `NotReady` if it could not fill all of it.
    fn entropy_fill(&mut self, buf: &mut [u8]) -> Result<(), Error>;

    /// Whether all of `[addr, addr + len)` is user memory the caller can
    /// write.
    fn user_can_write(&mut self, addr: u64, len: usize) -> bool;

    /// Copy to user memory that [`user_can_write`](Self::user_can_write).
    ///
    /// # Errors
    ///
    /// `InvalidAddress` if the memory changed since it was checked.
    fn copy_to_user(&mut self, addr: u64, bytes: &[u8]) -> Result<(), Error>;
}

/// Carry out the system call in `regs`, and leave in them what the caller
/// gets back: the status in RAX; the results the call names, or zeros for
/// them if it failed; every other register as it was.
pub fn handle(kernel: &mut dyn Kernel, regs: &mut Registers) {
    let Some(call) = Syscall::from_code(regs.rax) else {
        regs.rax = Error::InvalidSyscall.code();
        return;
    };
    let args = [regs.rdi, regs.rsi, regs.rdx, regs.r10, regs.r8, regs.r9];
    let (status, results) = match dispatch(kernel, call, &args) {
        Ok(results) => (Error::Ok, results),
        Err(e) => (e, [0; 4]),
    };
    regs.rax = status.code();
    let out = [&mut regs.rdi, &mut regs.rsi, &mut regs.rdx, &mut regs.r10];
    for (r, v) in out.into_iter().zip(results).take(call.result_count()) {
        *r = v;
    }
}

fn dispatch(kernel: &mut dyn Kernel, call: Syscall, args: &[u64; 6]) -> Result<[u64; 4], Error> {
    for (i, &a) in args.iter().enumerate() {
        let bits = if i < call.arg_count() {
            call.arg_bits(i)
        } else {
            0
        };
        if bits < 64 && a >> bits != 0 {
            return Err(Error::InvalidArgument);
        }
    }
    match call {
        Syscall::ThreadYield => {
            kernel.yield_now();
            Ok([0; 4])
        }
        Syscall::ProcExit => {
            kernel.exit(args[0]);
            Ok([0; 4])
        }
        Syscall::TimeMonotonic => Ok([kernel.now_ns(), 0, 0, 0]),
        Syscall::EntropyStatus => Ok([kernel.entropy_state().code(), 0, 0, 0]),
        Syscall::EntropyGet => entropy_get(kernel, args[0], args[1]),
        // Written out, so that a new call must be placed here.
        Syscall::CapCopy
        | Syscall::CapMint
        | Syscall::CapMove
        | Syscall::CapDelete
        | Syscall::CapRevoke
        | Syscall::CapIdentify
        | Syscall::ObjCreate
        | Syscall::ProcCreate
        | Syscall::ProcKill
        | Syscall::ProcStatus
        | Syscall::ThreadConfigure
        | Syscall::ThreadStart
        | Syscall::ThreadSuspend
        | Syscall::ThreadResume
        | Syscall::ThreadSetPriority
        | Syscall::AsMap
        | Syscall::AsUnmap
        | Syscall::EpSend
        | Syscall::EpCall
        | Syscall::EpRecv
        | Syscall::EpReply
        | Syscall::EpReplyRecv
        | Syscall::NtfnSignal
        | Syscall::NtfnWait
        | Syscall::NtfnPoll
        | Syscall::IrqBind
        | Syscall::IrqAck
        | Syscall::IoportEnable
        | Syscall::IoportDisable
        | Syscall::LogWrite
        | Syscall::LogRead => kernel.capability_call(call, args),
    }
}

/// Fill the whole buffer, or fail and write nothing.
fn entropy_get(kernel: &mut dyn Kernel, addr: u64, len: u64) -> Result<[u64; 4], Error> {
    let mut buf = [0; MAX_ENTROPY];
    let buf = usize::try_from(len)
        .ok()
        .and_then(|len| buf.get_mut(..len))
        .ok_or(Error::InvalidArgument)?;
    if !kernel.user_can_write(addr, buf.len()) {
        return Err(Error::InvalidAddress);
    }
    match kernel.entropy_state() {
        EntropyState::NotReady | EntropyState::Unavailable => return Err(Error::NotReady),
        EntropyState::Ready | EntropyState::TestDeterministic => {}
    }
    kernel.entropy_fill(buf)?;
    kernel.copy_to_user(addr, buf)?;
    Ok([0; 4])
}
