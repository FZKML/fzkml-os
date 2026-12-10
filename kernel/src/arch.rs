//! The x86-64 instructions the skeleton needs: port I/O, masking interrupts
//! and halting. KOS-204 replaces this with the full architecture layer.
//!
//! Every function here is a safe wrapper around one instruction. Port I/O
//! is only used on COM1 (0x3F8–0x3FF) and, in the QEMU test build, the
//! `isa-debug-exit` port 0xF4.

use core::arch::asm;

/// Write one byte to an I/O port.
#[allow(unsafe_code)]
pub(crate) fn outb(port: u16, value: u8) {
    // SAFETY: `out` has no memory effects. Callers pass only COM1 registers
    // and the debug-exit port, which control devices outside our memory.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Read one byte from an I/O port.
#[allow(unsafe_code)]
pub(crate) fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: `in` has no memory effects. Callers read only COM1 registers;
    // reading the line status register clears no state we rely on.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Mask interrupts and stop this CPU for good.
#[allow(unsafe_code)]
pub(crate) fn halt() -> ! {
    loop {
        // SAFETY: `cli; hlt` only stops the CPU. With interrupts masked and
        // no IDT, only an NMI wakes it, and the loop halts it again.
        unsafe {
            asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}

/// End a QEMU run through `isa-debug-exit` with `value` (ADR 0005: 0x10
/// pass, 0x11 fail). Only in the `qemu-test` build; on hardware port 0xF4
/// is not used, and this halts.
pub(crate) fn exit_qemu(value: u8) -> ! {
    if cfg!(feature = "qemu-test") {
        outb(0xF4, value);
    }
    halt()
}
