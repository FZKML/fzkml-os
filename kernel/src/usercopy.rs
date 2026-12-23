//! Copying between the kernel and user memory (KOS-303).
//!
//! These two functions are the only code in the kernel that dereferences a
//! user address (ADR 0006, "NX, SMEP, SMAP"). Each checks first that the whole
//! range is in the user range, so a process cannot name kernel memory. It
//! then opens user memory for the copy alone, on a CPU with SMAP. A page that
//! is not mapped, or not writable, faults; the fault handler asks
//! [`resume_at`], and the copy ends there with an error.
//!
//! The copy uses the address space that is loaded: the calling thread's.
//! Another thread of the process may change the memory during it, so the
//! kernel copies a value once and checks its copy.

// The syscalls (KOS-304) use this; so far only the in-kernel tests do.
#![cfg_attr(not(feature = "qemu-test"), allow(dead_code))]

use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::{cpu, vm};

/// The range is not all user memory that allows the access. Part of it may
/// have been copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BadAddress;

/// Whether to use STAC and CLAC, which do not exist without SMAP. Read by the
/// assembly.
static SMAP: AtomicBool = AtomicBool::new(false);

/// Copy `len` bytes; returns how many were left when a page fault ended it.
///
/// # Safety
///
/// One of the ranges is in the user range, and the other is kernel memory
/// valid for the access.
#[allow(unsafe_code)]
#[unsafe(naked)]
unsafe extern "sysv64" fn copy(dst: *mut u8, src: *const u8, len: u64) -> u64 {
    core::arch::naked_asm!(
        "mov rcx, rdx",
        "cmp byte ptr [rip + {smap}], 0",
        "je 2f",
        "stac",
        "2:",
        ".globl fzkml_usercopy_access",
        "fzkml_usercopy_access:",
        "rep movsb",
        ".globl fzkml_usercopy_done",
        "fzkml_usercopy_done:",
        "cmp byte ptr [rip + {smap}], 0",
        "je 3f",
        "clac",
        "3:",
        "mov rax, rcx",
        "ret",
        smap = sym SMAP,
    )
}

// SAFETY: labels in `copy`, above; only their addresses are taken.
#[allow(unsafe_code)]
unsafe extern "C" {
    static fzkml_usercopy_access: u8;
    static fzkml_usercopy_done: u8;
}

/// For the page-fault handler: if the kernel faulted at `rip` on the one
/// instruction that may touch user memory, where to go on. RCX holds how much
/// was left.
pub(crate) fn resume_at(rip: u64) -> Option<u64> {
    // The address of `copy` is taken so that a kernel that does not call it, as
    // one without the tests does not yet, still has it, and with it the labels.
    // `#[used]` would mark the kernel as a file for GNU/Linux.
    let start = copy as *const () as u64;
    (start <= rip && rip == &raw const fzkml_usercopy_access as u64)
        .then_some(&raw const fzkml_usercopy_done as u64)
}

/// Learn whether the CPU has SMAP on. Called once at boot.
pub(crate) fn init() {
    SMAP.store(cpu::features().smap, Relaxed);
}

fn checked(user: u64, len: usize, dst: *mut u8, src: *const u8) -> Result<(), BadAddress> {
    if !vm::is_user_range(user, len as u64) {
        return Err(BadAddress);
    }
    #[allow(unsafe_code)]
    // SAFETY: the callers pass a user address, checked above, and a slice of
    // `len` bytes, which is kernel memory.
    let left = unsafe { copy(dst, src, len as u64) };
    if left == 0 { Ok(()) } else { Err(BadAddress) }
}

/// Copy from user address `src` into `dst`.
pub(crate) fn from_user(dst: &mut [u8], src: u64) -> Result<(), BadAddress> {
    checked(src, dst.len(), dst.as_mut_ptr(), src as *const u8)
}

/// Copy `src` to user address `dst`.
pub(crate) fn to_user(dst: u64, src: &[u8]) -> Result<(), BadAddress> {
    checked(dst, src.len(), dst as *mut u8, src.as_ptr())
}
