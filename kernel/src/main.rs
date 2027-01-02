//! FZKML OS kernel: the KOS-103 skeleton.
//!
//! It is entered as ADR 0003 specifies, with `RDI` holding the virtual
//! address of BootInfo v1. It programs COM1, prints its banner, validates
//! BootInfo with `fzkml-boot-info` before reading anything from it, reports
//! what the loader handed over, checks that no loader reservation overlaps
//! usable memory, builds the frame allocator and prints its statistics
//! (KOS-203, ADR 0006), requires an initramfs (KOS-107), and starts `init`
//! from it (KOS-308).
//!
//! The `qemu-test` feature adds the harness's conventions (ADR 0005): the
//! kernel ends the run through `isa-debug-exit`, and the command line
//! selects a test:
//!
//! - `fzkml.test=banner`: print `fzkml-test: kernel-banner pass` and exit
//!   0x10;
//! - `fzkml.test=framebuffer`: require the framebuffer console, announce
//!   `fzkml-fb: banner on screen`, wait 3 s for the harness's screenshot,
//!   then print `fzkml-test: kernel-framebuffer pass` and exit 0x10;
//! - `fzkml.test=panic`: panic on purpose, which prints `fzkml-panic: ...`
//!   and exits 0x11;
//! - `fzkml.test=ktest` and `fzkml.ktest=<name>`: the in-kernel tests
//!   (KOS-202, see `ktest`). `boot-info.dump` prints the BootInfo the two
//!   boot paths are compared by (KOS-110).

#![no_std]
#![no_main]

extern crate alloc;

mod apic;
mod arch;
mod caps;
mod clock;
mod cpu;
mod devmap;
mod diag;
mod entropy;
mod exceptions;
mod fb;
mod font;
mod frames;
mod heap;
mod init;
mod ipc;
mod irq;
#[cfg(feature = "qemu-test")]
mod ktest;
mod platform;
mod process;
mod region;
mod sched;
mod serial;
mod stack;
mod syscall;
mod usercopy;
mod vm;

use fzkml_boot_info::{
    BOOT_SOURCE_BIOS, BOOT_SOURCE_UEFI, BootInfo, BootInfoV1, FLAG_INITRAMFS, HEADER_SIZE,
    MAX_TOTAL_SIZE, MemoryKind, PAGE_SIZE,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The source revision the build was made from, when the build passes it
/// in (`FZKML_SOURCE_REV`, set by CI to the commit). The loaders print the
/// SHA-256 of the kernel ELF they load (ADR 0004); that is the digest that
/// identifies a kernel. This only says which source it claims to be.
const SOURCE_REV: &str = match option_env!("FZKML_SOURCE_REV") {
    Some(r) => r,
    None => "unrecorded",
};

/// ADR 0005 exit values.
const EXIT_PASS: u8 = 0x10;
const EXIT_FAIL: u8 = 0x11;

/// Kernel entry (ADR 0003, "Machine state at entry").
// The loader jumps to this symbol, so it keeps its unmangled name.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "sysv64" fn _start(boot_info: *const u8) -> ! {
    serial::init();
    cpu::init();
    kprintln!();
    kprintln!(
        "FZKML kernel {VERSION} (source {SOURCE_REV}){}",
        entropy::BANNER
    );

    let info = match boot_info_bytes(boot_info).map(fzkml_boot_info::parse) {
        Some(Ok(info)) => info,
        Some(Err(e)) => {
            // ADR 0003: report the code and stop.
            kprintln!("{e}");
            arch::exit_qemu(EXIT_FAIL)
        }
        None => {
            kprintln!("BOOTINFO-REJECT 1 TooShort");
            arch::exit_qemu(EXIT_FAIL)
        }
    };
    entropy::init(&info);
    // `kernel_main` erases the firmware's seed, when `info` is gone.
    // The console needs BootInfo, so it starts after validation, and the
    // banner, already on serial, is drawn again on screen.
    match fb::init(&info) {
        Ok(()) => {
            use core::fmt::Write as _;
            let _ = writeln!(
                fb::Console,
                "FZKML kernel {VERSION} (source {SOURCE_REV}){}",
                entropy::BANNER
            );
        }
        Err(why) => kprintln!("framebuffer: {why}; serial only"),
    }
    let h = info.header();
    diag::set_stack(
        h.physmap_virt_base.get() + h.stack_phys.get(),
        h.physmap_virt_base.get() + h.stack_phys.get() + h.stack_size.get(),
    );
    report(&info);
    // ADR 0003 has the loader turn these on. W^X means nothing without them.
    let on = cpu::features();
    if !(on.nx && on.wp) {
        kprintln!("FZKML-KERNEL-ERROR cpu: no-execute or write-protect is off");
        arch::exit_qemu(EXIT_FAIL)
    }
    if let Some((what, start, len)) = reservation_overlapping_usable(&info) {
        kprintln!(
            "FZKML-KERNEL-ERROR reservation-overlap: {what} {start:#x}+{len:#x} overlaps usable memory"
        );
        arch::exit_qemu(EXIT_FAIL)
    }
    // ADR 0006: the frame allocator, built from the validated map now that
    // no loader reservation can be in it.
    if let Err(e) = frames::init(&info) {
        kprintln!("FZKML-KERNEL-ERROR frames: {e}");
        arch::exit_qemu(EXIT_FAIL)
    }
    // ADR 0003: a missing initramfs is valid BootInfo, but the kernel has
    // no `init` to start without one.
    let h = info.header();
    if h.flags.get() & FLAG_INITRAMFS == 0 {
        kprintln!("FZKML-KERNEL-ERROR no-initramfs: BootInfo has no initramfs; nothing to start");
        arch::exit_qemu(EXIT_FAIL)
    }
    kprintln!(
        "initramfs: phys {:#x} size {:#x}",
        h.initramfs_phys.get(),
        h.initramfs_size.get()
    );

    // KOS-205: the kernel's own page tables, from the frame allocator, and a
    // guarded stack to run the rest of boot on. The device window is
    // installed first, so the new tables carry it over.
    let fail = |what: &str, why: &str| -> ! {
        kprintln!("FZKML-KERNEL-ERROR {what}: {why}");
        arch::exit_qemu(EXIT_FAIL)
    };
    if let Err(e) = devmap::init(&info) {
        fail("device-window", e);
    }
    match vm::init(&info) {
        Ok(v) => kprintln!(
            "vm: kernel tables at {:#x}: {} table pages, physmap {} MiB, {} x 1 GiB + {} x 2 MiB + {} x 4 KiB pages; pat wb/wc/uc",
            v.root,
            v.tables,
            v.physmap_bytes >> 20,
            v.pages_1g,
            v.pages_2m,
            v.pages_4k
        ),
        Err(e) => fail("vm", e),
    }
    match heap::init() {
        Ok(s) => kprintln!("{s}"),
        Err(e) => fail("heap", e),
    }
    for ist in [cpu::IST_DOUBLE_FAULT, cpu::IST_NMI, cpu::IST_MACHINE_CHECK] {
        match stack::alloc(4) {
            Ok(st) => cpu::set_ist(ist, st.range()),
            Err(e) => fail("ist-stack", e),
        }
    }
    let main_stack = match stack::alloc(16) {
        Ok(st) => st,
        Err(e) => fail("boot-stack", e),
    };
    diag::set_stack(main_stack.bottom, main_stack.top);
    kprintln!(
        "vm: running on guarded stack {:#x}-{:#x}; ist stacks guarded",
        main_stack.bottom,
        main_stack.top
    );
    // SAFETY: `main_stack` was just allocated and is never freed. Only its
    // address range was given away, for backtraces. No lock is held.
    unsafe { stack::run_on(main_stack, kernel_main, boot_info as u64) }
}

/// The rest of boot, on the guarded stack, with the kernel's own tables.
extern "sysv64" fn kernel_main(boot_info: u64) -> ! {
    erase_entropy_seed(boot_info as *mut u8);
    // Validated in `_start`; the BootInfo range is still mapped in the
    // kernel's physmap at the same address.
    let Some(Ok(info)) = boot_info_bytes(boot_info as *const u8).map(fzkml_boot_info::parse) else {
        kprintln!("FZKML-KERNEL-ERROR bootinfo: changed after validation");
        arch::exit_qemu(EXIT_FAIL)
    };
    platform::init(&info);
    usercopy::init();
    syscall::init();
    caps::init();
    match sched::init() {
        Ok(idle) => kprintln!(
            "sched: {} threads at most, tick {} Hz, slice {} ticks; idle thread {idle}",
            sched::MAX_THREADS,
            sched::TICK_HZ,
            fzkml_sched::SLICE_TICKS
        ),
        Err(e) => {
            kprintln!("FZKML-KERNEL-ERROR sched: {e}");
            arch::exit_qemu(EXIT_FAIL)
        }
    }

    let cmdline = info.cmdline();
    if cmdline.split(' ').any(|w| w == "fzkml.test=panic") {
        panic!("forced by fzkml.test=panic");
    }
    if cfg!(feature = "qemu-test") && cmdline.split(' ').any(|w| w == "fzkml.test=framebuffer") {
        if !fb::active() {
            kprintln!("fzkml-test: kernel-framebuffer fail");
            arch::exit_qemu(EXIT_FAIL);
        }
        // The harness takes its screenshot when it sees this line; give it
        // time before the run ends.
        kprintln!("fzkml-fb: banner on screen");
        arch::wait_ms(3000);
        kprintln!("fzkml-test: kernel-framebuffer pass");
        arch::exit_qemu(EXIT_PASS);
    }
    if cfg!(feature = "qemu-test") && cmdline.split(' ').any(|w| w == "fzkml.test=banner") {
        kprintln!("fzkml-test: kernel-banner pass");
        arch::exit_qemu(EXIT_PASS);
    }
    #[cfg(feature = "qemu-test")]
    ktest::run_selected(&info);
    // Without a timer there is no preemption, and nothing would wake.
    if let Err(e) = sched::start() {
        kprintln!("FZKML-KERNEL-ERROR sched: {e}");
        arch::halt()
    }
    init::run(&info)
}

/// The first loader reservation (kernel image, BootInfo, page-table root,
/// stack, initramfs) that overlaps a `Usable` map entry, if any.
///
/// Validation already requires each of these to lie inside an entry of its
/// own kind in a map without overlaps, so this cannot fire on a BootInfo
/// that passed. It is the kernel's own check (KOS-107) that it will never
/// hand a loader reservation to the frame allocator, kept independent of
/// the validator's code.
fn reservation_overlapping_usable(info: &BootInfo<'_>) -> Option<(&'static str, u64, u64)> {
    let h = info.header();
    let reservations = [
        (
            "kernel image",
            h.kernel_phys_start.get(),
            h.kernel_size.get(),
        ),
        (
            "bootinfo",
            h.bootinfo_phys.get(),
            u64::from(h.total_size.get()),
        ),
        ("page-table root", h.page_table_root_phys.get(), PAGE_SIZE),
        ("boot stack", h.stack_phys.get(), h.stack_size.get()),
        ("initramfs", h.initramfs_phys.get(), h.initramfs_size.get()),
    ];
    reservations.into_iter().find(|&(_, start, len)| {
        let end = u128::from(start) + u128::from(len);
        len != 0
            && info.memory_map().iter().any(|e| {
                e.memory_kind() == Some(MemoryKind::Usable)
                    && u128::from(e.phys_start.get()) < end
                    && u128::from(start) < e.end()
            })
    })
}

/// Erase the firmware's entropy seed, which `entropy::init` has read (ADR
/// 0003). BootInfo stays valid without it.
#[allow(unsafe_code)]
fn erase_entropy_seed(boot_info: *mut u8) {
    let seed = boot_info.wrapping_add(core::mem::offset_of!(BootInfoV1, entropy_seed));
    // SAFETY: `_start` validated the BootInfo here, so the header is mapped
    // and writable. It left what referred to it on the stack it was called
    // on, which nothing runs on any more, and `kernel_main` has yet to read
    // it.
    unsafe { seed.cast::<[u8; 32]>().write_volatile([0; 32]) };
}

/// The BootInfo bytes `RDI` points at, or `None` for a null pointer.
///
/// The length read is the header's `total_size`, capped at 64 KiB, so a
/// corrupt size cannot make the kernel read further than BootInfo's
/// maximum. Validation then checks every field.
#[allow(unsafe_code)]
fn boot_info_bytes(ptr: *const u8) -> Option<&'static [u8]> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: ADR 0003 makes the loader map BootInfo, at least
    // HEADER_SIZE bytes of it, read/write at this address in the physmap
    // for as long as the kernel does not reclaim the `BootInfo` range,
    // which the skeleton never does. The loader is in the TCB (ADR 0002).
    let header = unsafe { core::slice::from_raw_parts(ptr, HEADER_SIZE as usize) };
    let total = u32::from_le_bytes([header[0x10], header[0x11], header[0x12], header[0x13]]);
    let len = total.clamp(HEADER_SIZE, MAX_TOTAL_SIZE) as usize;
    // SAFETY: as above for `len` bytes. A BootInfo whose total_size
    // exceeds what the loader mapped breaks the ADR's contract; the read
    // is capped at the protocol's 64 KiB maximum.
    Some(unsafe { core::slice::from_raw_parts(ptr, len) })
}

fn report(info: &BootInfo<'_>) {
    let h = info.header();
    let source = match h.boot_source.get() {
        BOOT_SOURCE_UEFI => "uefi",
        BOOT_SOURCE_BIOS => "bios",
        _ => "unknown",
    };
    kprintln!(
        "bootinfo: v{} from {source}, {} bytes",
        h.version.get(),
        h.total_size.get()
    );
    kprintln!("loader: {}", info.loader_name());
    if !info.firmware_vendor().is_empty() {
        kprintln!(
            "firmware: {} rev {:#x}",
            info.firmware_vendor(),
            h.firmware_revision.get()
        );
    }
    let usable: u64 = info
        .memory_map()
        .iter()
        .filter(|e| e.memory_kind() == Some(MemoryKind::Usable))
        .map(|e| e.length.get())
        .sum();
    kprintln!(
        "memory: {} map entries, {} KiB usable",
        info.memory_map().len(),
        usable / 1024
    );
    kprintln!(
        "kernel: phys {:#x} virt {:#x} size {:#x}",
        h.kernel_phys_start.get(),
        h.kernel_virt_start.get(),
        h.kernel_size.get()
    );
    if let Some((w, h)) = fb::size() {
        kprintln!("framebuffer: {w}x{h} console");
    }
    let f = cpu::features();
    let on = |b: bool| if b { "on" } else { "off" };
    kprintln!(
        "cpu: nx {} wp {} smep {} smap {} umip {}",
        on(f.nx),
        on(f.wp),
        on(f.smep),
        on(f.smap),
        on(f.umip)
    );
    diag::print_build_id();
    kprintln!("cmdline: {:?}", info.cmdline());
}

// Bare metal only. On the host the kernel is only type-checked (clippy), and
// fzkml-sync links `std` there for its simulated per-CPU state, so `std`'s
// handler already exists.
#[cfg(target_os = "none")]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    heap::report_failure();
    // A test that was expected to panic passes here, without the marker.
    #[cfg(feature = "qemu-test")]
    ktest::on_panic(&info.message());
    match info.location() {
        Some(l) => kprintln!(
            "fzkml-panic: {} at {}:{}:{}",
            info.message(),
            l.file(),
            l.line(),
            l.column()
        ),
        None => kprintln!("fzkml-panic: {}", info.message()),
    }
    diag::report(None, diag::current_rbp());
    arch::exit_qemu(EXIT_FAIL)
}
