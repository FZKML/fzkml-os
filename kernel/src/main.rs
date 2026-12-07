//! FZKML OS kernel.
//!
//! This is the KOS-004 skeleton: a freestanding image for
//! `x86_64-unknown-none` that links and halts. The boot contract (BootInfo,
//! KOS-006), serial console and panic diagnostics (KOS-103) come later.

#![no_std]
#![no_main]

use core::panic::PanicInfo;

/// Kernel entry point.
///
/// The machine state at entry is not specified yet; KOS-006 defines it. Until
/// then the skeleton only parks the CPU.
// The linker looks for the entry symbol by its unmangled name.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    halt()
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    halt()
}

/// Spin forever. Replaced by `hlt` with interrupts masked once the
/// architecture layer exists (KOS-204).
fn halt() -> ! {
    loop {
        core::hint::spin_loop();
    }
}
