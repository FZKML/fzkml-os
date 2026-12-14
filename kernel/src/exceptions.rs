//! CPU exception entry (KOS-204).
//!
//! Each of the 32 exception vectors has a stub (below, in assembly) that
//! pushes a zero where the CPU pushes no error code, then the vector, and
//! jumps to a common stub. That one saves the 15 general registers, calls
//! [`dispatch`] with a pointer to the resulting [`Frame`], restores the
//! registers and returns with `iretq`. The CPU aligns the stack to 16 bytes
//! before it pushes its frame, and the 22 quadwords on it keep it aligned,
//! so `dispatch` is called per the SysV ABI. The kernel is built without
//! SSE (x86_64-unknown-none is soft-float), so there is no vector state to
//! save.
//!
//! A breakpoint (#BP) is counted and returns. Every other exception prints
//! the machine state and panics for now; double fault, NMI and machine
//! check run on their own IST stacks (see `cpu.rs`). In the test build an
//! exception a test expects ends that test first (`ktest::on_fault`).

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::{cpu, kprintln};

/// What the stubs leave on the stack, lowest address first.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct Frame {
    pub(crate) r15: u64,
    pub(crate) r14: u64,
    pub(crate) r13: u64,
    pub(crate) r12: u64,
    pub(crate) r11: u64,
    pub(crate) r10: u64,
    pub(crate) r9: u64,
    pub(crate) r8: u64,
    pub(crate) rdi: u64,
    pub(crate) rsi: u64,
    pub(crate) rbp: u64,
    pub(crate) rbx: u64,
    pub(crate) rdx: u64,
    pub(crate) rcx: u64,
    pub(crate) rax: u64,
    pub(crate) vector: u64,
    pub(crate) error: u64,
    pub(crate) rip: u64,
    pub(crate) cs: u64,
    pub(crate) rflags: u64,
    pub(crate) rsp: u64,
    pub(crate) ss: u64,
}

// SAFETY: the stubs follow the convention described at the top of this
// file. They are only reached through the IDT, in ring 0 with interrupts
// masked, and return to the interrupted code with every general register
// as it was (`dispatch` may only change what the frame says it may).
#[allow(unsafe_code)]
mod stubs {
    core::arch::global_asm!(
        ".macro FZKML_ISR n, err",
        "    .p2align 4",
        "fzkml_isr_\\n:",
        "    .if \\err == 0",
        "    push 0",
        "    .endif",
        "    push \\n",
        "    jmp fzkml_isr_common",
        ".endm",
        // Vectors for which the CPU pushes an error code.
        ".irp n, 8, 10, 11, 12, 13, 14, 17, 21, 29, 30",
        "FZKML_ISR \\n, 1",
        ".endr",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7, 9, 15, 16, 18, 19, 20, 22, 23, 24, 25, 26, 27, 28, 31",
        "FZKML_ISR \\n, 0",
        ".endr",
        "fzkml_isr_common:",
        "    push rax",
        "    push rcx",
        "    push rdx",
        "    push rbx",
        "    push rbp",
        "    push rsi",
        "    push rdi",
        "    push r8",
        "    push r9",
        "    push r10",
        "    push r11",
        "    push r12",
        "    push r13",
        "    push r14",
        "    push r15",
        "    mov rdi, rsp",
        "    cld",
        "    call {dispatch}",
        "    pop r15",
        "    pop r14",
        "    pop r13",
        "    pop r12",
        "    pop r11",
        "    pop r10",
        "    pop r9",
        "    pop r8",
        "    pop rdi",
        "    pop rsi",
        "    pop rbp",
        "    pop rbx",
        "    pop rdx",
        "    pop rcx",
        "    pop rax",
        "    add rsp, 16",
        "    iretq",
        "    .pushsection .rodata.fzkml_isr_table, \"a\"",
        "    .p2align 3",
        "    .globl fzkml_isr_table",
        "fzkml_isr_table:",
        ".irp n, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31",
        "    .quad fzkml_isr_\\n",
        ".endr",
        "    .popsection",
        dispatch = sym super::dispatch,
    );
}

// SAFETY: `fzkml_isr_table` is defined by the assembly above with exactly
// this type: 32 quadwords in a read-only section.
#[allow(unsafe_code)]
unsafe extern "C" {
    /// The stubs' addresses, by vector.
    static fzkml_isr_table: [u64; 32];
}

/// The address of each vector's stub, for the IDT.
#[allow(unsafe_code)]
pub(crate) fn handlers() -> &'static [u64; 32] {
    // SAFETY: `fzkml_isr_table` is the read-only table the assembly above
    // defines, 32 quadwords filled in at link time.
    unsafe { &fzkml_isr_table }
}

/// Breakpoints taken so far.
pub(crate) static BREAKPOINTS: AtomicU64 = AtomicU64::new(0);

const NAMES: [&str; 32] = [
    "divide error",
    "debug",
    "NMI",
    "breakpoint",
    "overflow",
    "bound range exceeded",
    "invalid opcode",
    "device not available",
    "double fault",
    "coprocessor segment overrun",
    "invalid TSS",
    "segment not present",
    "stack-segment fault",
    "general protection",
    "page fault",
    "reserved",
    "x87 floating point",
    "alignment check",
    "machine check",
    "SIMD floating point",
    "virtualization",
    "control protection",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "hypervisor injection",
    "VMM communication",
    "security",
    "reserved",
];

/// Name of exception `vector`.
pub(crate) fn name(vector: u64) -> &'static str {
    NAMES.get(vector as usize).copied().unwrap_or("unknown")
}

extern "sysv64" fn dispatch(frame: &mut Frame) {
    if frame.vector == 3 {
        BREAKPOINTS.fetch_add(1, Relaxed);
        kprintln!("cpu: breakpoint at {:#x}", frame.rip);
        return;
    }
    let here = &raw const *frame as u64;
    kprintln!(
        "fzkml-exception: vector {} ({}) error {:#x}",
        frame.vector,
        name(frame.vector),
        frame.error
    );
    kprintln!(
        "  rip {:#018x} cs {:#x} rflags {:#x} rsp {:#018x} ss {:#x}",
        frame.rip,
        frame.cs,
        frame.rflags,
        frame.rsp,
        frame.ss
    );
    if frame.vector == 14 {
        kprintln!("  cr2 {:#018x} (faulting address)", cpu::read_cr2());
    }
    kprintln!(
        "  rax {:#018x} rbx {:#018x} rcx {:#018x} rdx {:#018x}",
        frame.rax,
        frame.rbx,
        frame.rcx,
        frame.rdx
    );
    kprintln!(
        "  rsi {:#018x} rdi {:#018x} rbp {:#018x} r8  {:#018x}",
        frame.rsi,
        frame.rdi,
        frame.rbp,
        frame.r8
    );
    kprintln!(
        "  r9  {:#018x} r10 {:#018x} r11 {:#018x} r12 {:#018x}",
        frame.r9,
        frame.r10,
        frame.r11,
        frame.r12
    );
    kprintln!(
        "  r13 {:#018x} r14 {:#018x} r15 {:#018x}",
        frame.r13,
        frame.r14,
        frame.r15
    );
    let ist = match frame.vector {
        2 => Some(cpu::IST_NMI),
        8 => Some(cpu::IST_DOUBLE_FAULT),
        18 => Some(cpu::IST_MACHINE_CHECK),
        _ => None,
    };
    let on_ist = ist.map(|i| cpu::ist_stack(i).contains(&here));
    if let (Some(i), Some(on)) = (ist, on_ist) {
        kprintln!(
            "  handler stack {here:#018x}: IST{i} {}",
            if on { "yes" } else { "NO" }
        );
    }
    crate::diag::report(Some(frame.rip), frame.rbp);
    #[cfg(feature = "qemu-test")]
    crate::ktest::on_fault(
        frame.vector as u8,
        match on_ist {
            Some(false) => Some("handler not on its IST stack"),
            _ => None,
        },
    );
    panic!(
        "CPU exception {} ({}) at {:#x}",
        frame.vector,
        name(frame.vector),
        frame.rip
    );
}
