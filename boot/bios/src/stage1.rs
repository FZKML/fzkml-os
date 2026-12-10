//! BIOS stage 1 (KOS-106): the boot sector. All of it is `stage1.s`; this
//! file only gives it a crate to be assembled in.

#![no_std]
#![no_main]

// SAFETY: the boot sector, linked alone by stage1.ld at 0x7C00, where the
// BIOS loads and runs it; it touches only its own sector, the boot map at
// 0x7E00 and stage 2 at 0x10000.
#[allow(unsafe_code)]
mod boot_sector {
    core::arch::global_asm!(include_str!("stage1.s"), options(att_syntax, raw));
}

// Host builds (workspace clippy) take `std`'s panic handler; stage 1 has
// no dependency that would bring it in.
#[cfg(not(target_os = "none"))]
extern crate std;

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {}
}
