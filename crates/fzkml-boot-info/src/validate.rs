//! The ADR 0003 checks, in the ADR's order.

use zerocopy::FromBytes;

use crate::{
    BOOT_SOURCE_BIOS, BOOT_SOURCE_UEFI, BootInfoError as E, BootInfoV1, ENTROPY_FIRMWARE_SEED,
    ENTROPY_FLAGS_DEFINED, ENTROPY_SEED_LEN, FB_FORMAT_BGRX, FB_FORMAT_RGBX, FLAG_FRAMEBUFFER,
    FLAG_INITRAMFS, FLAG_SMBIOS, FLAGS_DEFINED, HEADER_SIZE, KERNEL_WINDOW_START, MAGIC,
    MAX_CMDLINE_LEN, MAX_MEMORY_MAP_COUNT, MAX_TOTAL_SIZE, MEMORY_MAP_ENTRY_SIZE, MIN_STACK_SIZE,
    MemoryKind, MemoryMapEntry, PAGE_SIZE, PHYSMAP_VIRT_BASE, VERSION,
};

/// A BootInfo that passed every check.
///
/// It borrows the `total_size` bytes of the input, so the memory map and
/// strings can be read from it.
#[derive(Clone, Copy, Debug)]
pub struct BootInfo<'a> {
    bytes: &'a [u8],
    header: &'a BootInfoV1,
    memory_map: &'a [MemoryMapEntry],
}

impl<'a> BootInfo<'a> {
    /// The header.
    pub fn header(&self) -> &'a BootInfoV1 {
        self.header
    }

    /// The memory map: sorted, non-overlapping, canonical.
    pub fn memory_map(&self) -> &'a [MemoryMapEntry] {
        self.memory_map
    }

    /// The `total_size` bytes that were validated.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// The firmware vendor; empty on BIOS.
    pub fn firmware_vendor(&self) -> &'a str {
        self.string(
            self.header.firmware_vendor_off.get(),
            self.header.firmware_vendor_len.get(),
        )
    }

    /// The loader name and version; never empty.
    pub fn loader_name(&self) -> &'a str {
        self.string(
            self.header.loader_name_off.get(),
            self.header.loader_name_len.get(),
        )
    }

    /// The kernel command line; may be empty.
    pub fn cmdline(&self) -> &'a str {
        self.string(self.header.cmdline_off.get(), self.header.cmdline_len.get())
    }

    /// The valid bytes of the RSDP copy (20 or 36).
    pub fn rsdp(&self) -> &'a [u8] {
        &self.header.rsdp[..self.header.rsdp_len.get() as usize]
    }

    fn string(&self, off: u32, len: u32) -> &'a str {
        let bytes = &self.bytes[off as usize..(off + len) as usize];
        // Checked by `check_strings`; an empty string is "" either way.
        core::str::from_utf8(bytes).unwrap_or("")
    }
}

/// Validate BootInfo and return its header.
///
/// `bytes` starts at the first byte of BootInfo and must hold at least
/// `total_size` bytes. Use [`parse`] to read the memory map and strings too.
pub fn validate(bytes: &[u8]) -> Result<&BootInfoV1, E> {
    parse(bytes).map(|b| b.header)
}

/// Validate BootInfo and return a view of it.
pub fn parse(bytes: &[u8]) -> Result<BootInfo<'_>, E> {
    // 1. TooShort
    let Ok((h, _)) = BootInfoV1::ref_from_prefix(bytes) else {
        return Err(E::TooShort);
    };
    // 2. BadMagic
    if h.magic != MAGIC {
        return Err(E::BadMagic);
    }
    // 3. UnsupportedVersion
    if h.version.get() != VERSION {
        return Err(E::UnsupportedVersion);
    }
    // 4. BadHeaderSize
    if h.header_size.get() != HEADER_SIZE {
        return Err(E::BadHeaderSize);
    }
    // 5. BadTotalSize (and: the input must hold total_size bytes)
    let total = h.total_size.get();
    if !(HEADER_SIZE..=MAX_TOTAL_SIZE).contains(&total) || bytes.len() < total as usize {
        return Err(E::BadTotalSize);
    }
    let bytes = &bytes[..total as usize];
    // 6. ReservedNotZero
    if h.reserved0.get() != 0
        || h.reserved1.get() != 0
        || h.reserved2 != [0; 16]
        || h.flags.get() & !FLAGS_DEFINED != 0
        || h.entropy_flags.get() & !ENTROPY_FLAGS_DEFINED != 0
        || h.devicetree_phys.get() != 0
    {
        return Err(E::ReservedNotZero);
    }
    // 7. BadBootSource
    if !matches!(h.boot_source.get(), BOOT_SOURCE_UEFI | BOOT_SOURCE_BIOS) {
        return Err(E::BadBootSource);
    }
    // 8. BadSelfAddress
    if !page_aligned(h.bootinfo_phys.get()) || h.physmap_virt_base.get() != PHYSMAP_VIRT_BASE {
        return Err(E::BadSelfAddress);
    }
    // 9. BadMemoryMapBounds
    let map = memory_map(h, bytes)?;
    // Entry `reserved` fields: ReservedNotZero, once the map is in bounds.
    if map.iter().any(|e| e.reserved.get() != 0) {
        return Err(E::ReservedNotZero);
    }
    // 10-15: the map itself.
    check_map(map)?;
    // 16. BadString, then the zero-fill rule for the rest of the area.
    check_strings(h, bytes)?;
    // 17. BadSelfRange
    if !covered(
        map,
        MemoryKind::BootInfo,
        h.bootinfo_phys.get(),
        u64::from(total),
    ) {
        return Err(E::BadSelfRange);
    }
    // 18. BadKernelRange
    check_kernel(h, map)?;
    // 19. BadPageTableRoot
    let root = h.page_table_root_phys.get();
    if !page_aligned(root) || !covered(map, MemoryKind::BootStructures, root, PAGE_SIZE) {
        return Err(E::BadPageTableRoot);
    }
    // 20. BadStack
    let (stack, stack_size) = (h.stack_phys.get(), h.stack_size.get());
    if !page_aligned(stack)
        || !page_aligned(stack_size)
        || stack_size < MIN_STACK_SIZE
        || !covered(map, MemoryKind::BootStack, stack, stack_size)
    {
        return Err(E::BadStack);
    }
    // 21. BadInitramfs
    let flags = h.flags.get();
    let (ird, ird_size) = (h.initramfs_phys.get(), h.initramfs_size.get());
    let initramfs_ok = if flags & FLAG_INITRAMFS != 0 {
        ird_size != 0 && page_aligned(ird) && covered(map, MemoryKind::Initramfs, ird, ird_size)
    } else {
        ird == 0 && ird_size == 0
    };
    if !initramfs_ok {
        return Err(E::BadInitramfs);
    }
    // 22. BadRsdp
    check_rsdp(h)?;
    // 23. BadSmbios
    if (flags & FLAG_SMBIOS != 0) != (h.smbios_phys.get() != 0) {
        return Err(E::BadSmbios);
    }
    // 24. BadFramebuffer
    check_framebuffer(h, map)?;
    // 25. BadEntropy
    let seed_len = h.entropy_seed_len.get();
    let has_seed = h.entropy_flags.get() & ENTROPY_FIRMWARE_SEED != 0;
    let seed_ok = match seed_len {
        0 => !has_seed,
        ENTROPY_SEED_LEN => has_seed,
        _ => false,
    };
    if !seed_ok
        || h.entropy_seed[seed_len.min(ENTROPY_SEED_LEN) as usize..]
            .iter()
            .any(|&b| b != 0)
    {
        return Err(E::BadEntropy);
    }

    Ok(BootInfo {
        bytes,
        header: h,
        memory_map: map,
    })
}

fn page_aligned(x: u64) -> bool {
    x.is_multiple_of(PAGE_SIZE)
}

/// Check 9 and return the entries.
fn memory_map<'a>(h: &BootInfoV1, bytes: &'a [u8]) -> Result<&'a [MemoryMapEntry], E> {
    let off = h.memory_map_off.get();
    let count = h.memory_map_count.get();
    if h.memory_map_entry_size.get() != MEMORY_MAP_ENTRY_SIZE
        || !(1..=MAX_MEMORY_MAP_COUNT).contains(&count)
        || !off.is_multiple_of(8)
        || off < HEADER_SIZE
    {
        return Err(E::BadMemoryMapBounds);
    }
    // count <= 1024, so this cannot overflow a u64.
    let end = u64::from(off) + u64::from(count) * u64::from(MEMORY_MAP_ENTRY_SIZE);
    if end > bytes.len() as u64 {
        return Err(E::BadMemoryMapBounds);
    }
    <[MemoryMapEntry]>::ref_from_bytes(&bytes[off as usize..end as usize])
        .map_err(|_| E::BadMemoryMapBounds)
}

/// Checks 10 to 15, each over the whole map before the next.
fn check_map(map: &[MemoryMapEntry]) -> Result<(), E> {
    const LIMIT: u128 = 1 << 64;
    // 10. BadMemoryRange
    if map.iter().any(|e| {
        let (start, len) = (e.phys_start.get(), e.length.get());
        len == 0 || !page_aligned(len) || !page_aligned(start) || e.end() > LIMIT
    }) {
        return Err(E::BadMemoryRange);
    }
    // 11. UnknownMemoryKind
    if map.iter().any(|e| e.memory_kind().is_none()) {
        return Err(E::UnknownMemoryKind);
    }
    // 12. MemoryMapUnsorted
    if map
        .windows(2)
        .any(|w| w[0].phys_start.get() >= w[1].phys_start.get())
    {
        return Err(E::MemoryMapUnsorted);
    }
    // 13. MemoryMapOverlap: sorted, so only neighbours can overlap.
    if map
        .windows(2)
        .any(|w| w[0].end() > u128::from(w[1].phys_start.get()))
    {
        return Err(E::MemoryMapOverlap);
    }
    // 14. MemoryMapNotCanonical
    if map
        .windows(2)
        .any(|w| w[0].end() == u128::from(w[1].phys_start.get()) && w[0].kind == w[1].kind)
    {
        return Err(E::MemoryMapNotCanonical);
    }
    // 15. NoUsableMemory
    if !map
        .iter()
        .any(|e| e.memory_kind() == Some(MemoryKind::Usable))
    {
        return Err(E::NoUsableMemory);
    }
    Ok(())
}

/// Whether `start .. start + len` is non-empty and lies inside entries of
/// `kind`. The map is canonical, so such a range lies inside one entry.
fn covered(map: &[MemoryMapEntry], kind: MemoryKind, start: u64, len: u64) -> bool {
    let end = u128::from(start) + u128::from(len);
    len != 0
        && map.iter().any(|e| {
            e.memory_kind() == Some(kind)
                && u128::from(e.phys_start.get()) <= u128::from(start)
                && end <= e.end()
        })
}

/// Check 16, then the rule that uncovered variable-area bytes are zero.
fn check_strings(h: &BootInfoV1, bytes: &[u8]) -> Result<(), E> {
    let total = bytes.len() as u64;
    let map_start = u64::from(h.memory_map_off.get());
    let map_end = map_start + u64::from(h.memory_map_count.get()) * 24;
    let strings = [
        (h.firmware_vendor_off.get(), h.firmware_vendor_len.get()),
        (h.loader_name_off.get(), h.loader_name_len.get()),
        (h.cmdline_off.get(), h.cmdline_len.get()),
    ];
    for (i, &(off, len)) in strings.iter().enumerate() {
        let (start, end) = (u64::from(off), u64::from(off) + u64::from(len));
        if len == 0 {
            // An empty string has both fields zero.
            if off != 0 {
                return Err(E::BadString);
            }
            continue;
        }
        let inside = start >= u64::from(HEADER_SIZE) && end <= total;
        let overlaps_map = start < map_end && map_start < end;
        let overlaps_other = strings.iter().enumerate().any(|(j, &(o, l))| {
            j != i && l != 0 && start < u64::from(o) + u64::from(l) && u64::from(o) < end
        });
        if !inside
            || overlaps_map
            || overlaps_other
            || core::str::from_utf8(&bytes[start as usize..end as usize]).is_err()
        {
            return Err(E::BadString);
        }
    }
    if h.loader_name_len.get() == 0 || h.cmdline_len.get() > MAX_CMDLINE_LEN {
        return Err(E::BadString);
    }
    // Every byte of the variable area outside the map and the strings is zero.
    let in_use = |i: u64| {
        (map_start..map_end).contains(&i)
            || strings
                .iter()
                .any(|&(o, l)| (u64::from(o)..u64::from(o) + u64::from(l)).contains(&i))
    };
    let unused_nonzero = bytes[HEADER_SIZE as usize..]
        .iter()
        .zip(u64::from(HEADER_SIZE)..)
        .any(|(&b, i)| b != 0 && !in_use(i));
    if unused_nonzero {
        return Err(E::ReservedNotZero);
    }
    Ok(())
}

/// Check 18.
fn check_kernel(h: &BootInfoV1, map: &[MemoryMapEntry]) -> Result<(), E> {
    let (phys, virt, size) = (
        h.kernel_phys_start.get(),
        h.kernel_virt_start.get(),
        h.kernel_size.get(),
    );
    let entry = h.kernel_entry_virt.get();
    let virt_end = u128::from(virt) + u128::from(size);
    let ok = page_aligned(phys)
        && page_aligned(virt)
        && page_aligned(size)
        && covered(map, MemoryKind::KernelImage, phys, size)
        && virt >= KERNEL_WINDOW_START
        && virt_end <= 1 << 64
        && u128::from(entry) >= u128::from(virt)
        && u128::from(entry) < virt_end;
    if ok { Ok(()) } else { Err(E::BadKernelRange) }
}

/// Check 22.
fn check_rsdp(h: &BootInfoV1) -> Result<(), E> {
    let rsdp = &h.rsdp;
    let len = h.rsdp_len.get();
    let revision = rsdp[15];
    let sum = |b: &[u8]| b.iter().fold(0u8, |a, &x| a.wrapping_add(x));
    let ok = h.rsdp_phys.get() != 0
        && match len {
            20 => revision == 0,
            36 => revision >= 2 && sum(&rsdp[..36]) == 0,
            _ => false,
        }
        && &rsdp[..8] == b"RSD PTR "
        && sum(&rsdp[..20]) == 0
        && rsdp[len.min(36) as usize..].iter().all(|&b| b == 0);
    if ok { Ok(()) } else { Err(E::BadRsdp) }
}

/// Check 24.
fn check_framebuffer(h: &BootInfoV1, map: &[MemoryMapEntry]) -> Result<(), E> {
    let (phys, size) = (h.fb_phys.get(), h.fb_size.get());
    let (width, height, stride, format) = (
        h.fb_width.get(),
        h.fb_height.get(),
        h.fb_stride.get(),
        h.fb_format.get(),
    );
    let ok = if h.flags.get() & FLAG_FRAMEBUFFER != 0 {
        let end = u128::from(phys) + u128::from(size);
        width != 0
            && height != 0
            && stride != 0
            && u64::from(stride) >= u64::from(width) * 4
            && size >= u64::from(stride) * u64::from(height)
            && matches!(format, FB_FORMAT_BGRX | FB_FORMAT_RGBX)
            && end <= 1 << 64
            && !map.iter().any(|e| {
                e.memory_kind().is_some_and(MemoryKind::is_ram)
                    && u128::from(e.phys_start.get()) < end
                    && u128::from(phys) < e.end()
            })
    } else {
        phys == 0 && size == 0 && width == 0 && height == 0 && stride == 0 && format == 0
    };
    if ok { Ok(()) } else { Err(E::BadFramebuffer) }
}
