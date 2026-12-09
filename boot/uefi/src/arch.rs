//! The loader's machine-level pieces: COM1, the CPU baseline check, the
//! QEMU test exit and the final switch to the kernel (ADR 0003, "Machine
//! state at entry").

use core::arch::asm;
use core::arch::x86_64::__cpuid;
use core::fmt;

const COM1: u16 = 0x3F8;
const DEBUG_EXIT: u16 = 0xF4;

/// The loader's GDT: null, 64-bit ring-0 code (0x08), flat data (0x10).
pub(crate) const GDT: [u64; 3] = [0, 0x00AF_9A00_0000_FFFF, 0x00CF_9200_0000_FFFF];

/// Whether the CPU has what ADR 0004's baseline requires: long mode, NX
/// and PAE. Returns `(rdrand, rdseed)` when it does.
pub(crate) fn cpu_baseline() -> Option<(bool, bool)> {
    let max_ext = __cpuid(0x8000_0000).eax;
    if max_ext < 0x8000_0001 {
        return None;
    }
    let ext = __cpuid(0x8000_0001);
    let long_mode = ext.edx & (1 << 29) != 0;
    let nx = ext.edx & (1 << 20) != 0;
    let leaf1 = __cpuid(1);
    let pae = leaf1.edx & (1 << 6) != 0;
    if !(long_mode && nx && pae) {
        return None;
    }
    let rdrand = leaf1.ecx & (1 << 30) != 0;
    let rdseed = __cpuid(0).eax >= 7 && __cpuid(7).ebx & (1 << 18) != 0;
    Some((rdrand, rdseed))
}

#[allow(unsafe_code)]
fn outb(port: u16, value: u8) {
    // SAFETY: writes one byte to COM1 or the debug-exit port, which have no
    // memory side effects.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

#[allow(unsafe_code)]
fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: reads the COM1 line status register, which has no side
    // effects on read.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

fn serial_byte(b: u8) {
    for _ in 0..100_000 {
        if inb(COM1 + 5) & (1 << 5) != 0 {
            break;
        }
        core::hint::spin_loop();
    }
    outb(COM1, b);
}

/// COM1, polled; firmware has initialised it. `\n` is sent as `\r\n`.
#[derive(Debug)]
pub(crate) struct Serial;

impl fmt::Write for Serial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                serial_byte(b'\r');
            }
            serial_byte(b);
        }
        Ok(())
    }
}

/// Mask interrupts.
#[allow(unsafe_code)]
pub(crate) fn cli() {
    // SAFETY: masks interrupts; called once boot services are gone, when
    // the loader owns the machine.
    unsafe { asm!("cli", options(nomem, nostack)) };
}

/// Stop for good. In the `qemu-test` build, first end the QEMU run with
/// the failure code (ADR 0005), so a loader failure is a recorded `fail`.
#[allow(unsafe_code)]
pub(crate) fn halt_failed() -> ! {
    if cfg!(feature = "qemu-test") {
        outb(DEBUG_EXIT, 0x11);
    }
    loop {
        // SAFETY: `cli; hlt` only stops the CPU.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// What the final jump loads.
#[derive(Debug)]
pub(crate) struct Handoff {
    pub(crate) root: u64,
    pub(crate) gdt_virt: u64,
    pub(crate) rsp: u64,
    pub(crate) rdi: u64,
    pub(crate) entry: u64,
}

/// Set EFER.NXE and CR0.WP, switch to the new page tables and GDT, load the
/// segments, stack and BootInfo pointer, and jump to the kernel.
#[allow(unsafe_code)]
pub(crate) fn enter(h: &Handoff) -> ! {
    #[repr(C, packed)]
    struct Gdtr {
        limit: u16,
        base: u64,
    }
    let gdtr = Gdtr {
        limit: (GDT.len() * 8 - 1) as u16,
        base: h.gdt_virt,
    };
    // SAFETY: boot services have exited and interrupts are masked. NXE is
    // set before CR3 points at tables that use the NX bit. The new tables
    // identity-map all RAM, so this code, its stack and `gdtr` stay mapped
    // after the switch; the GDT itself is mapped in the physmap. The kernel
    // entry, stack and BootInfo are mapped as ADR 0003 requires, and the
    // block never returns.
    unsafe {
        asm!(
            "mov ecx, 0xC0000080",
            "rdmsr",
            "or eax, 0x800",
            "wrmsr",
            "mov rax, cr0",
            "or rax, 0x10000",
            "mov cr0, rax",
            "mov cr3, r8",
            "lgdt [r9]",
            "push 0x08",
            "lea rax, [rip + 2f]",
            "push rax",
            "retfq",
            "2:",
            "mov ax, 0x10",
            "mov ds, ax",
            "mov es, ax",
            "mov ss, ax",
            "mov fs, ax",
            "mov gs, ax",
            "mov rsp, r10",
            "cld",
            "jmp r11",
            // Fixed registers, clear of rax, rcx and rdx, which the block
            // overwrites.
            in("r8") h.root,
            in("r9") &raw const gdtr,
            in("r10") h.rsp,
            in("r11") h.entry,
            in("rdi") h.rdi,
            options(noreturn),
        );
    }
}
