//! FZKML UEFI loader (KOS-104).
//!
//! The firmware runs it as `\EFI\BOOT\BOOTX64.EFI`. It follows ADR 0004,
//! "The UEFI path":
//!
//! 1. checks the CPU baseline (long mode, NX, PAE);
//! 2. reads `\FZKML\KERNEL.ELF`, and `INITRD.IMG` and `CMDLINE.TXT` when
//!    present, from the volume it was loaded from, and prints
//!    `kernel-sha256 <hex>`;
//! 3. loads the ELF with `fzkml-elf`, and collects the GOP framebuffer, the
//!    RSDP and SMBIOS entry points, the firmware vendor and revision, and
//!    an `EFI_RNG_PROTOCOL` seed;
//! 4. allocates the kernel image, stack, BootInfo and page tables;
//! 5. disables the watchdog, takes the final memory map and calls
//!    `ExitBootServices`, retrying a fixed number of times; after that it
//!    calls no firmware service at all, and it never calls runtime
//!    services;
//! 6. translates the memory map, builds the page tables (an identity map
//!    and the physmap of the RAM set, the kernel at its ELF addresses),
//!    encodes BootInfo with `fzkml-boot-info`, and enters the kernel per
//!    ADR 0003.
//!
//! A failure prints `FZKML-LOADER-ERROR <name>: <detail>` on COM1 and, while
//! boot services last, on the firmware console, then halts. The names are
//! ADR 0004's. With the `qemu-test` feature it then exits QEMU with 0x11.
//!
//! `ExitBootServices` is called through the raw boot-services table, not
//! `uefi::boot::exit_boot_services`: on failure that function resets the
//! machine through runtime services, and ADR 0004 requires an
//! `exit-boot-services` error instead.

#![no_std]
#![no_main]

mod arch;
mod files;
mod memmap;
mod paging;

use core::fmt::{self, Write as _};
#[cfg(target_os = "uefi")]
use core::panic::PanicInfo;
use core::ptr::NonNull;

use fzkml_boot_info::{
    BOOT_SOURCE_UEFI, BootInfoParts, BootInfoV1, ENTROPY_FIRMWARE_SEED, ENTROPY_RDRAND,
    ENTROPY_RDSEED, ENTROPY_SEED_LEN, EncodeError, FB_FORMAT_BGRX, FB_FORMAT_RGBX,
    FLAG_FRAMEBUFFER, FLAG_INITRAMFS, FLAG_SMBIOS, MAX_CMDLINE_LEN, MIN_STACK_SIZE, MemoryKind,
    MemoryMapEntry, PAGE_SIZE, PHYSMAP_VIRT_BASE,
};
use fzkml_elf::{ElfError, Limits};
use sha2::{Digest, Sha256};
use uefi::boot::{self, AllocateType, MemoryType, OpenProtocolAttributes, OpenProtocolParams};
use uefi::proto::console::gop::{GraphicsOutput, PixelFormat};
use uefi::proto::rng::Rng;
use uefi::table::cfg::ConfigTableEntry;
use uefi::{Status, cstr16, entry};
use zerocopy::{FromBytes, FromZeros};

use arch::{Handoff, Serial};
use paging::{NO_EXECUTE, Tables, WRITABLE};

const LOADER_NAME: &str = concat!("fzkml-boot-uefi ", env!("CARGO_PKG_VERSION"));
const STACK_PAGES: usize = (MIN_STACK_SIZE / PAGE_SIZE) as usize;
const BOOTINFO_PAGES: usize = 16;
/// Page tables, with the GDT on page 0.
const POOL_PAGES: usize = 1024;
/// The firmware memory map, then three arrays of 1024 entries.
const RAW_MAP_BYTES: usize = 64 * 1024;
const MAX_ENTRIES: usize = 1024;
const SCRATCH_PAGES: usize = (RAW_MAP_BYTES + 3 * MAX_ENTRIES * 24).div_ceil(4096);
const MAX_INITRD: u64 = 512 << 20;
const EXIT_ATTEMPTS: usize = 3;

/// Why the loader stopped: an ADR 0004 error name and a detail.
#[derive(Debug)]
pub(crate) struct Failure {
    name: &'static str,
    detail: Detail,
}

#[derive(Debug)]
enum Detail {
    Text(&'static str),
    Status(&'static str, Status),
    Elf(ElfError),
    Encode(EncodeError),
}

impl Failure {
    pub(crate) fn text(name: &'static str, detail: &'static str) -> Self {
        Failure {
            name,
            detail: Detail::Text(detail),
        }
    }

    pub(crate) fn status(name: &'static str, what: &'static str, status: Status) -> Self {
        Failure {
            name,
            detail: Detail::Status(what, status),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FZKML-LOADER-ERROR {}: ", self.name)?;
        match &self.detail {
            Detail::Text(t) => f.write_str(t),
            Detail::Status(what, s) => write!(f, "{what}: {s:?}"),
            Detail::Elf(e) => write!(f, "KERNEL.ELF: {e}"),
            Detail::Encode(e) => write!(f, "{e:?}"),
        }
    }
}

#[entry]
fn main() -> Status {
    match load() {
        Ok(never) => match never {},
        Err(failure) => {
            let _ = writeln!(Serial, "{failure}");
            if !BOOT_SERVICES_GONE.load(core::sync::atomic::Ordering::Relaxed) {
                uefi::system::with_stdout(|out| {
                    let _ = writeln!(out, "{failure}\r");
                });
            }
            arch::halt_failed()
        }
    }
}

/// Set once `ExitBootServices` has succeeded.
static BOOT_SERVICES_GONE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// `pages` pages of LoaderData, zeroed, at their (identity-mapped)
/// physical address.
#[allow(unsafe_code)]
pub(crate) fn alloc_pages(pages: usize) -> Result<(u64, &'static mut [u8]), Failure> {
    let ptr: NonNull<u8> =
        boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, pages)
            .map_err(|e| Failure::status("out-of-memory", "AllocatePages", e.status()))?;
    // SAFETY: the firmware just gave these pages to the loader, which owns
    // them from here on and never frees them; UEFI identity-maps memory, so
    // the address is a valid pointer for `pages` pages, and nothing else
    // refers to them.
    let mem = unsafe { core::slice::from_raw_parts_mut(ptr.as_ptr(), pages * PAGE_SIZE as usize) };
    mem.fill(0);
    Ok((ptr.as_ptr() as u64, mem))
}

fn load() -> Result<core::convert::Infallible, Failure> {
    let _ = writeln!(Serial, "\n{LOADER_NAME}");
    let (rdrand, rdseed) = arch::cpu_baseline().ok_or(Failure::text(
        "unsupported-cpu",
        "long mode, NX and PAE are required",
    ))?;

    // Step 2: the files.
    let (kernel_file, initrd, cmdline_file) = {
        let mut fs = boot::get_image_file_system(boot::image_handle())
            .map_err(|e| Failure::status("read-error", "loader volume", e.status()))?;
        let mut root = fs
            .open_volume()
            .map_err(|e| Failure::status("read-error", "loader volume", e.status()))?;
        let kernel = files::read(
            &mut root,
            cstr16!("\\FZKML\\KERNEL.ELF"),
            Limits::KERNEL.max_file_size,
            "KERNEL.ELF",
        )?
        .ok_or(Failure::text(
            "missing-kernel",
            "\\FZKML\\KERNEL.ELF not found",
        ))?;
        let initrd = files::read(
            &mut root,
            cstr16!("\\FZKML\\INITRD.IMG"),
            MAX_INITRD,
            "INITRD.IMG",
        )?
        .filter(|f| !f.bytes.is_empty());
        let cmdline = files::read(
            &mut root,
            cstr16!("\\FZKML\\CMDLINE.TXT"),
            u64::from(MAX_CMDLINE_LEN),
            "CMDLINE.TXT",
        )?;
        (kernel, initrd, cmdline)
    };
    let digest = Sha256::digest(kernel_file.bytes);
    let _ = write!(Serial, "kernel-sha256 ");
    for b in digest {
        let _ = write!(Serial, "{b:02x}");
    }
    let _ = writeln!(Serial);
    let cmdline = match &cmdline_file {
        Some(f) => core::str::from_utf8(f.bytes)
            .map_err(|_| Failure::text("read-error", "CMDLINE.TXT is not UTF-8"))?
            .trim_end_matches(['\n', '\r']),
        None => "",
    };

    // Step 3: the ELF and the firmware's tables.
    let elf = fzkml_elf::parse(kernel_file.bytes, &Limits::KERNEL).map_err(|e| Failure {
        name: "invalid-elf",
        detail: Detail::Elf(e),
    })?;
    let mut header = BootInfoV1::new_zeroed();
    header.boot_source.set(BOOT_SOURCE_UEFI);
    header.uefi_revision.set(
        u32::from(uefi::system::uefi_revision().major()) << 16
            | u32::from(uefi::system::uefi_revision().minor()),
    );
    header
        .firmware_revision
        .set(uefi::system::firmware_revision());
    read_config_tables(&mut header)?;
    read_framebuffer(&mut header);
    let mut entropy = 0;
    if rdrand {
        entropy |= ENTROPY_RDRAND;
    }
    if rdseed {
        entropy |= ENTROPY_RDSEED;
    }
    if let Some(seed) = firmware_seed() {
        entropy |= ENTROPY_FIRMWARE_SEED;
        header.entropy_seed = seed;
        header.entropy_seed_len.set(ENTROPY_SEED_LEN);
    }
    header.entropy_flags.set(entropy);
    let mut vendor_buf = [0u8; 256];
    let vendor = firmware_vendor(&mut vendor_buf);

    // Step 4: allocations; the kernel image is one block covering every
    // segment's pages.
    let (vstart, vend) = elf.vaddr_range();
    let virt_start = vstart & !(PAGE_SIZE - 1);
    let span = u64::try_from(vend)
        .map_err(|_| Failure::text("invalid-elf", "kernel ends at 2^64"))?
        .next_multiple_of(PAGE_SIZE)
        - virt_start;
    let (kernel_phys, kernel_mem) = alloc_pages((span / PAGE_SIZE) as usize)?;
    for seg in elf.load_segments() {
        let at = (seg.header.p_vaddr - virt_start) as usize;
        kernel_mem[at..at + seg.data.len()].copy_from_slice(seg.data);
    }
    let (stack_phys, stack_mem) = alloc_pages(STACK_PAGES)?;
    let (bootinfo_phys, bootinfo_mem) = alloc_pages(BOOTINFO_PAGES)?;
    let (pool_phys, pool) = alloc_pages(POOL_PAGES)?;
    let (_, scratch) = alloc_pages(SCRATCH_PAGES)?;
    let (raw_map, entries) = scratch.split_at_mut(RAW_MAP_BYTES);
    let entries = <[MemoryMapEntry]>::mut_from_bytes(&mut entries[..3 * MAX_ENTRIES * 24])
        .map_err(|_| Failure::text("out-of-memory", "scratch layout"))?;
    let (input, rest) = entries.split_at_mut(MAX_ENTRIES);
    let (work, map) = rest.split_at_mut(MAX_ENTRIES);

    // Step 5: leave boot services.
    let _ = boot::set_watchdog_timer(0, 0x10000, None);
    let (raw_len, desc_size) = exit_boot_services(raw_map)?;
    BOOT_SERVICES_GONE.store(true, core::sync::atomic::Ordering::Relaxed);
    arch::cli();

    #[cfg(feature = "qemu-test")]
    print_raw_map(&raw_map[..raw_len], desc_size);

    // Step 6: the memory map, page tables and BootInfo.
    let mut n = 0;
    for d in raw_map[..raw_len].chunks_exact(desc_size) {
        let u32_at = |i: usize| u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
        let u64_at = |i: usize| u64::from(u32_at(i)) | u64::from(u32_at(i + 4)) << 32;
        let (kind, start, pages) = (u32_at(0), u64_at(8), u64_at(24));
        if pages == 0 {
            continue;
        }
        *input
            .get_mut(n)
            .ok_or(Failure::text("bootinfo", "memory map has too many entries"))? =
            MemoryMapEntry::new(start, pages * PAGE_SIZE, memmap::translate(kind));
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
    if let Some(f) = &initrd {
        let size = f.bytes.len() as u64;
        overrides[n_overrides] = (
            f.phys,
            size.next_multiple_of(PAGE_SIZE),
            MemoryKind::Initramfs,
        );
        n_overrides += 1;
        header.flags.set(header.flags.get() | FLAG_INITRAMFS);
        header.initramfs_phys.set(f.phys);
        header.initramfs_size.set(size);
    }
    let count = memmap::canonical(&input[..n], &overrides[..n_overrides], work, map)
        .map_err(|e| Failure::text("bootinfo", e))?;
    let map = &map[..count];

    let (gdt_page, tables_pool) = pool.split_at_mut(PAGE_SIZE as usize);
    for (i, d) in arch::GDT.iter().enumerate() {
        gdt_page[i * 8..i * 8 + 8].copy_from_slice(&d.to_le_bytes());
    }
    let tables_err = |e| Failure::text("out-of-memory", e);
    let mut tables = Tables::new(tables_pool, pool_phys + PAGE_SIZE, 0).map_err(tables_err)?;
    for e in map
        .iter()
        .filter(|e| e.memory_kind().is_some_and(MemoryKind::is_ram))
    {
        let (s, end) = (e.phys_start.get(), e.phys_start.get() + e.length.get());
        // Identity map, so the loader keeps running after the CR3 switch.
        tables.map_range(0, s, end, WRITABLE).map_err(tables_err)?;
        tables
            .map_range(PHYSMAP_VIRT_BASE, s, end, WRITABLE | NO_EXECUTE)
            .map_err(tables_err)?;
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
            tables
                .map_page(v, kernel_phys + (v - virt_start), flags)
                .map_err(tables_err)?;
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
    let parts = BootInfoParts {
        header,
        memory_map: map,
        loader_name: LOADER_NAME,
        firmware_vendor: vendor,
        cmdline,
    };
    parts.encode(bootinfo_mem).map_err(|e| Failure {
        name: "bootinfo",
        detail: Detail::Encode(e),
    })?;
    let top = stack_mem.len() - 8;
    stack_mem[top..].fill(0);

    let _ = writeln!(
        Serial,
        "loader: kernel {kernel_phys:#x}+{span:#x} entry {:#x}, {count} map entries; entering kernel",
        elf.entry()
    );
    arch::enter(&Handoff {
        root,
        gdt_virt: PHYSMAP_VIRT_BASE + pool_phys,
        rsp: PHYSMAP_VIRT_BASE + stack_phys + MIN_STACK_SIZE - 8,
        rdi: PHYSMAP_VIRT_BASE + bootinfo_phys,
        entry: elf.entry(),
    })
}

/// The ACPI RSDP (required: BootInfo v1 has no "absent" for it) and the
/// SMBIOS entry point (optional), from the configuration table.
#[allow(unsafe_code)]
fn read_config_tables(header: &mut BootInfoV1) -> Result<(), Failure> {
    let find = |guid| {
        uefi::system::with_config_table(|t| {
            t.iter()
                .find(|e| e.guid == guid && !e.address.is_null())
                .map(|e| e.address.cast::<u8>())
        })
    };
    let rsdp = find(ConfigTableEntry::ACPI2_GUID)
        .or_else(|| find(ConfigTableEntry::ACPI_GUID))
        .ok_or(Failure::text(
            "bootinfo",
            "no ACPI RSDP in the configuration table",
        ))?;
    let mut raw = [0u8; 36];
    // SAFETY: an ACPI configuration table entry points at an RSDP, which is
    // at least 20 bytes long.
    unsafe { core::ptr::copy_nonoverlapping(rsdp, raw.as_mut_ptr(), 20) };
    let len = if raw[15] >= 2 { 36 } else { 20 };
    if len == 36 {
        // SAFETY: an RSDP of revision 2 or later is at least 36 bytes long.
        unsafe { core::ptr::copy_nonoverlapping(rsdp, raw.as_mut_ptr(), 36) };
    }
    header.rsdp_phys.set(rsdp as u64);
    header.rsdp = raw;
    header.rsdp_len.set(len);
    if let Some(smbios) =
        find(ConfigTableEntry::SMBIOS3_GUID).or_else(|| find(ConfigTableEntry::SMBIOS_GUID))
    {
        header.flags.set(header.flags.get() | FLAG_SMBIOS);
        header.smbios_phys.set(smbios as u64);
    }
    Ok(())
}

/// The GOP framebuffer, if the current mode is 32-bit BGRX or RGBX (ADR
/// 0003: other formats are reported as no framebuffer).
#[allow(unsafe_code)]
fn read_framebuffer(header: &mut BootInfoV1) {
    let Ok(handle) = boot::get_handle_for_protocol::<GraphicsOutput>() else {
        return;
    };
    // SAFETY: GetProtocol does not take the GOP from the console driver;
    // the handle and protocol stay valid while boot services run, and the
    // ScopedProtocol is dropped at the end of this function, before
    // ExitBootServices.
    let gop = unsafe {
        boot::open_protocol::<GraphicsOutput>(
            OpenProtocolParams {
                handle,
                agent: boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
    };
    let Ok(mut gop) = gop else {
        return;
    };
    let info = gop.current_mode_info();
    let format = match info.pixel_format() {
        PixelFormat::Rgb => FB_FORMAT_RGBX,
        PixelFormat::Bgr => FB_FORMAT_BGRX,
        _ => return,
    };
    let (width, height) = info.resolution();
    let stride = info.stride() * 4;
    let mut fb = gop.frame_buffer();
    header.flags.set(header.flags.get() | FLAG_FRAMEBUFFER);
    header.fb_phys.set(fb.as_mut_ptr() as u64);
    header.fb_size.set(fb.size() as u64);
    header.fb_width.set(width as u32);
    header.fb_height.set(height as u32);
    header.fb_stride.set(stride as u32);
    header.fb_format.set(format);
}

/// 32 bytes from `EFI_RNG_PROTOCOL`, when the firmware has one.
fn firmware_seed() -> Option<[u8; 32]> {
    let handle = boot::get_handle_for_protocol::<Rng>().ok()?;
    let mut rng = boot::open_protocol_exclusive::<Rng>(handle).ok()?;
    let mut seed = [0u8; 32];
    rng.get_rng(None, &mut seed).ok()?;
    Some(seed)
}

/// The firmware vendor as UTF-8 in `buf`.
fn firmware_vendor(buf: &mut [u8; 256]) -> &str {
    let units = uefi::system::firmware_vendor()
        .iter()
        .map(|c| u16::from(*c));
    let mut len = 0;
    for c in core::char::decode_utf16(units) {
        let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
        if len + c.len_utf8() > buf.len() {
            break;
        }
        len += c.encode_utf8(&mut buf[len..]).len();
    }
    core::str::from_utf8(&buf[..len]).unwrap_or("")
}

/// Print the firmware's memory map as it returned it, one descriptor of hex
/// bytes per line. `tools/ci/bootinfo_diff.py` decodes the bytes itself and
/// checks BootInfo's map against them (KOS-110).
#[cfg(feature = "qemu-test")]
fn print_raw_map(raw: &[u8], desc_size: usize) {
    use core::fmt::Write;
    let _ = writeln!(arch::Serial, "uefi-map: begin");
    let mut n = 0;
    for d in raw.chunks_exact(desc_size) {
        let _ = write!(arch::Serial, "uefi-map: ");
        for b in d {
            let _ = write!(arch::Serial, "{b:02x}");
        }
        let _ = writeln!(arch::Serial);
        n += 1;
    }
    let _ = writeln!(arch::Serial, "uefi-map: end {n}");
}

/// GetMemoryMap then ExitBootServices, through the raw boot-services
/// table, retried while the map key goes stale. Returns the map's length in
/// `buf` and the descriptor size.
#[allow(unsafe_code)]
fn exit_boot_services(buf: &mut [u8]) -> Result<(usize, usize), Failure> {
    let st = uefi::table::system_table_raw()
        .ok_or(Failure::text("exit-boot-services", "no system table"))?;
    // SAFETY: the system table the entry point received stays valid until
    // ExitBootServices succeeds; only the boot-services pointer is read.
    let bs = unsafe { st.as_ref() }.boot_services;
    // SAFETY: the boot-services table is valid until ExitBootServices
    // succeeds; after that this reference is not used again.
    let bs = unsafe { &*bs };
    let mut last = Status::ABORTED;
    for _ in 0..EXIT_ATTEMPTS {
        let (mut size, mut key, mut desc_size, mut version) = (buf.len(), 0usize, 0usize, 0u32);
        // SAFETY: GetMemoryMap with a buffer of `size` bytes and valid out
        // pointers, while boot services run.
        let status = unsafe {
            (bs.get_memory_map)(
                &mut size,
                buf.as_mut_ptr().cast(),
                &mut key,
                &mut desc_size,
                &mut version,
            )
        };
        if status != Status::SUCCESS || desc_size < 40 || size > buf.len() {
            return Err(Failure::status(
                "exit-boot-services",
                "GetMemoryMap",
                status,
            ));
        }
        // SAFETY: ExitBootServices with this image's handle and the key of
        // the map just read. No protocol is open (every ScopedProtocol was
        // dropped), and on success no firmware service is called again.
        let status = unsafe { (bs.exit_boot_services)(boot::image_handle().as_ptr(), key) };
        if status == Status::SUCCESS {
            return Ok((size, desc_size));
        }
        last = status;
    }
    Err(Failure::status(
        "exit-boot-services",
        "ExitBootServices",
        last,
    ))
}

// Host builds (workspace clippy) link `std` through a dependency, which
// brings its own handler; the loader's matters only on UEFI.
#[cfg(target_os = "uefi")]
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    let _ = writeln!(Serial, "fzkml-panic: loader: {}", info.message());
    arch::halt_failed()
}
