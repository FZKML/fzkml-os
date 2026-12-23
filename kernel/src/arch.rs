//! The x86-64 instructions the skeleton needs: port I/O, masking interrupts
//! and halting. The CPU tables and exception entry are in `cpu.rs` and
//! `exceptions.rs` (KOS-204).
//!
//! Every function here is a safe wrapper around one instruction. Port I/O
//! is only used on COM1 (0x3F8–0x3FF), the 8254 PIT (0x40, 0x43) for
//! [`wait_ms`], and, in the QEMU test build, the `isa-debug-exit` port 0xF4.

use core::arch::asm;

/// Write one byte to an I/O port.
#[allow(unsafe_code)]
pub(crate) fn outb(port: u16, value: u8) {
    // SAFETY: `out` has no memory effects. Callers write only to COM1, the
    // 8259 interrupt controllers, the PIT and its gate (port 0x61), and the
    // debug-exit port. None of these devices accesses memory.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Read one byte from an I/O port.
#[allow(unsafe_code)]
pub(crate) fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: `in` has no memory effects. Callers read only COM1, the
    // 8259s, the PIT and its gate (port 0x61). Reading them clears at most
    // the UART interrupt being acknowledged.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Reload CR3, which flushes every non-global TLB entry.
#[allow(unsafe_code)]
pub(crate) fn flush_tlb() {
    // SAFETY: writes CR3 back with its own value; the address space does
    // not change. The `memory` clobber (no `nomem`) orders earlier
    // page-table writes before the reload.
    unsafe {
        asm!("mov {t}, cr3", "mov cr3, {t}", t = out(reg) _, options(nostack, preserves_flags));
    }
}

/// Busy-wait about `ms` milliseconds on PIT channel 0, which this
/// reprograms (mode 2, period 65536 ticks of 1.193182 MHz, about 54.9 ms).
/// Interrupts stay masked, so the PIT's IRQ is never taken.
pub(crate) fn wait_ms(ms: u64) {
    const PERIOD_US: u64 = 54_925;
    outb(0x43, 0x34); // channel 0, low then high byte, mode 2
    outb(0x40, 0);
    outb(0x40, 0); // reload value 0 = 65536
    let read = || {
        outb(0x43, 0x00); // latch channel 0
        let lo = inb(0x40);
        let hi = inb(0x40);
        u16::from_le_bytes([lo, hi])
    };
    let periods = (ms * 1000).div_ceil(PERIOD_US);
    let mut last = read();
    let mut done = 0;
    while done < periods {
        let now = read();
        // The counter counts down; a larger value means it reloaded.
        if now > last {
            done += 1;
        }
        last = now;
        core::hint::spin_loop();
    }
}

/// Mask interrupts and stop this CPU for good.
#[allow(unsafe_code)]
pub(crate) fn halt() -> ! {
    loop {
        // SAFETY: `cli; hlt` only stops the CPU. With interrupts masked, only
        // an NMI or a machine check wakes it. If its handler returns, the
        // loop halts the CPU again.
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
