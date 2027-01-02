//! The `syscall` instruction (KOS-304): its entry and return, and what the
//! dispatcher in `fzkml-syscall` asks of the kernel.
//!
//! `syscall` leaves the user stack pointer in RSP and masks the flags in
//! [`FLAGS_CLEARED`], interrupts among them. The entry moves to the thread's
//! kernel stack, saves the registers of the convention there, and only then
//! lets interrupts in. The callee-saved registers need no saving: compiled
//! code and the thread switch keep them.
//!
//! The two words the entry uses are one CPU's; SMP needs them per CPU
//! (KOS-211).
//!
//! Calls that need a capability are in `caps.rs`.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use fzkml_abi::{EntropyState, Error, Syscall};
use fzkml_syscall::{Kernel, Registers};

use crate::{apic, caps, clock, cpu, entropy, irq, process, sched, usercopy, vm};

const MSR_EFER: u32 = 0xC000_0080;
const MSR_STAR: u32 = 0xC000_0081;
const MSR_LSTAR: u32 = 0xC000_0082;
const MSR_SFMASK: u32 = 0xC000_0084;
const EFER_SCE: u64 = 1;

const KERNEL_CS: u64 = 0x08;
/// `sysretq` loads SS from this plus 8 and CS from this plus 16.
const SYSRET_BASE: u64 = 0x13;
const _: () = assert!(SYSRET_BASE + 8 == cpu::USER_DS as u64);
const _: () = assert!(SYSRET_BASE + 16 == cpu::USER_CS as u64);

const RFLAGS_TF: u64 = 1 << 8;
const RFLAGS_RF: u64 = 1 << 16;
/// Every flag but the one that is always set. So IF, TF and DF are clear in
/// the kernel, and AC, which would leave user memory open (SMAP).
const FLAGS_CLEARED: u64 = 0xFFFF_FFFD;

/// The top of the running thread's kernel stack.
static KERNEL_RSP: AtomicU64 = AtomicU64::new(0);
/// The user RSP, for the few instructions until it is on the kernel stack.
/// Interrupts are masked in between.
static USER_RSP: AtomicU64 = AtomicU64::new(0);

/// What the entry pushes, lowest address first.
#[derive(Debug)]
#[repr(C)]
struct Frame {
    regs: Registers,
    rip: u64,
    rflags: u64,
    rsp: u64,
}

/// Allow `syscall`. Called once at boot.
#[allow(unsafe_code)]
pub(crate) fn init() {
    // `syscall` stays off until the last write, so the first three have no
    // effect before that.
    // SAFETY: every long-mode CPU has this MSR. The selectors are the kernel's
    // and the user's own (the assertions above).
    unsafe { apic::wrmsr(MSR_STAR, SYSRET_BASE << 48 | KERNEL_CS << 32) };
    // SAFETY: as above. `entry` is the code written to be entered this way,
    // and its address is canonical.
    unsafe { apic::wrmsr(MSR_LSTAR, entry as *const () as u64) };
    // SAFETY: as above. It only clears more flags on entry.
    unsafe { apic::wrmsr(MSR_SFMASK, FLAGS_CLEARED) };
    // SAFETY: as above. Reading it has no side effects.
    let efer = unsafe { apic::rdmsr(MSR_EFER) };
    // SAFETY: changes only the bit that allows `syscall`, whose entry is now
    // set up. Only ring 3 executes it.
    unsafe { apic::wrmsr(MSR_EFER, efer | EFER_SCE) };
}

/// Called at every thread switch, with interrupts masked.
pub(crate) fn set_kernel_stack(top: u64) {
    KERNEL_RSP.store(top, Relaxed);
}

/// Where `syscall` arrives, in ring 0, with interrupts masked, on the user
/// stack.
///
/// # Safety
///
/// Only the CPU jumps here, from ring 3: `KERNEL_RSP` is then the top of the
/// running thread's kernel stack, which is empty.
#[allow(unsafe_code)]
#[unsafe(naked)]
unsafe extern "sysv64" fn entry() {
    core::arch::naked_asm!(
        "mov [rip + {user}], rsp",
        "mov rsp, [rip + {kernel}]",
        "push qword ptr [rip + {user}]",
        "push r11",
        "push rcx",
        "push r9",
        "push r8",
        "push r10",
        "push rdx",
        "push rsi",
        "push rdi",
        "push rax",
        // Ten words from a 16-byte aligned top, so the stack is aligned.
        "mov rdi, rsp",
        "call {handler}",
        "pop rax",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop r10",
        "pop r8",
        "pop r9",
        "pop rcx",
        "pop r11",
        "pop rsp",
        "sysretq",
        user = sym USER_RSP,
        kernel = sym KERNEL_RSP,
        handler = sym handler,
    )
}

extern "sysv64" fn handler(frame: &mut Frame) {
    irq::enable();
    fzkml_syscall::handle(&mut Current, &mut frame.regs);
    irq::disable();
    process::before_user();
    // `sysretq` would fault in ring 0 on an address that is not canonical.
    // It cannot be one: the instruction was in a user page, and the highest
    // is never mapped (ADR 0006).
    assert!(
        frame.rip <= vm::USER_END,
        "a system call from outside the user range"
    );
    frame.rflags &= !(RFLAGS_TF | RFLAGS_RF);
}

/// The kernel, for the calling thread.
struct Current;

impl Kernel for Current {
    fn capability_call(&mut self, call: Syscall, args: &[u64; 6]) -> Result<[u64; 4], Error> {
        caps::call(call, args)
    }

    fn yield_now(&mut self) {
        sched::yield_now();
    }

    fn exit(&mut self, status: u64) {
        process::exit_current(status);
    }

    fn now_ns(&mut self) -> u64 {
        clock::now_ns()
    }

    fn entropy_state(&mut self) -> EntropyState {
        entropy::state()
    }

    fn entropy_fill(&mut self, buf: &mut [u8]) -> Result<(), Error> {
        entropy::fill(buf).then_some(()).ok_or(Error::NotReady)
    }

    fn user_can_write(&mut self, addr: u64, len: usize) -> bool {
        sched::with_process(|p| p.space().can_write(addr, len)) == Some(true)
    }

    fn copy_to_user(&mut self, addr: u64, bytes: &[u8]) -> Result<(), Error> {
        usercopy::to_user(addr, bytes).map_err(|_| Error::InvalidAddress)
    }
}
