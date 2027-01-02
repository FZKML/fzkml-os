//! The x86-64 instructions the skeleton needs: port I/O, masking interrupts
//! and halting. The CPU tables and exception entry are in `cpu.rs` and
//! `exceptions.rs` (KOS-204).
//!
//! [`outb`] and [`inb`] are `unsafe`: what a port does depends on the device
//! behind it, and some can make a device write memory. Each device the kernel
//! uses has a type that names its ports, and safe functions that take it:
//! [`Pit`] here, `serial::Uart` for COM1 and `apic::Pic` for the 8259s. The
//! only other port is `isa-debug-exit`, 0xF4, in the QEMU test build.

use core::arch::asm;

/// Write one byte to an I/O port.
///
/// # Safety
///
/// Writing `value` to `port` must not make a device access memory, or change
/// how the CPU or the chipset decodes memory. The compiler is told that the
/// instruction touches no memory.
#[allow(unsafe_code)]
pub(crate) unsafe fn outb(port: u16, value: u8) {
    // SAFETY: `out` itself has no memory effects, and the caller vouches for
    // the device's.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Read one byte from an I/O port.
///
/// # Safety
///
/// As for [`outb`]: a read can have effects in the device too.
#[allow(unsafe_code)]
pub(crate) unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: `in` itself has no memory effects, and the caller vouches for
    // the device's.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// The ports of the 8254 timer (PIT), and of its gate.
#[derive(Clone, Copy, Debug)]
#[repr(u16)]
pub(crate) enum Pit {
    Channel0 = 0x40,
    Channel2 = 0x42,
    Command = 0x43,
    /// System control port B: the gate and the output of channel 2, and the
    /// speaker.
    Gate = 0x61,
}

impl Pit {
    #[allow(unsafe_code)]
    pub(crate) fn write(self, value: u8) {
        // SAFETY: the PIT counts and raises IRQ 0. Port 0x61 gates channel 2
        // and the speaker, and masks two sources of NMI. Neither accesses
        // memory.
        unsafe { outb(self as u16, value) }
    }

    #[allow(unsafe_code)]
    pub(crate) fn read(self) -> u8 {
        // SAFETY: as in `write`. A read at most moves on to the other byte of
        // a count.
        unsafe { inb(self as u16) }
    }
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
    Pit::Command.write(0x34); // channel 0, low then high byte, mode 2
    Pit::Channel0.write(0);
    Pit::Channel0.write(0); // reload value 0 = 65536
    let read = || {
        Pit::Command.write(0x00); // latch channel 0
        let lo = Pit::Channel0.read();
        let hi = Pit::Channel0.read();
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
#[allow(unsafe_code)]
pub(crate) fn exit_qemu(value: u8) -> ! {
    if cfg!(feature = "qemu-test") {
        // SAFETY: in this build the port is `isa-debug-exit`, which ends QEMU.
        // It has no other effect.
        unsafe { outb(0xF4, value) };
    }
    halt()
}
