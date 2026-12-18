//! Shared test support: owned BootInfo parts encoded with the crate's
//! encoder, the two reference BootInfos (the same values that
//! tools/fixtures/boot_info_vectors.py packs by hand), in-place mutation
//! helpers, a small PRNG and a random valid BootInfo generator.
#![allow(dead_code, unreachable_pub)]

use fzkml_boot_info::*;
use zerocopy::little_endian::{U32, U64};
use zerocopy::{FromBytes, FromZeros};

/// Owned [`BootInfoParts`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub header: BootInfoV1,
    pub map: Vec<MemoryMapEntry>,
    pub loader_name: String,
    pub firmware_vendor: String,
    pub cmdline: String,
}

impl Spec {
    pub fn parts(&self) -> BootInfoParts<'_> {
        BootInfoParts {
            header: self.header,
            memory_map: &self.map,
            loader_name: &self.loader_name,
            firmware_vendor: &self.firmware_vendor,
            cmdline: &self.cmdline,
        }
    }

    /// Encode with the crate's encoder; panics if it refuses.
    pub fn encode(&self) -> Vec<u8> {
        let parts = self.parts();
        let mut out = vec![0u8; parts.encoded_len().expect("too large")];
        let n = parts
            .encode(&mut out)
            .unwrap_or_else(|e| panic!("{e:?} for {self:#?}"));
        assert_eq!(n, out.len());
        out
    }

    /// The parts of a validated BootInfo.
    pub fn from_view(info: &BootInfo<'_>) -> Spec {
        Spec {
            header: *info.header(),
            map: info.memory_map().to_vec(),
            loader_name: info.loader_name().into(),
            firmware_vendor: info.firmware_vendor().into(),
            cmdline: info.cmdline().into(),
        }
    }
}

pub const MIB: u64 = 1 << 20;
pub const KERNEL_PHYS: u64 = 2 * MIB;
pub const KERNEL_SIZE: u64 = 4 * MIB;
pub const BOOTINFO_PHYS: u64 = 0x60_0000;
pub const PT_ROOT: u64 = 0x60_1000;
pub const STACK_PHYS: u64 = 0x60_7000;
pub const STACK_SIZE: u64 = 0x1_0000;
pub const INITRAMFS_PHYS: u64 = 0x61_7000;
pub const INITRAMFS_SIZE: u64 = 0xF_F123;
pub const FB_PHYS: u64 = 0x8000_0000;

/// An ACPI RSDP with correct checksums: revision 0 (20 bytes) or 2 (36).
pub fn rsdp(revision: u8) -> ([u8; 36], u32) {
    let mut r = [0u8; 36];
    r[..8].copy_from_slice(b"RSD PTR ");
    r[9..15].copy_from_slice(b"FZKML ");
    r[15] = revision;
    r[16..20].copy_from_slice(&0x07EE_0000u32.to_le_bytes()); // RsdtAddress
    let len = if revision == 0 { 20 } else { 36 };
    if revision != 0 {
        r[20..24].copy_from_slice(&36u32.to_le_bytes());
        r[24..32].copy_from_slice(&0x07EE_0100u64.to_le_bytes()); // XsdtAddress
    }
    r[8] = 0u8.wrapping_sub(r[..20].iter().fold(0u8, |a, &b| a.wrapping_add(b)));
    if revision != 0 {
        r[32] = 0u8.wrapping_sub(r[..36].iter().fold(0u8, |a, &b| a.wrapping_add(b)));
    }
    (r, len)
}

fn base_header(source: u32) -> BootInfoV1 {
    let mut h = BootInfoV1::new_zeroed();
    h.magic = MAGIC;
    h.version = U32::new(VERSION);
    h.header_size = U32::new(HEADER_SIZE);
    h.boot_source = U32::new(source);
    h.bootinfo_phys = U64::new(BOOTINFO_PHYS);
    h.physmap_virt_base = U64::new(PHYSMAP_VIRT_BASE);
    h.page_table_root_phys = U64::new(PT_ROOT);
    h.kernel_phys_start = U64::new(KERNEL_PHYS);
    h.kernel_virt_start = U64::new(KERNEL_WINDOW_START);
    h.kernel_size = U64::new(KERNEL_SIZE);
    h.kernel_entry_virt = U64::new(KERNEL_WINDOW_START + 0x1000);
    h.stack_phys = U64::new(STACK_PHYS);
    h.stack_size = U64::new(STACK_SIZE);
    h.rsdp_phys = U64::new(0x000F_6A20);
    h
}

fn e(start: u64, len: u64, kind: MemoryKind) -> MemoryMapEntry {
    MemoryMapEntry::new(start, len, kind)
}

/// The reference UEFI BootInfo: every optional feature present.
pub fn uefi() -> Spec {
    use MemoryKind::*;
    let mut h = base_header(BOOT_SOURCE_UEFI);
    h.flags = U32::new(FLAG_INITRAMFS | FLAG_FRAMEBUFFER | FLAG_SMBIOS);
    h.initramfs_phys = U64::new(INITRAMFS_PHYS);
    h.initramfs_size = U64::new(INITRAMFS_SIZE);
    let (r, len) = rsdp(2);
    h.rsdp = r;
    h.rsdp_len = U32::new(len);
    h.smbios_phys = U64::new(0x000F_0000);
    h.fb_phys = U64::new(FB_PHYS);
    h.fb_width = U32::new(1024);
    h.fb_height = U32::new(768);
    h.fb_stride = U32::new(4096);
    h.fb_size = U64::new(4096 * 768);
    h.fb_format = U32::new(FB_FORMAT_BGRX);
    h.firmware_revision = U32::new(0x0001_0000);
    h.uefi_revision = U32::new(0x0002_0046);
    h.entropy_flags = U32::new(ENTROPY_RDRAND | ENTROPY_RDSEED | ENTROPY_FIRMWARE_SEED);
    h.entropy_seed_len = U32::new(ENTROPY_SEED_LEN);
    for (i, b) in h.entropy_seed.iter_mut().enumerate() {
        *b = i as u8 + 1;
    }
    Spec {
        header: h,
        map: vec![
            e(0, 0x9_F000, Usable),
            e(0xE_0000, 0x2_0000, Reserved),
            e(MIB, MIB, LoaderReclaimable),
            e(KERNEL_PHYS, KERNEL_SIZE, KernelImage),
            e(BOOTINFO_PHYS, 0x1000, BootInfo),
            e(PT_ROOT, 0x6000, BootStructures),
            e(STACK_PHYS, STACK_SIZE, BootStack),
            e(INITRAMFS_PHYS, 0x10_0000, Initramfs),
            e(0x71_7000, 0x07EE_0000 - 0x71_7000, Usable),
            e(0x07EE_0000, 0x1_0000, AcpiReclaimable),
            e(0x07EF_0000, 0x1_0000, AcpiNvs),
            e(0x07F0_0000, MIB, FirmwareRuntime),
            e(FB_PHYS, 0x1000_0000, Reserved),
            e(0x1_0000_0000, 0x4000_0000, Usable),
        ],
        loader_name: "fzkml-loader-uefi 0.1.0".into(),
        firmware_vendor: "EDK II".into(),
        cmdline: "console=ttyS0".into(),
    }
}

/// The reference BIOS BootInfo: ACPI 1.0, no initramfs, framebuffer, SMBIOS
/// or firmware seed, and an empty firmware vendor.
pub fn bios() -> Spec {
    use MemoryKind::*;
    let mut h = base_header(BOOT_SOURCE_BIOS);
    let (r, len) = rsdp(0);
    h.rsdp = r;
    h.rsdp_len = U32::new(len);
    h.entropy_flags = U32::new(ENTROPY_RDRAND);
    Spec {
        header: h,
        map: vec![
            e(0, 0x9_F000, Usable),
            e(0x9_F000, 0x6_1000, Reserved),
            e(MIB, MIB, LoaderReclaimable),
            e(KERNEL_PHYS, KERNEL_SIZE, KernelImage),
            e(BOOTINFO_PHYS, 0x1000, BootInfo),
            e(PT_ROOT, 0x6000, BootStructures),
            e(STACK_PHYS, STACK_SIZE, BootStack),
            e(0x61_7000, 0x07FE_0000 - 0x61_7000, Usable),
            e(0x07FE_0000, 0x2_0000, AcpiReclaimable),
            e(0xFFFC_0000, 0x4_0000, Reserved),
        ],
        loader_name: "fzkml-loader-bios 0.1.0".into(),
        firmware_vendor: String::new(),
        cmdline: String::new(),
    }
}

/// Change the header of encoded bytes in place.
pub fn with_header(mut bytes: Vec<u8>, f: impl FnOnce(&mut BootInfoV1)) -> Vec<u8> {
    let (h, _) = BootInfoV1::mut_from_prefix(&mut bytes).expect("header");
    f(h);
    bytes
}

/// Change the memory map of encoded bytes in place.
pub fn with_map(mut bytes: Vec<u8>, f: impl FnOnce(&mut [MemoryMapEntry])) -> Vec<u8> {
    let (h, _) = BootInfoV1::ref_from_prefix(&bytes).expect("header");
    let off = h.memory_map_off.get() as usize;
    let end = off + h.memory_map_count.get() as usize * 24;
    let map = <[MemoryMapEntry]>::mut_from_bytes(&mut bytes[off..end]).expect("map");
    f(map);
    bytes
}

/// SplitMix64: deterministic, seedable, no dependency.
#[derive(Clone, Debug)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n` (n > 0; the bias is irrelevant here).
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    pub fn pages(&mut self, max: u64) -> u64 {
        (1 + self.below(max)) * PAGE_SIZE
    }
}

/// Number of iterations for randomised tests; `FZKML_PROPTEST_CASES`
/// overrides it.
pub fn cases(default: u64) -> u64 {
    std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// A random valid BootInfo: a canonical map with random gaps and lengths,
/// the mandatory regions placed at random positions in it, and random
/// optional features.
pub fn random_spec(rng: &mut Rng) -> Spec {
    use MemoryKind::*;
    // Mandatory regions first, as (kind, pages), then shuffled in with
    // random others. Usable appears at least once.
    let mut regions: Vec<(MemoryKind, u64)> = vec![
        (KernelImage, 1 + rng.below(64)),
        (BootInfo, 1 + rng.below(16)),
        (BootStructures, 1 + rng.below(8)),
        (BootStack, 16 + rng.below(32)),
        (Usable, 1 + rng.below(4096)),
    ];
    let initramfs = rng.below(2) == 0;
    if initramfs {
        regions.push((Initramfs, 1 + rng.below(256)));
    }
    for _ in 0..rng.below(40) {
        let kind = MemoryKind::ALL[rng.below(12) as usize];
        regions.push((kind, 1 + rng.below(1024)));
    }
    for i in (1..regions.len()).rev() {
        regions.swap(i, rng.below(i as u64 + 1) as usize);
    }
    let mut map: Vec<MemoryMapEntry> = Vec::new();
    let mut at = rng.below(1 << 20) * PAGE_SIZE;
    for (kind, pages) in regions {
        let adjacent_same = map
            .last()
            .is_some_and(|l| l.memory_kind() == Some(kind) && l.end() == u128::from(at));
        if adjacent_same || rng.below(3) == 0 {
            at += rng.pages(256);
        }
        map.push(MemoryMapEntry::new(at, pages * PAGE_SIZE, kind));
        at += pages * PAGE_SIZE;
    }
    // The largest entry of a kind: the mandatory one may share its kind
    // with smaller random entries.
    let first = |kind| {
        *map.iter()
            .filter(|e| e.memory_kind() == Some(kind))
            .max_by_key(|e| e.length.get())
            .expect("kind")
    };

    let mut h = base_header(if rng.below(2) == 0 {
        BOOT_SOURCE_UEFI
    } else {
        BOOT_SOURCE_BIOS
    });
    let bi = first(BootInfo);
    h.bootinfo_phys = bi.phys_start;
    let pt = first(BootStructures);
    h.page_table_root_phys =
        U64::new(pt.phys_start.get() + rng.below(pt.length.get() / PAGE_SIZE) * PAGE_SIZE);
    let k = first(KernelImage);
    let kpages = 1 + rng.below(k.length.get() / PAGE_SIZE);
    h.kernel_phys_start = k.phys_start;
    h.kernel_size = U64::new(kpages * PAGE_SIZE);
    let kvirt = KERNEL_WINDOW_START + rng.below(1024) * PAGE_SIZE;
    h.kernel_virt_start = U64::new(kvirt);
    h.kernel_entry_virt = U64::new(kvirt + rng.below(kpages * PAGE_SIZE));
    let s = first(BootStack);
    h.stack_phys = s.phys_start;
    h.stack_size = U64::new(
        MIN_STACK_SIZE
            .max(s.length.get() / PAGE_SIZE / 2 * PAGE_SIZE)
            .min(s.length.get()),
    );
    let mut flags = 0;
    if initramfs {
        let i = first(Initramfs);
        flags |= FLAG_INITRAMFS;
        h.initramfs_phys = i.phys_start;
        h.initramfs_size = U64::new(1 + rng.below(i.length.get()));
    }
    if rng.below(2) == 0 {
        flags |= FLAG_SMBIOS;
        h.smbios_phys = U64::new(1 + rng.below(1 << 32));
    }
    if rng.below(2) == 0 {
        // Above every entry, so it overlaps no RAM.
        let w = 1 + rng.below(4096) as u32;
        let ht = 1 + rng.below(4096) as u32;
        let stride = w * 4 + rng.below(64) as u32 * 4;
        flags |= FLAG_FRAMEBUFFER;
        h.fb_phys = U64::new(at + rng.pages(1024));
        h.fb_width = U32::new(w);
        h.fb_height = U32::new(ht);
        h.fb_stride = U32::new(stride);
        h.fb_size = U64::new(u64::from(stride) * u64::from(ht) + rng.below(4096));
        h.fb_format = U32::new(1 + rng.below(2) as u32);
    }
    h.flags = U32::new(flags);
    let (r, len) = rsdp(if rng.below(2) == 0 {
        0
    } else {
        2 + rng.below(4) as u8
    });
    h.rsdp = r;
    h.rsdp_len = U32::new(len);
    let mut ef = rng.below(4) as u32;
    if rng.below(2) == 0 {
        ef |= ENTROPY_FIRMWARE_SEED;
        h.entropy_seed_len = U32::new(ENTROPY_SEED_LEN);
        for b in h.entropy_seed.iter_mut() {
            *b = rng.next() as u8;
        }
    }
    h.entropy_flags = U32::new(ef);

    let text = |rng: &mut Rng, max: u64| -> String {
        let alphabet = "abcXYZ019 =-_.é€𝄞".chars().collect::<Vec<_>>();
        let n = rng.below(max + 1);
        let mut s = String::new();
        for _ in 0..n {
            let c = alphabet[rng.below(alphabet.len() as u64) as usize];
            if s.len() + c.len_utf8() > max as usize {
                break;
            }
            s.push(c);
        }
        s
    };
    let mut loader_name = text(rng, 64);
    if loader_name.is_empty() {
        loader_name = "loader".into();
    }
    let firmware_vendor = text(rng, 64);
    let cmdline = text(rng, u64::from(MAX_CMDLINE_LEN));

    let spec = Spec {
        header: h,
        map,
        loader_name,
        firmware_vendor,
        cmdline,
    };
    // The BootInfo entry must be big enough for the encoding.
    let total = spec.parts().encoded_len().expect("random spec too large") as u64;
    assert!(total <= u64::from(MAX_TOTAL_SIZE), "random spec too large");
    let mut spec = spec;
    let bi_phys = spec.header.bootinfo_phys.get();
    let idx = spec
        .map
        .iter()
        .position(|e| e.phys_start.get() == bi_phys)
        .expect("bootinfo");
    let need = total.next_multiple_of(PAGE_SIZE);
    if spec.map[idx].length.get() < need {
        // Grow by moving everything after it up; keeps sorting and gaps.
        let grow = need - spec.map[idx].length.get();
        spec.map[idx].length = U64::new(need);
        for e in &mut spec.map[idx + 1..] {
            e.phys_start = U64::new(e.phys_start.get() + grow);
        }
        let shift = |x: &mut U64, from: u64| {
            if x.get() >= from {
                *x = U64::new(x.get() + grow);
            }
        };
        let from = spec.map[idx].phys_start.get() + 1;
        let h = &mut spec.header;
        shift(&mut h.page_table_root_phys, from);
        shift(&mut h.kernel_phys_start, from);
        shift(&mut h.stack_phys, from);
        if h.flags.get() & FLAG_INITRAMFS != 0 {
            shift(&mut h.initramfs_phys, from);
        }
        if h.flags.get() & FLAG_FRAMEBUFFER != 0 {
            shift(&mut h.fb_phys, from);
        }
    }
    spec
}
