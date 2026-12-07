//! UEFI test stub for the QEMU harness (KOS-011).
//!
//! Firmware loads this as `EFI/BOOT/BOOTX64.EFI`. It writes a few marker
//! lines to COM1 and ends the run by writing the success value to QEMU's
//! `isa-debug-exit` device at port 0xf4. It is not a loader and uses no UEFI
//! services. It only exists to test the harness until the real loader lands
//! (KOS-104).
//!
//! Build: `cargo build -p fzkml-test-stub-efi --target x86_64-unknown-uefi`.

#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::c_void;
use core::panic::PanicInfo;

/// COM1 base port.
const COM1: u16 = 0x3f8;
/// Line status register: bit 5 set when the transmit holding register is empty.
const COM1_LSR: u16 = COM1 + 5;
const LSR_THR_EMPTY: u8 = 1 << 5;
/// `isa-debug-exit` I/O port, as configured by the harness.
const DEBUG_EXIT: u16 = 0xf4;
/// Values the harness decodes as pass and fail (docs/adr/0005).
const EXIT_PASS: u8 = 0x10;
const EXIT_FAIL: u8 = 0x11;

/// UEFI entry point. The `x86_64-unknown-uefi` target links `efi_main` as the
/// PE entry.
// The symbol must keep its unmangled name for the linker.
#[allow(unsafe_code)]
#[unsafe(export_name = "efi_main")]
extern "efiapi" fn efi_main(_image: *mut c_void, _system_table: *mut c_void) -> usize {
    serial_write(b"\r\nfzkml-stub: efi\r\nfzkml-test: efi-app-serial pass\r\n");
    exit_qemu(EXIT_PASS)
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    serial_write(b"\r\nfzkml-panic: efi stub\r\n");
    exit_qemu(EXIT_FAIL)
}

fn serial_write(bytes: &[u8]) {
    for &b in bytes {
        while inb(COM1_LSR) & LSR_THR_EMPTY == 0 {
            core::hint::spin_loop();
        }
        outb(COM1, b);
    }
}

fn exit_qemu(value: u8) -> ! {
    outb(DEBUG_EXIT, value);
    // Reached only when no debug-exit device is present.
    loop {
        core::hint::spin_loop();
    }
}

#[allow(unsafe_code)]
fn outb(port: u16, value: u8) {
    // SAFETY: writes one byte to an I/O port. The stub runs alone in ring 0
    // under firmware, and only touches COM1 and the debug-exit port, which
    // have no memory side effects.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

#[allow(unsafe_code)]
fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: reads one byte from the COM1 line status register, which has no
    // side effects on read.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}
