//! UEFI test stub that boots the kernel per ADR 0003 (KOS-103).
//!
//! It is not the UEFI loader (KOS-104): it embeds the kernel ELF and command
//! line at build time (see `build.rs`) instead of reading the ESP, and it is
//! only as careful as the QEMU harness needs. What it hands over is still a
//! BootInfo the validator accepts and the machine state ADR 0003 specifies,
//! so the kernel skeleton can be tested before the loader exists.
//!
//! Steps: parse the ELF with `fzkml-elf`; allocate the kernel image, stack,
//! BootInfo, page-table pool and a scratch area with `AllocatePages`; copy
//! the segments; read the RSDP, SMBIOS and firmware vendor; exit boot
//! services; translate the final memory map; build the page tables (an
//! identity map and the physmap of the RAM set, the kernel at its ELF
//! addresses); encode BootInfo; switch to the new tables and GDT and jump.
//!
//! Build: `FZKML_STUB_KERNEL=<kernel.elf> FZKML_STUB_CMDLINE=<text>
//! [FZKML_STUB_INITRD=<file>] [FZKML_STUB_CORRUPT=magic|version|overlap]
//! cargo build -p fzkml-test-stub-boot --target x86_64-unknown-uefi`.
//!
//! `FZKML_STUB_CORRUPT` damages the BootInfo after the encoder has
//! validated it, so that the kernel's rejection path can be tested
//! (KOS-107). The stub announces the fault on serial before the jump.

#![no_std]
#![no_main]

mod efi;
mod memmap;
mod paging;

use core::arch::asm;
use core::ffi::c_void;
use core::fmt::{self, Write};
use core::panic::PanicInfo;

use fzkml_boot_info::{
    BOOT_SOURCE_UEFI, BootInfoParts, BootInfoV1, FB_FORMAT_BGRX, FB_FORMAT_RGBX, FLAG_FRAMEBUFFER,
    FLAG_INITRAMFS, FLAG_SMBIOS, MIN_STACK_SIZE, MemoryKind, MemoryMapEntry, PAGE_SIZE,
    PHYSMAP_VIRT_BASE,
};
use fzkml_elf::{Limits, parse};
use zerocopy::{FromBytes, FromZeros};

use paging::{NO_EXECUTE, Tables, WRITABLE};

static KERNEL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/kernel.elf"));
static CMDLINE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/cmdline.txt"));
static INITRD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/initrd.img"));
/// A fault to inject after encoding (see `build.rs`); empty for none.
static CORRUPT: &str = include_str!(concat!(env!("OUT_DIR"), "/corrupt.txt"));

const LOADER_NAME: &str = concat!("fzkml-test-stub-boot ", env!("CARGO_PKG_VERSION"));
const STACK_PAGES: usize = (MIN_STACK_SIZE / PAGE_SIZE) as usize;
const BOOTINFO_PAGES: usize = 16;
/// Page tables (and the GDT on page 0).
const POOL_PAGES: usize = 1024;
/// The firmware memory map, then three arrays of 1024 entries.
const RAW_MAP_BYTES: usize = 64 * 1024;
const MAX_ENTRIES: usize = 1024;
const SCRATCH_PAGES: usize = (RAW_MAP_BYTES + 3 * MAX_ENTRIES * 24).div_ceil(4096);

/// The stub's GDT: null, 64-bit ring-0 code (0x08), flat data (0x10).
const GDT: [u64; 3] = [0, 0x00AF_9A00_0000_FFFF, 0x00CF_9200_0000_FFFF];

const COM1: u16 = 0x3f8;
const DEBUG_EXIT: u16 = 0xf4;
const EXIT_FAIL: u8 = 0x11;

/// UEFI entry point.
// The symbol must keep its unmangled name for the linker.
#[allow(unsafe_code)]
#[unsafe(export_name = "efi_main")]
extern "efiapi" fn efi_main(image: *mut c_void, system_table: *const efi::SystemTable) -> usize {
    match boot(image, system_table) {
        Ok(never) => match never {},
        Err(msg) => fail(msg),
    }
}

fn fail(msg: &str) -> ! {
    let _ = writeln!(Serial, "FZKML-LOADER-ERROR stub: {msg}");
    exit_qemu(EXIT_FAIL)
}

/// The firmware tables the stub reads, with the lifetime of boot services.
struct Firmware {
    st: &'static efi::SystemTable,
    bs: &'static efi::BootServices,
}

#[allow(unsafe_code)]
fn firmware(system_table: *const efi::SystemTable) -> Result<Firmware, &'static str> {
    if system_table.is_null() {
        return Err("no system table");
    }
    // SAFETY: firmware passes a valid EFI_SYSTEM_TABLE to the image entry
    // point; it stays valid until ExitBootServices, and the stub stops using
    // this reference before calling it (only the fields copied out remain).
    let st = unsafe { &*system_table };
    if st.boot_services.is_null() {
        return Err("no boot services");
    }
    // SAFETY: as above, for the boot services table the system table names.
    let bs = unsafe { &*st.boot_services };
    Ok(Firmware { st, bs })
}

impl Firmware {
    /// `pages` pages of LoaderData, as a zeroed slice at its physical address.
    #[allow(unsafe_code)]
    fn allocate(&self, pages: usize) -> Result<(u64, &'static mut [u8]), &'static str> {
        let mut phys = 0u64;
        // SAFETY: AllocatePages with valid arguments and a valid out pointer,
        // called before ExitBootServices.
        let status = unsafe {
            (self.bs.allocate_pages)(efi::ALLOCATE_ANY_PAGES, efi::LOADER_DATA, pages, &mut phys)
        };
        if status != efi::SUCCESS || phys == 0 || !phys.is_multiple_of(PAGE_SIZE) {
            return Err("AllocatePages failed");
        }
        // SAFETY: the firmware just gave these pages to the stub, which owns
        // them from here on; UEFI identity-maps memory, so the physical
        // address is a valid pointer, and nothing else refers to them.
        let mem =
            unsafe { core::slice::from_raw_parts_mut(phys as *mut u8, pages * PAGE_SIZE as usize) };
        mem.fill(0);
        Ok((phys, mem))
    }

    fn config_table(&self, guid: &[u8; 16]) -> Option<*const c_void> {
        let tables = self.st.configuration_table;
        if tables.is_null() {
            return None;
        }
        (0..self.st.number_of_table_entries).find_map(|i| {
            #[allow(unsafe_code)]
            // SAFETY: the system table lists `number_of_table_entries`
            // entries at `configuration_table`.
            let t = unsafe { &*tables.wrapping_add(i) };
            (&t.vendor_guid == guid && !t.vendor_table.is_null()).then_some(t.vendor_table)
        })
    }

    /// The firmware vendor as UTF-8 in `buf`.
    #[allow(unsafe_code)]
    fn vendor<'b>(&self, buf: &'b mut [u8; 256]) -> &'b str {
        let p = self.st.firmware_vendor;
        let mut len = 0;
        if !p.is_null() {
            let units = (0..120).map_while(|i| {
                // SAFETY: firmware_vendor is a NUL-terminated UCS-2 string;
                // reading stops at the NUL (or after 120 units).
                let u = unsafe { p.wrapping_add(i).read_unaligned() };
                (u != 0).then_some(u)
            });
            for c in core::char::decode_utf16(units) {
                let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
                if len + c.len_utf8() > buf.len() {
                    break;
                }
                len += c.encode_utf8(&mut buf[len..]).len();
            }
        }
        core::str::from_utf8(&buf[..len]).unwrap_or("")
    }
}

/// The GOP framebuffer, if the current mode is 32-bit BGRX or RGBX
/// (ADR 0003: other formats are reported as no framebuffer).
#[allow(unsafe_code)]
fn read_framebuffer(fw: &Firmware, header: &mut BootInfoV1) {
    let mut gop = core::mem::MaybeUninit::<*mut c_void>::uninit();
    // SAFETY: LocateProtocol with a valid GUID and out pointer, before
    // ExitBootServices.
    let status = unsafe {
        (fw.bs.locate_protocol)(
            &efi::GRAPHICS_OUTPUT_PROTOCOL,
            core::ptr::null_mut(),
            gop.as_mut_ptr(),
        )
    };
    if status != efi::SUCCESS {
        return;
    }
    // SAFETY: on success LocateProtocol wrote the out pointer.
    let gop = unsafe { gop.assume_init() }.cast::<efi::GraphicsOutput>();
    if gop.is_null() {
        return;
    }
    // SAFETY: LocateProtocol returned a GOP instance, valid until
    // ExitBootServices; the stub reads it before then.
    let mode = unsafe { (*gop).mode };
    if mode.is_null() {
        return;
    }
    // SAFETY: as above, for the mode structure the GOP points at.
    let mode = unsafe { &*mode };
    if mode.info.is_null() {
        return;
    }
    // SAFETY: as above, for the current mode's information.
    let info = unsafe { &*mode.info };
    let format = match info.pixel_format {
        0 => FB_FORMAT_RGBX,
        1 => FB_FORMAT_BGRX,
        _ => return,
    };
    header.flags.set(header.flags.get() | FLAG_FRAMEBUFFER);
    header.fb_phys.set(mode.frame_buffer_base);
    header.fb_size.set(mode.frame_buffer_size as u64);
    header.fb_width.set(info.horizontal_resolution);
    header.fb_height.set(info.vertical_resolution);
    header
        .fb_stride
        .set(info.pixels_per_scan_line.saturating_mul(4));
    header.fb_format.set(format);
}

/// The RSDP: its address and its first 20 or 36 bytes.
#[allow(unsafe_code)]
fn read_rsdp(fw: &Firmware, header: &mut BootInfoV1) -> Result<(), &'static str> {
    let table = fw
        .config_table(&efi::ACPI_20_TABLE)
        .or_else(|| fw.config_table(&efi::ACPI_10_TABLE))
        .ok_or("no ACPI RSDP in the configuration table")?;
    let mut raw = [0u8; 36];
    // SAFETY: the ACPI configuration table entry points at an RSDP, which
    // is at least 20 bytes; the 36-byte read is only kept for revision >= 2,
    // whose RSDP is 36 bytes or more.
    unsafe { core::ptr::copy_nonoverlapping(table.cast::<u8>(), raw.as_mut_ptr(), 20) };
    let len = if raw[15] >= 2 { 36 } else { 20 };
    if len == 36 {
        // SAFETY: as above; this RSDP is revision 2 or later.
        unsafe { core::ptr::copy_nonoverlapping(table.cast::<u8>(), raw.as_mut_ptr(), 36) };
    }
    header.rsdp_phys.set(table as u64);
    header.rsdp = raw;
    header.rsdp_len.set(len);
    Ok(())
}

fn boot(
    image: *mut c_void,
    system_table: *const efi::SystemTable,
) -> Result<core::convert::Infallible, &'static str> {
    let fw = firmware(system_table)?;
    let elf = match parse(KERNEL, &Limits::KERNEL) {
        Ok(elf) => elf,
        Err(e) => {
            let _ = writeln!(Serial, "FZKML-LOADER-ERROR invalid-elf: {e}");
            exit_qemu(EXIT_FAIL)
        }
    };
    let cmdline = core::str::from_utf8(CMDLINE).map_err(|_| "command line is not UTF-8")?;
    let cmdline = cmdline.trim_end_matches(['\n', '\r']);

    // Kernel image: one block covering every segment's pages.
    let (vstart, vend) = elf.vaddr_range();
    let virt_start = vstart & !(PAGE_SIZE - 1);
    let span = u64::try_from(vend)
        .map_err(|_| "kernel ends at 2^64")?
        .next_multiple_of(PAGE_SIZE)
        - virt_start;
    let (kernel_phys, kernel_mem) = fw.allocate((span / PAGE_SIZE) as usize)?;
    for seg in elf.load_segments() {
        let at = (seg.header.p_vaddr - virt_start) as usize;
        kernel_mem[at..at + seg.data.len()].copy_from_slice(seg.data);
    }
    let initrd = if INITRD.is_empty() {
        None
    } else {
        let size = INITRD.len() as u64;
        let (phys, mem) = fw.allocate(size.div_ceil(PAGE_SIZE) as usize)?;
        mem[..INITRD.len()].copy_from_slice(INITRD);
        Some((phys, size))
    };
    let (stack_phys, stack_mem) = fw.allocate(STACK_PAGES)?;
    let (bootinfo_phys, bootinfo_mem) = fw.allocate(BOOTINFO_PAGES)?;
    let (pool_phys, pool) = fw.allocate(POOL_PAGES)?;
    let (_, scratch) = fw.allocate(SCRATCH_PAGES)?;
    let (raw_map, entries) = scratch.split_at_mut(RAW_MAP_BYTES);
    let entries = <[MemoryMapEntry]>::mut_from_bytes(&mut entries[..3 * MAX_ENTRIES * 24])
        .map_err(|_| "scratch layout")?;
    let (input, rest) = entries.split_at_mut(MAX_ENTRIES);
    let (work, map) = rest.split_at_mut(MAX_ENTRIES);

    let mut header = BootInfoV1::new_zeroed();
    header.boot_source.set(BOOT_SOURCE_UEFI);
    header.uefi_revision.set(fw.st.hdr.revision);
    header.firmware_revision.set(fw.st.firmware_revision);
    read_rsdp(&fw, &mut header)?;
    if let Some(smbios) = fw
        .config_table(&efi::SMBIOS3_TABLE)
        .or_else(|| fw.config_table(&efi::SMBIOS_TABLE))
    {
        header.flags.set(header.flags.get() | FLAG_SMBIOS);
        header.smbios_phys.set(smbios as u64);
    }
    read_framebuffer(&fw, &mut header);
    let mut vendor_buf = [0u8; 256];
    let vendor = fw.vendor(&mut vendor_buf);

    let (raw_len, desc_size) = exit_boot_services(&fw, image, raw_map)?;
    // From here on: no firmware calls, interrupts masked.
    cli();

    let mut n = 0;
    for d in raw_map[..raw_len].chunks_exact(desc_size) {
        let d = efi::Descriptor::read(d);
        if d.pages == 0 {
            continue;
        }
        *input.get_mut(n).ok_or("memory map: too many entries")? =
            MemoryMapEntry::new(d.phys_start, d.pages * PAGE_SIZE, memmap::translate(d.kind));
        n += 1;
    }
    let mut overrides = [
        (kernel_phys, span, MemoryKind::KernelImage),
        (stack_phys, MIN_STACK_SIZE, MemoryKind::BootStack),
        (
            bootinfo_phys,
            BOOTINFO_PAGES as u64 * PAGE_SIZE,
            MemoryKind::BootInfo,
        ),
        (
            pool_phys,
            POOL_PAGES as u64 * PAGE_SIZE,
            MemoryKind::BootStructures,
        ),
        (0, 0, MemoryKind::Initramfs),
    ];
    let mut n_overrides = overrides.len() - 1;
    if let Some((phys, size)) = initrd {
        overrides[n_overrides] = (
            phys,
            size.next_multiple_of(PAGE_SIZE),
            MemoryKind::Initramfs,
        );
        n_overrides += 1;
    }
    let count = memmap::canonical(&input[..n], &overrides[..n_overrides], work, map)?;
    let map = &map[..count];

    // GDT on page 0 of the pool; the tables after it.
    let (gdt_page, tables_pool) = pool.split_at_mut(PAGE_SIZE as usize);
    for (i, d) in GDT.iter().enumerate() {
        gdt_page[i * 8..i * 8 + 8].copy_from_slice(&d.to_le_bytes());
    }
    let mut tables = Tables::new(tables_pool, pool_phys + PAGE_SIZE, 0)?;
    for e in map
        .iter()
        .filter(|e| e.memory_kind().is_some_and(MemoryKind::is_ram))
    {
        let (s, end) = (e.phys_start.get(), e.phys_start.get() + e.length.get());
        // Identity map, so the stub keeps running after the CR3 switch.
        tables.map_range(0, s, end, WRITABLE)?;
        tables.map_range(PHYSMAP_VIRT_BASE, s, end, WRITABLE | NO_EXECUTE)?;
    }
    for seg in elf.load_segments() {
        let h = seg.header;
        let first = h.p_vaddr & !(PAGE_SIZE - 1);
        let last = (h.p_vaddr + h.p_memsz).next_multiple_of(PAGE_SIZE);
        let mut flags = 0;
        if seg.writable() {
            flags |= WRITABLE;
        }
        if !seg.executable() {
            flags |= NO_EXECUTE;
        }
        let mut v = first;
        while v < last {
            tables.map_page(v, kernel_phys + (v - virt_start), flags)?;
            v += PAGE_SIZE;
        }
    }
    let root = tables.root;

    header.bootinfo_phys.set(bootinfo_phys);
    header.physmap_virt_base.set(PHYSMAP_VIRT_BASE);
    header.page_table_root_phys.set(root);
    header.kernel_phys_start.set(kernel_phys);
    header.kernel_virt_start.set(virt_start);
    header.kernel_size.set(span);
    header.kernel_entry_virt.set(elf.entry());
    header.stack_phys.set(stack_phys);
    header.stack_size.set(MIN_STACK_SIZE);
    if let Some((phys, size)) = initrd {
        header.flags.set(header.flags.get() | FLAG_INITRAMFS);
        header.initramfs_phys.set(phys);
        header.initramfs_size.set(size);
    }
    let parts = BootInfoParts {
        header,
        memory_map: map,
        loader_name: LOADER_NAME,
        firmware_vendor: vendor,
        cmdline,
    };
    if let Err(e) = parts.encode(bootinfo_mem) {
        let _ = writeln!(Serial, "FZKML-LOADER-ERROR bootinfo: {e:?}");
        exit_qemu(EXIT_FAIL);
    }
    if !CORRUPT.is_empty() {
        corrupt(bootinfo_mem, CORRUPT)?;
        let _ = writeln!(Serial, "fzkml-stub: injected BootInfo fault: {CORRUPT}");
    }
    // The null return address at the top of the stack (already zero).
    let top = stack_mem.len() - 8;
    stack_mem[top..].fill(0);

    let _ = writeln!(
        Serial,
        "fzkml-stub: kernel {kernel_phys:#x}+{span:#x} entry {:#x}, {count} map entries",
        elf.entry()
    );
    enter(Handoff {
        root,
        gdt_virt: PHYSMAP_VIRT_BASE + pool_phys,
        rsp: PHYSMAP_VIRT_BASE + stack_phys + MIN_STACK_SIZE - 8,
        rdi: PHYSMAP_VIRT_BASE + bootinfo_phys,
        entry: elf.entry(),
    })
}

/// Inject a fault into an encoded BootInfo, after the encoder validated it,
/// so the kernel's own validation is what catches it (KOS-107).
fn corrupt(bytes: &mut [u8], fault: &str) -> Result<(), &'static str> {
    let header = BootInfoV1::mut_from_prefix(bytes)
        .map_err(|_| "corrupt: short buffer")?
        .0;
    match fault {
        // Code 2 BadMagic.
        "magic" => header.magic[0] ^= 0xFF,
        // Code 3 UnsupportedVersion.
        "version" => header.version.set(2),
        // Code 13 MemoryMapOverlap: the first entry grows one page into
        // the second. The map stays sorted, so the overlap is the first
        // check that fails.
        "overlap" => {
            let off = header.memory_map_off.get() as usize;
            let count = header.memory_map_count.get() as usize;
            let map = <[MemoryMapEntry]>::mut_from_bytes(&mut bytes[off..off + count * 24])
                .map_err(|_| "corrupt: map layout")?;
            let [first, second, ..] = map else {
                return Err("corrupt: fewer than two map entries");
            };
            let len = second.phys_start.get() - first.phys_start.get() + PAGE_SIZE;
            first.length.set(len);
        }
        _ => return Err("corrupt: unknown fault"),
    }
    Ok(())
}

/// GetMemoryMap then ExitBootServices, retried if the map key goes stale.
/// Returns the map's length in `buf` and the descriptor size.
#[allow(unsafe_code)]
fn exit_boot_services(
    fw: &Firmware,
    image: *mut c_void,
    buf: &mut [u8],
) -> Result<(usize, usize), &'static str> {
    // SAFETY: SetWatchdogTimer(0, ...) disables the watchdog; valid before
    // ExitBootServices. A failure here is harmless.
    let _ = unsafe { (fw.bs.set_watchdog_timer)(0, 0, 0, core::ptr::null()) };
    for _ in 0..3 {
        let (mut size, mut key, mut desc_size, mut version) = (buf.len(), 0usize, 0usize, 0u32);
        // SAFETY: GetMemoryMap with a buffer of `size` bytes and valid out
        // pointers, before ExitBootServices.
        let status = unsafe {
            (fw.bs.get_memory_map)(
                &mut size,
                buf.as_mut_ptr(),
                &mut key,
                &mut desc_size,
                &mut version,
            )
        };
        if status != efi::SUCCESS || desc_size < 40 || size > buf.len() {
            return Err("GetMemoryMap failed");
        }
        // SAFETY: ExitBootServices with this image's handle and the key of
        // the map just read. On success the firmware's boot services are
        // gone; the stub makes no further firmware calls.
        let status = unsafe { (fw.bs.exit_boot_services)(image, key) };
        if status == efi::SUCCESS {
            return Ok((size, desc_size));
        }
    }
    Err("ExitBootServices failed")
}

/// What the final jump loads.
#[derive(Debug)]
struct Handoff {
    root: u64,
    gdt_virt: u64,
    rsp: u64,
    rdi: u64,
    entry: u64,
}

/// Set EFER.NXE and CR0.WP, switch to the new page tables and GDT, load the
/// segments, stack and BootInfo pointer, and jump to the kernel.
#[allow(unsafe_code)]
fn enter(h: Handoff) -> ! {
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

#[allow(unsafe_code)]
fn cli() {
    // SAFETY: masks interrupts; the stub owns the machine after
    // ExitBootServices.
    unsafe { asm!("cli", options(nomem, nostack)) };
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    let _ = writeln!(Serial, "fzkml-panic: kernel-boot stub: {}", info.message());
    exit_qemu(EXIT_FAIL)
}

/// COM1, polled. The firmware has already initialised it.
#[derive(Debug)]
struct Serial;

impl Write for Serial {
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

fn serial_byte(b: u8) {
    for _ in 0..100_000 {
        if inb(COM1 + 5) & (1 << 5) != 0 {
            break;
        }
        core::hint::spin_loop();
    }
    outb(COM1, b);
}

fn exit_qemu(value: u8) -> ! {
    outb(DEBUG_EXIT, value);
    loop {
        cli();
        core::hint::spin_loop();
    }
}

#[allow(unsafe_code)]
fn outb(port: u16, value: u8) {
    // SAFETY: writes one byte to COM1 or the debug-exit port, which have no
    // memory side effects.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags))
    };
}

#[allow(unsafe_code)]
fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: reads the COM1 line status register, which has no side
    // effects on read.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags))
    };
    value
}
