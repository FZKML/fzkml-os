//! BootInfo in a canonical text form (KOS-110), for comparing what the two
//! boot paths handed over.
//!
//! One line per header field, in header order and under ADR 0003's field
//! names, then one line per memory map entry. The same BootInfo always gives
//! the same text. `tools/ci/bootinfo_diff.py` reads it.
//!
//! ```text
//! bootinfo-dump: begin 1
//! bootinfo-dump: version 1
//! ...
//! bootinfo-dump: map 0x0000000000100000 0x0000000000700000 Usable
//! bootinfo-dump: end 57
//! ```
//!
//! `begin` carries the format's version and `end` the number of lines between
//! the two, so a truncated log is detected.
//!
//! Left out on purpose:
//! - the bytes of `entropy_seed`: a dump goes to a log, and the seed is
//!   secret input to the kernel. `entropy_seed_len` says whether there is one;
//! - fields that validation fixes to one value and that say nothing about the
//!   machine: `magic`, the reserved fields and `devicetree_phys`;
//! - where the strings and the map lie inside BootInfo (`*_off`). The strings
//!   and the map themselves are printed.

use core::fmt::{self, Write};

use crate::BootInfo;

/// Starts every line of a dump.
pub const DUMP_PREFIX: &str = "bootinfo-dump: ";
/// The dump format's version, printed on the `begin` line.
pub const DUMP_VERSION: u32 = 1;

struct Lines<'w, W> {
    out: &'w mut W,
    count: u32,
}

impl<W: Write> Lines<'_, W> {
    fn line(&mut self, name: &str, value: fmt::Arguments<'_>) -> fmt::Result {
        self.count += 1;
        writeln!(self.out, "{DUMP_PREFIX}{name} {value}")
    }

    fn dec(&mut self, name: &str, value: u32) -> fmt::Result {
        self.line(name, format_args!("{value}"))
    }

    fn hex32(&mut self, name: &str, value: u32) -> fmt::Result {
        self.line(name, format_args!("{value:#010x}"))
    }

    fn hex64(&mut self, name: &str, value: u64) -> fmt::Result {
        self.line(name, format_args!("{value:#018x}"))
    }
}

/// Lower-case hexadecimal, two digits per byte.
struct HexBytes<'a>(&'a [u8]);

impl fmt::Display for HexBytes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

/// Write `info` to `out` in the canonical text form (see the module
/// documentation). Never allocates.
///
/// # Errors
///
/// Only those of `out`.
pub fn dump<W: Write>(info: &BootInfo<'_>, out: &mut W) -> fmt::Result {
    let h = info.header();
    writeln!(out, "{DUMP_PREFIX}begin {DUMP_VERSION}")?;
    let mut l = Lines { out, count: 0 };
    l.dec("version", h.version.get())?;
    l.dec("header_size", h.header_size.get())?;
    l.dec("total_size", h.total_size.get())?;
    l.hex32("flags", h.flags.get())?;
    l.dec("boot_source", h.boot_source.get())?;
    l.hex64("bootinfo_phys", h.bootinfo_phys.get())?;
    l.hex64("physmap_virt_base", h.physmap_virt_base.get())?;
    l.hex64("page_table_root_phys", h.page_table_root_phys.get())?;
    l.dec("memory_map_count", h.memory_map_count.get())?;
    l.dec("memory_map_entry_size", h.memory_map_entry_size.get())?;
    l.hex64("kernel_phys_start", h.kernel_phys_start.get())?;
    l.hex64("kernel_virt_start", h.kernel_virt_start.get())?;
    l.hex64("kernel_size", h.kernel_size.get())?;
    l.hex64("kernel_entry_virt", h.kernel_entry_virt.get())?;
    l.hex64("stack_phys", h.stack_phys.get())?;
    l.hex64("stack_size", h.stack_size.get())?;
    l.hex64("initramfs_phys", h.initramfs_phys.get())?;
    l.hex64("initramfs_size", h.initramfs_size.get())?;
    l.hex64("rsdp_phys", h.rsdp_phys.get())?;
    l.line("rsdp", format_args!("{}", HexBytes(info.rsdp())))?;
    l.dec("rsdp_len", h.rsdp_len.get())?;
    l.hex64("smbios_phys", h.smbios_phys.get())?;
    l.hex64("fb_phys", h.fb_phys.get())?;
    l.hex64("fb_size", h.fb_size.get())?;
    l.dec("fb_width", h.fb_width.get())?;
    l.dec("fb_height", h.fb_height.get())?;
    l.dec("fb_stride", h.fb_stride.get())?;
    l.dec("fb_format", h.fb_format.get())?;
    // `{:?}` quotes and escapes, so a string always stays on its line.
    l.line(
        "firmware_vendor",
        format_args!("{:?}", info.firmware_vendor()),
    )?;
    l.hex32("firmware_revision", h.firmware_revision.get())?;
    l.hex32("uefi_revision", h.uefi_revision.get())?;
    l.line("loader_name", format_args!("{:?}", info.loader_name()))?;
    l.line("cmdline", format_args!("{:?}", info.cmdline()))?;
    l.hex32("entropy_flags", h.entropy_flags.get())?;
    l.dec("entropy_seed_len", h.entropy_seed_len.get())?;
    for e in info.memory_map() {
        let (start, length) = (e.phys_start.get(), e.length.get());
        match e.memory_kind() {
            Some(kind) => l.line("map", format_args!("{start:#018x} {length:#018x} {kind:?}"))?,
            // Validation refuses unknown kinds; never print one as known.
            None => l.line(
                "map",
                format_args!("{start:#018x} {length:#018x} kind-{}", e.kind.get()),
            )?,
        }
    }
    let count = l.count;
    writeln!(out, "{DUMP_PREFIX}end {count}")
}
