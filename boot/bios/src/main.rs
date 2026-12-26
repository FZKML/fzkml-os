//! FZKML BIOS loader, stage 2 (KOS-106).
//!
//! Stage 1 (`stage1.s`, the boot sector) loads stage 2 at 0x10000. Its
//! real-mode part (`stage2.s`) enables A20, checks the CPU, collects E820,
//! reads `KERNEL.ELF`, `INITRD.IMG` and `CMDLINE.TXT` by LBA as the boot
//! map lists them, copies them to 16 MiB and up, enters long mode with the
//! low 4 GiB identity-mapped and calls [`stage2_main`] with the handoff
//! block. This part follows ADR 0004, "The BIOS path":
//!
//! 1. checks each file against the boot map's SHA-256 (`stale-boot-map`)
//!    and prints `kernel-sha256 <hex>`;
//! 2. loads the ELF with `fzkml-elf`;
//! 3. finds the ACPI RSDP (EBDA, then 0xE0000–0xFFFFF) and the SMBIOS entry
//!    point (0xF0000–0xFFFFF);
//! 4. takes the kernel image, stack, BootInfo and page tables from the
//!    usable E820 range the files were loaded into, right after them;
//! 5. translates E820 (ADR 0003: 1 Usable, 3 AcpiReclaimable, 4 AcpiNvs,
//!    5 BadMemory, anything else Reserved), marks the loader's own memory
//!    `LoaderReclaimable` and its allocations by kind, and builds the
//!    canonical map with `fzkml_boot_info::build_map`;
//! 6. builds the page tables (an identity map and the physmap of the RAM
//!    set, the kernel at its ELF addresses), encodes BootInfo with
//!    `boot_source = bios` and no framebuffer (ADR 0004: no VBE mode in
//!    v1), and enters the kernel per ADR 0003.
//!
//! A failure prints `FZKML-LOADER-ERROR <name>: <detail>` on COM1 and halts;
//! with the `qemu-test` feature it first exits QEMU with 0x11.

#![no_std]
#![no_main]

mod arch;
mod paging;

use core::fmt::{self, Write as _};

use fzkml_boot_info::{
    BOOT_SOURCE_BIOS, BootInfoParts, BootInfoV1, ENTROPY_RDRAND, ENTROPY_RDSEED, EncodeError,
    FLAG_INITRAMFS, FLAG_SMBIOS, MAX_CMDLINE_LEN, MIN_STACK_SIZE, MemoryKind, MemoryMapEntry,
    PAGE_SIZE, PHYSMAP_VIRT_BASE, Range, build_map,
};
use fzkml_elf::{ElfError, Limits};
use sha2::{Digest, Sha256};
use zerocopy::{FromBytes, FromZeros};

use arch::{Handoff, Serial};
use paging::{NO_EXECUTE, Tables, WRITABLE};

// SAFETY: the real-mode part of stage 2. stage2.ld puts its entry first,
// at 0x10000 where stage 1 jumps; it only touches the memory listed at the
// top of the file, all owned by the loader, and calls `stage2_main` with
// the handoff block once in long mode.
#[allow(unsafe_code)]
mod real_mode {
    core::arch::global_asm!(include_str!("stage2.s"), options(att_syntax, raw));
}

// Read by `stage2.s` (`fail`): whether a real-mode failure ends the QEMU
// run. In its own section, which stage2.ld places right after the entry
// code, so the 16-bit code can reach it through DS = 0x1000.
// SAFETY: one byte of data, no code.
#[allow(unsafe_code)]
mod flags {
    core::arch::global_asm!(
        ".pushsection .text.stage2_flags, \"a\"",
        ".globl FZKML_QEMU_TEST",
        "FZKML_QEMU_TEST: .byte {qemu_test}",
        ".popsection",
        qemu_test = const cfg!(feature = "qemu-test") as u8,
    );
}

const LOADER_NAME: &str = concat!("fzkml-boot-bios ", env!("CARGO_PKG_VERSION"));

/// The boot map, read to here by stage 1 (ADR 0004, "Boot map").
const BOOT_MAP: u64 = 0x7E00;
/// The handoff block `stage2.s` fills in: magic "FZK2" at 0, the E820
/// entry count (u16) at 4, the boot drive at 8, then (physical address,
/// length) as two u64s at 16, 32 and 48 for the kernel, initramfs and
/// command line, and the raw E820 entries (24 bytes each) from 128.
const HANDOFF: u64 = 0x86000;
const HANDOFF_MAGIC: u32 = 0x324B_5A46;
const E820_OFFSET: usize = 128;
const E820_MAX: usize = 128;
/// Where `stage2.s` puts the files.
const FILES: u64 = 0x100_0000;
/// The memory the loader used below 1 MiB, all of it reclaimable once the
/// kernel is done with BootInfo: the real-mode stack and the boot map;
/// stage 2, the bounce buffer, the temporary page tables and the handoff
/// block.
const LOW_LOADER: [(u64, u64); 2] = [(0, 0x8000), (0x1_0000, 0x8_7000)];

const STACK_PAGES: u64 = MIN_STACK_SIZE / PAGE_SIZE;
const BOOTINFO_PAGES: u64 = 16;
/// Page tables, with the GDT on page 0.
const POOL_PAGES: u64 = 1024;
/// The canonical map.
const MAX_ENTRIES: usize = 512;
const SCRATCH_PAGES: u64 = (MAX_ENTRIES as u64 * 24).div_ceil(PAGE_SIZE);
/// E820 entries plus the loader's own ranges.
const MAX_RANGES: usize = E820_MAX + 16;
const FOUR_GIB: u64 = 1 << 32;

/// Why the loader stopped: an ADR 0004 error name and a detail.
#[derive(Debug)]
struct Failure {
    name: &'static str,
    detail: Detail,
}

#[derive(Debug)]
enum Detail {
    Text(&'static str),
    Elf(ElfError),
    Encode(EncodeError),
}

impl Failure {
    const fn text(name: &'static str, detail: &'static str) -> Self {
        Failure {
            name,
            detail: Detail::Text(detail),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FZKML-LOADER-ERROR {}: ", self.name)?;
        match &self.detail {
            Detail::Text(t) => f.write_str(t),
            Detail::Elf(e) => write!(f, "KERNEL.ELF: {e}"),
            Detail::Encode(e) => write!(f, "{e:?}"),
        }
    }
}

/// Physical memory as a byte slice.
///
/// # Safety
///
/// `start..start + len` must lie in the low 4 GiB, which `stage2.s`
/// identity-maps, and be memory the loader owns or only reads (the boot
/// map, the handoff block, the files, its own allocations, the BIOS data
/// and ROM areas). Mutable slices must not overlap while both are live.
#[allow(unsafe_code)]
unsafe fn phys(start: u64, len: u64) -> &'static mut [u8] {
    // SAFETY: the caller upholds the contract above: the range is mapped,
    // the loader alone uses it, and it is not aliased.
    unsafe { core::slice::from_raw_parts_mut(start as *mut u8, len as usize) }
}

/// Called by `stage2.s` in long mode, with RDI the handoff block.
// SAFETY: no other symbol in the binary is called `stage2_main`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
extern "sysv64" fn stage2_main(handoff: u64) -> ! {
    match load(handoff) {
        Ok(never) => match never {},
        Err(failure) => {
            let _ = writeln!(Serial, "{failure}");
            arch::halt_failed()
        }
    }
}

/// A file `stage2.s` read.
struct File {
    phys: u64,
    bytes: &'static [u8],
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from(u32_at(b, at)) | u64::from(u32_at(b, at + 4)) << 32
}

/// Bump allocator over `next..end`, zeroing what it hands out.
struct Bump {
    next: u64,
    end: u64,
}

impl Bump {
    #[allow(unsafe_code)]
    fn pages(&mut self, pages: u64) -> Result<(u64, &'static mut [u8]), Failure> {
        let len = pages * PAGE_SIZE;
        let start = self.next;
        if self.end - start < len {
            return Err(Failure::text(
                "out-of-memory",
                "the usable range at 16 MiB is too small",
            ));
        }
        self.next += len;
        // SAFETY: `start..start + len` lies in the usable E820 range the
        // loader took for itself (below 4 GiB, checked in `load`), past the
        // files and every earlier allocation, so nothing else uses it.
        let mem = unsafe { phys(start, len) };
        mem.fill(0);
        Ok((start, mem))
    }
}

#[allow(unsafe_code)]
fn load(handoff: u64) -> Result<core::convert::Infallible, Failure> {
    let _ = writeln!(Serial, "{LOADER_NAME}");
    let (rdrand, rdseed) = arch::cpu_baseline().ok_or(Failure::text(
        "unsupported-cpu",
        "long mode, NX and PAE are required",
    ))?;
    // SAFETY: the handoff block is the page at 0x86000 `stage2.s` filled
    // in; only read from here on.
    let h: &[u8] = unsafe { phys(handoff, PAGE_SIZE) };
    if handoff != HANDOFF || u32_at(h, 0) != HANDOFF_MAGIC {
        return Err(Failure::text("bootinfo", "bad stage-2 handoff block"));
    }
    // SAFETY: the boot map is the sector stage 1 read to 0x7E00; only read.
    let map_sector: &[u8] = unsafe { phys(BOOT_MAP, 512) };

    // Step 1: the files, checked against the boot map.
    let mut files: [Option<File>; 3] = [None, None, None];
    let mut files_end = FILES;
    for (i, slot) in files.iter_mut().enumerate() {
        let (phys_at, len) = (u64_at(h, 16 + 16 * i), u64_at(h, 24 + 16 * i));
        if len == 0 {
            continue;
        }
        // SAFETY: `stage2.s` copied the file to `phys_at..phys_at + len`,
        // above 16 MiB and below 4 GiB, and nothing writes there any more.
        let bytes: &'static [u8] = unsafe { phys(phys_at, len) };
        let record = &map_sector[16 + 48 * i..16 + 48 * (i + 1)];
        if Sha256::digest(bytes).as_slice() != &record[16..48] {
            return Err(Failure::text(
                "stale-boot-map",
                ["KERNEL.ELF", "INITRD.IMG", "CMDLINE.TXT"][i],
            ));
        }
        files_end = files_end.max((phys_at + len).next_multiple_of(PAGE_SIZE));
        *slot = Some(File {
            phys: phys_at,
            bytes,
        });
    }
    let [kernel_file, initrd, cmdline_file] = files;
    let kernel_file = kernel_file.ok_or(Failure::text(
        "missing-kernel",
        "the boot map has no KERNEL.ELF",
    ))?;
    let digest = Sha256::digest(kernel_file.bytes);
    let _ = write!(Serial, "kernel-sha256 ");
    for b in digest {
        let _ = write!(Serial, "{b:02x}");
    }
    let _ = writeln!(Serial);
    let cmdline = match &cmdline_file {
        Some(f) if f.bytes.len() as u64 > u64::from(MAX_CMDLINE_LEN) => {
            return Err(Failure::text("read-error", "CMDLINE.TXT is too long"));
        }
        Some(f) => core::str::from_utf8(f.bytes)
            .map_err(|_| Failure::text("read-error", "CMDLINE.TXT is not UTF-8"))?
            .trim_end_matches(['\n', '\r']),
        None => "",
    };

    // Step 2: the ELF.
    let elf = fzkml_elf::parse(kernel_file.bytes, &Limits::KERNEL).map_err(|e| Failure {
        name: "invalid-elf",
        detail: Detail::Elf(e),
    })?;

    // Step 3: firmware tables.
    let mut header = BootInfoV1::new_zeroed();
    header.boot_source.set(BOOT_SOURCE_BIOS);
    let (rsdp_phys, rsdp, rsdp_len) = find_rsdp().ok_or(Failure::text(
        "bootinfo",
        "no ACPI RSDP in the EBDA or 0xE0000-0xFFFFF",
    ))?;
    header.rsdp_phys.set(rsdp_phys);
    header.rsdp = rsdp;
    header.rsdp_len.set(rsdp_len);
    if let Some(smbios) = find_smbios() {
        header.flags.set(header.flags.get() | FLAG_SMBIOS);
        header.smbios_phys.set(smbios);
    }
    let mut entropy = 0;
    if rdrand {
        entropy |= ENTROPY_RDRAND;
    }
    if rdseed {
        entropy |= ENTROPY_RDSEED;
    }
    header.entropy_flags.set(entropy);

    // Step 4: allocations, from the usable E820 range holding the files.
    let region_end = usable_end(h, files_end).ok_or(Failure::text(
        "out-of-memory",
        "the files at 16 MiB are not in usable memory",
    ))?;
    let mut bump = Bump {
        next: files_end,
        end: region_end.max(files_end),
    };
    let (vstart, vend) = elf.vaddr_range();
    let virt_start = vstart & !(PAGE_SIZE - 1);
    let span = u64::try_from(vend)
        .map_err(|_| Failure::text("invalid-elf", "kernel ends at 2^64"))?
        .next_multiple_of(PAGE_SIZE)
        - virt_start;
    let (kernel_phys, kernel_mem) = bump.pages(span / PAGE_SIZE)?;
    for seg in elf.load_segments() {
        let at = (seg.header.p_vaddr - virt_start) as usize;
        kernel_mem[at..at + seg.data.len()].copy_from_slice(seg.data);
    }
    let (stack_phys, stack_mem) = bump.pages(STACK_PAGES)?;
    let (bootinfo_phys, bootinfo_mem) = bump.pages(BOOTINFO_PAGES)?;
    let (pool_phys, pool) = bump.pages(POOL_PAGES)?;
    let (scratch_phys, scratch) = bump.pages(SCRATCH_PAGES)?;
    let out = <[MemoryMapEntry]>::mut_from_bytes(&mut scratch[..MAX_ENTRIES * 24])
        .map_err(|_| Failure::text("out-of-memory", "scratch layout"))?;

    // Step 5: the memory map.
    let mut ranges = [Range {
        start: 0,
        end: 0,
        kind: MemoryKind::Reserved,
    }; MAX_RANGES];
    let mut n = 0;
    let mut push = |start: u64, len: u64, kind: MemoryKind| -> Result<(), Failure> {
        let slot = ranges
            .get_mut(n)
            .ok_or(Failure::text("bootinfo", "memory map has too many entries"))?;
        *slot = Range {
            start,
            end: start.saturating_add(len),
            kind,
        };
        n += 1;
        Ok(())
    };
    for r in e820(h) {
        push(r.start, r.end - r.start, r.kind)?;
    }
    for (start, end) in LOW_LOADER {
        push(start, end - start, MemoryKind::LoaderReclaimable)?;
    }
    for f in [&kernel_file].into_iter().chain(cmdline_file.as_ref()) {
        // Whole pages: the next file starts on the next page.
        let len = (f.bytes.len() as u64).next_multiple_of(PAGE_SIZE);
        push(f.phys, len, MemoryKind::LoaderReclaimable)?;
    }
    if let Some(f) = &initrd {
        let size = f.bytes.len() as u64;
        push(f.phys, size, MemoryKind::Initramfs)?;
        header.flags.set(header.flags.get() | FLAG_INITRAMFS);
        header.initramfs_phys.set(f.phys);
        header.initramfs_size.set(size);
    }
    push(kernel_phys, span, MemoryKind::KernelImage)?;
    push(stack_phys, MIN_STACK_SIZE, MemoryKind::BootStack)?;
    push(
        bootinfo_phys,
        BOOTINFO_PAGES * PAGE_SIZE,
        MemoryKind::BootInfo,
    )?;
    push(
        pool_phys,
        POOL_PAGES * PAGE_SIZE,
        MemoryKind::BootStructures,
    )?;
    push(
        scratch_phys,
        SCRATCH_PAGES * PAGE_SIZE,
        MemoryKind::LoaderReclaimable,
    )?;
    let mut points = [0u64; 2 * MAX_RANGES];
    let count = build_map(&ranges[..n], &mut points, out)
        .map_err(|_| Failure::text("bootinfo", "memory map has too many entries"))?;
    let map = &out[..count];

    // Step 6: page tables, BootInfo and the jump.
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
        let ph = seg.header;
        let first = ph.p_vaddr & !(PAGE_SIZE - 1);
        let last = (ph.p_vaddr + ph.p_memsz).next_multiple_of(PAGE_SIZE);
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
        firmware_vendor: "",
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

/// The E820 entries in the handoff block, translated.
fn e820(h: &[u8]) -> impl Iterator<Item = Range> + '_ {
    let count = usize::from(u16::from_le_bytes([h[4], h[5]])).min(E820_MAX);
    let (entries, _) = h[E820_OFFSET..E820_OFFSET + 24 * count].as_chunks::<24>();
    entries
        .iter()
        .map(|e| Range {
            start: u64_at(e, 0),
            end: u64_at(e, 0).saturating_add(u64_at(e, 8)),
            kind: translate(u32_at(e, 16)),
        })
        .filter(|r| r.start < r.end)
}

/// Where the usable memory that holds `FILES..files_end` ends, at most
/// 4 GiB. `None` if any of it is not usable. It looks at the canonical map,
/// so a stricter entry that overlaps usable memory counts (ADR 0003).
/// Not inlined, to give its stack back before the page tables are built.
#[inline(never)]
fn usable_end(h: &[u8], files_end: u64) -> Option<u64> {
    let mut ranges = [Range {
        start: 0,
        end: 0,
        kind: MemoryKind::Reserved,
    }; E820_MAX];
    let mut n = 0;
    for (slot, r) in ranges.iter_mut().zip(e820(h)) {
        *slot = r;
        n += 1;
    }
    let mut points = [0u64; 2 * E820_MAX];
    let mut map = [MemoryMapEntry::new(0, 0, MemoryKind::Reserved); 2 * E820_MAX];
    let count = build_map(&ranges[..n], &mut points, &mut map).ok()?;
    map[..count]
        .iter()
        .map(|e| (e, e.phys_start.get(), e.phys_start.get() + e.length.get()))
        .find(|&(e, start, end)| {
            e.memory_kind() == Some(MemoryKind::Usable) && start <= FILES && end >= files_end
        })
        .map(|(_, _, end)| end.min(FOUR_GIB))
}

/// E820 type to BootInfo kind (ADR 0003, "Translation rules").
const fn translate(e820: u32) -> MemoryKind {
    match e820 {
        1 => MemoryKind::Usable,
        3 => MemoryKind::AcpiReclaimable,
        4 => MemoryKind::AcpiNvs,
        5 => MemoryKind::BadMemory,
        _ => MemoryKind::Reserved,
    }
}

fn checksum_ok(b: &[u8]) -> bool {
    b.iter().fold(0u8, |a, &x| a.wrapping_add(x)) == 0
}

/// The RSDP: the first 1 KiB of the EBDA, then 0xE0000–0xFFFFF, on 16-byte
/// boundaries (ACPI 6.5, 5.2.5.1). Returns its address, its bytes and its
/// length (20 for revision 0, 36 otherwise).
#[allow(unsafe_code)]
fn find_rsdp() -> Option<(u64, [u8; 36], u32)> {
    // SAFETY: the BIOS data area word at 0x40E (the EBDA segment); only
    // read.
    let bda: &[u8] = unsafe { phys(0x40E, 2) };
    let ebda = u64::from(u16::from_le_bytes([bda[0], bda[1]])) << 4;
    let areas = [(ebda, 1024), (0xE_0000, 0x2_0000)];
    for (start, len) in areas {
        if start < 0x500 || start + len > 0x10_0000 {
            continue;
        }
        // SAFETY: an area below 1 MiB that the BIOS owns (the EBDA or the
        // ROM area); only read.
        let area: &[u8] = unsafe { phys(start, len) };
        for at in (0..area.len().saturating_sub(36)).step_by(16) {
            let c = &area[at..];
            if &c[..8] != b"RSD PTR " || !checksum_ok(&c[..20]) {
                continue;
            }
            let len = if c[15] >= 2 { 36 } else { 20 };
            if len == 36 && !checksum_ok(&c[..36]) {
                continue;
            }
            let mut raw = [0u8; 36];
            raw[..len].copy_from_slice(&c[..len]);
            return Some((start + at as u64, raw, len as u32));
        }
    }
    None
}

/// The SMBIOS entry point (`_SM3_` or `_SM_`) in 0xF0000–0xFFFFF.
#[allow(unsafe_code)]
fn find_smbios() -> Option<u64> {
    // SAFETY: the BIOS ROM area; only read.
    let area: &[u8] = unsafe { phys(0xF_0000, 0x1_0000) };
    let found = |anchor: &[u8], len_at: usize| {
        (0..area.len() - 32).step_by(16).find(|&at| {
            let c = &area[at..];
            let len = usize::from(c[len_at]);
            c.starts_with(anchor) && (anchor.len()..=32).contains(&len) && checksum_ok(&c[..len])
        })
    };
    found(b"_SM3_", 6)
        .or_else(|| found(b"_SM_", 5))
        .map(|at| 0xF_0000 + at as u64)
}

// Host builds (workspace clippy) link `std` through a dependency, which
// brings its own handler; the loader's matters only on bare metal.
#[cfg(target_os = "none")]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    let _ = writeln!(Serial, "fzkml-panic: loader: {}", info.message());
    arch::halt_failed()
}
