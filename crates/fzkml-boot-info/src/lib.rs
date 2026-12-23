//! BootInfo v1: the structure both FZKML loaders hand to the kernel.
//!
//! [ADR 0003](../../../docs/adr/0003-boot-protocol.md) is the specification.
//! This crate is its executable form:
//!
//! - [`BootInfoV1`] and [`MemoryMapEntry`] are the byte layouts, built with
//!   `zerocopy` and little-endian integer types of alignment 1, so they can
//!   be read from a byte slice at any address without `unsafe` code;
//! - [`validate`] and [`parse`] run the ADR's checks in the ADR's order and
//!   report the first failure as a [`BootInfoError`], whose codes are stable;
//! - [`BootInfoParts::encode`] is the loaders' encoder. It lays BootInfo out
//!   and runs the validator on the result, so a loader cannot hand over a
//!   BootInfo the kernel would reject.
//!
//! The golden fixtures in `tests/vectors/` are not made by this crate: they
//! are packed at the ADR's offsets by `tools/fixtures/boot_info_vectors.py`,
//! which does not use these types. The tests check that this crate's encoder
//! reproduces them byte for byte.
//!
//! The crate is `no_std`, has no `alloc`, and builds for
//! `x86_64-unknown-none` and the host.
//!
//! # Where this crate is stricter than the ADR's table
//!
//! The ADR's layout rules say more than its rejection table. Two of them
//! need a code, and ADR 0003 records which one:
//!
//! - the `reserved` field of a memory map entry is checked once the map's
//!   bounds are known (after code 9), and fails with
//!   [`BootInfoError::ReservedNotZero`];
//! - a byte of the variable area that is covered by neither the memory map
//!   nor a string must be zero. It is checked straight after the strings
//!   (code 16), and fails with [`BootInfoError::ReservedNotZero`].
//!
//! A slice shorter than `total_size` fails with
//! [`BootInfoError::BadTotalSize`]. Bytes past `total_size` are ignored.
#![no_std]

mod build;
mod dump;
mod encode;
mod validate;

#[doc(hidden)]
pub mod fuzz;

pub use build::{BuildError, Range, build_map};
pub use dump::{DUMP_PREFIX, DUMP_VERSION, dump};
pub use encode::{BootInfoParts, EncodeError};
pub use validate::{BootInfo, parse, validate};

use zerocopy::little_endian::{U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

/// `magic`: ASCII `FZKBINFO`.
pub const MAGIC: [u8; 8] = *b"FZKBINFO";
/// The only `version` this crate accepts.
pub const VERSION: u32 = 1;
/// `header_size`, and the size of [`BootInfoV1`].
pub const HEADER_SIZE: u32 = 320;
/// Largest `total_size`.
pub const MAX_TOTAL_SIZE: u32 = 65_536;
/// `memory_map_entry_size`, and the size of [`MemoryMapEntry`].
pub const MEMORY_MAP_ENTRY_SIZE: u32 = 24;
/// Largest `memory_map_count`.
pub const MAX_MEMORY_MAP_COUNT: u32 = 1024;
/// Largest command line, in bytes.
pub const MAX_CMDLINE_LEN: u32 = 4096;
/// `physmap_virt_base` in v1.
pub const PHYSMAP_VIRT_BASE: u64 = 0xFFFF_8000_0000_0000;
/// Lowest address of the kernel image window (the top 2 GiB).
pub const KERNEL_WINDOW_START: u64 = 0xFFFF_FFFF_8000_0000;
/// Page size.
pub const PAGE_SIZE: u64 = 4096;
/// Smallest boot stack.
pub const MIN_STACK_SIZE: u64 = 65_536;
/// `entropy_seed_len` when a firmware seed is present.
pub const ENTROPY_SEED_LEN: u32 = 32;

/// `flags` bit 0: an initramfs is present.
pub const FLAG_INITRAMFS: u32 = 1 << 0;
/// `flags` bit 1: a framebuffer is present.
pub const FLAG_FRAMEBUFFER: u32 = 1 << 1;
/// `flags` bit 2: an SMBIOS entry point is present.
pub const FLAG_SMBIOS: u32 = 1 << 2;
/// Every defined `flags` bit.
pub const FLAGS_DEFINED: u32 = FLAG_INITRAMFS | FLAG_FRAMEBUFFER | FLAG_SMBIOS;

/// `entropy_flags` bit 0: the CPU reports `RDRAND`.
pub const ENTROPY_RDRAND: u32 = 1 << 0;
/// `entropy_flags` bit 1: the CPU reports `RDSEED`.
pub const ENTROPY_RDSEED: u32 = 1 << 1;
/// `entropy_flags` bit 2: `entropy_seed` holds a firmware seed.
pub const ENTROPY_FIRMWARE_SEED: u32 = 1 << 2;
/// Every defined `entropy_flags` bit.
pub const ENTROPY_FLAGS_DEFINED: u32 = ENTROPY_RDRAND | ENTROPY_RDSEED | ENTROPY_FIRMWARE_SEED;

/// `boot_source`: the UEFI loader.
pub const BOOT_SOURCE_UEFI: u32 = 1;
/// `boot_source`: the BIOS loader.
pub const BOOT_SOURCE_BIOS: u32 = 2;

/// `fb_format`: 32-bit BGRX, blue in the lowest byte.
pub const FB_FORMAT_BGRX: u32 = 1;
/// `fb_format`: 32-bit RGBX, red in the lowest byte.
pub const FB_FORMAT_RGBX: u32 = 2;

/// The 320-byte BootInfo v1 header (ADR 0003, "Header").
///
/// Every field is little-endian with alignment 1, so the structure has
/// alignment 1 and no implicit padding. Field names and offsets follow the
/// ADR's table exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, FromBytes, IntoBytes, KnownLayout, Immutable)]
#[repr(C)]
#[allow(missing_docs)]
pub struct BootInfoV1 {
    pub magic: [u8; 8],
    pub version: U32,
    pub header_size: U32,
    pub total_size: U32,
    pub flags: U32,
    pub boot_source: U32,
    pub reserved0: U32,
    pub bootinfo_phys: U64,
    pub physmap_virt_base: U64,
    pub page_table_root_phys: U64,
    pub memory_map_off: U32,
    pub memory_map_count: U32,
    pub memory_map_entry_size: U32,
    pub reserved1: U32,
    pub kernel_phys_start: U64,
    pub kernel_virt_start: U64,
    pub kernel_size: U64,
    pub kernel_entry_virt: U64,
    pub stack_phys: U64,
    pub stack_size: U64,
    pub initramfs_phys: U64,
    pub initramfs_size: U64,
    pub rsdp_phys: U64,
    pub rsdp: [u8; 36],
    pub rsdp_len: U32,
    pub smbios_phys: U64,
    pub devicetree_phys: U64,
    pub fb_phys: U64,
    pub fb_size: U64,
    pub fb_width: U32,
    pub fb_height: U32,
    pub fb_stride: U32,
    pub fb_format: U32,
    pub firmware_vendor_off: U32,
    pub firmware_vendor_len: U32,
    pub firmware_revision: U32,
    pub uefi_revision: U32,
    pub loader_name_off: U32,
    pub loader_name_len: U32,
    pub cmdline_off: U32,
    pub cmdline_len: U32,
    pub entropy_flags: U32,
    pub entropy_seed_len: U32,
    pub entropy_seed: [u8; 32],
    pub reserved2: [u8; 16],
}

/// One 24-byte memory map entry (ADR 0003, "Memory map entry").
#[derive(Clone, Copy, Debug, PartialEq, Eq, FromBytes, IntoBytes, KnownLayout, Immutable)]
#[repr(C)]
#[allow(missing_docs)]
pub struct MemoryMapEntry {
    pub phys_start: U64,
    pub length: U64,
    pub kind: U32,
    pub reserved: U32,
}

impl MemoryMapEntry {
    /// An entry with `reserved` zero.
    pub const fn new(phys_start: u64, length: u64, kind: MemoryKind) -> Self {
        Self {
            phys_start: U64::new(phys_start),
            length: U64::new(length),
            kind: U32::new(kind as u32),
            reserved: U32::ZERO,
        }
    }

    /// The entry's kind, or `None` for a code v1 does not define.
    pub fn memory_kind(&self) -> Option<MemoryKind> {
        MemoryKind::from_code(self.kind.get())
    }

    /// One past the last byte, as a `u128` so that a range ending at 2^64
    /// is representable.
    pub fn end(&self) -> u128 {
        u128::from(self.phys_start.get()) + u128::from(self.length.get())
    }
}

// The layout is part of the ABI: any change here is a compile error.
const _: () = assert!(core::mem::size_of::<BootInfoV1>() == HEADER_SIZE as usize);
const _: () = assert!(core::mem::align_of::<BootInfoV1>() == 1);
const _: () = assert!(core::mem::size_of::<MemoryMapEntry>() == MEMORY_MAP_ENTRY_SIZE as usize);
const _: () = assert!(core::mem::align_of::<MemoryMapEntry>() == 1);
const _: () = assert!(core::mem::offset_of!(BootInfoV1, rsdp) == 0x090);
const _: () = assert!(core::mem::offset_of!(BootInfoV1, rsdp_len) == 0x0B4);
const _: () = assert!(core::mem::offset_of!(BootInfoV1, firmware_vendor_off) == 0x0E8);
const _: () = assert!(core::mem::offset_of!(BootInfoV1, entropy_flags) == 0x108);
const _: () = assert!(core::mem::offset_of!(BootInfoV1, entropy_seed) == 0x110);
const _: () = assert!(core::mem::offset_of!(BootInfoV1, reserved2) == 0x130);
const _: () = assert!(core::mem::offset_of!(MemoryMapEntry, kind) == 0x10);

/// Memory kinds (ADR 0003, "Memory kinds and ownership at handoff").
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u32)]
#[allow(missing_docs)]
pub enum MemoryKind {
    Usable = 1,
    KernelImage = 2,
    BootInfo = 3,
    BootStructures = 4,
    BootStack = 5,
    Initramfs = 6,
    LoaderReclaimable = 7,
    AcpiReclaimable = 8,
    AcpiNvs = 9,
    Reserved = 10,
    FirmwareRuntime = 11,
    BadMemory = 12,
}

impl MemoryKind {
    /// Every kind, in code order.
    pub const ALL: [MemoryKind; 12] = [
        MemoryKind::Usable,
        MemoryKind::KernelImage,
        MemoryKind::BootInfo,
        MemoryKind::BootStructures,
        MemoryKind::BootStack,
        MemoryKind::Initramfs,
        MemoryKind::LoaderReclaimable,
        MemoryKind::AcpiReclaimable,
        MemoryKind::AcpiNvs,
        MemoryKind::Reserved,
        MemoryKind::FirmwareRuntime,
        MemoryKind::BadMemory,
    ];

    /// The kind with this code, or `None`.
    pub const fn from_code(code: u32) -> Option<Self> {
        if code >= 1 && code <= 12 {
            Some(Self::ALL[(code - 1) as usize])
        } else {
            None
        }
    }

    /// Whether the physmap covers this kind (the ADR's "RAM set").
    pub const fn is_ram(self) -> bool {
        !matches!(
            self,
            MemoryKind::Reserved | MemoryKind::FirmwareRuntime | MemoryKind::BadMemory
        )
    }
}

/// Why a BootInfo was rejected (ADR 0003, "Validation and rejection").
///
/// The discriminant is the ADR's code. Codes and names are stable: the
/// kernel prints them as `BOOTINFO-REJECT <code> <name>`, and the golden
/// fixtures are named after them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
#[allow(missing_docs)]
pub enum BootInfoError {
    TooShort = 1,
    BadMagic = 2,
    UnsupportedVersion = 3,
    BadHeaderSize = 4,
    BadTotalSize = 5,
    ReservedNotZero = 6,
    BadBootSource = 7,
    BadSelfAddress = 8,
    BadMemoryMapBounds = 9,
    BadMemoryRange = 10,
    UnknownMemoryKind = 11,
    MemoryMapUnsorted = 12,
    MemoryMapOverlap = 13,
    MemoryMapNotCanonical = 14,
    NoUsableMemory = 15,
    BadString = 16,
    BadSelfRange = 17,
    BadKernelRange = 18,
    BadPageTableRoot = 19,
    BadStack = 20,
    BadInitramfs = 21,
    BadRsdp = 22,
    BadSmbios = 23,
    BadFramebuffer = 24,
    BadEntropy = 25,
}

impl BootInfoError {
    /// Every error, in code order.
    pub const ALL: [BootInfoError; 25] = [
        BootInfoError::TooShort,
        BootInfoError::BadMagic,
        BootInfoError::UnsupportedVersion,
        BootInfoError::BadHeaderSize,
        BootInfoError::BadTotalSize,
        BootInfoError::ReservedNotZero,
        BootInfoError::BadBootSource,
        BootInfoError::BadSelfAddress,
        BootInfoError::BadMemoryMapBounds,
        BootInfoError::BadMemoryRange,
        BootInfoError::UnknownMemoryKind,
        BootInfoError::MemoryMapUnsorted,
        BootInfoError::MemoryMapOverlap,
        BootInfoError::MemoryMapNotCanonical,
        BootInfoError::NoUsableMemory,
        BootInfoError::BadString,
        BootInfoError::BadSelfRange,
        BootInfoError::BadKernelRange,
        BootInfoError::BadPageTableRoot,
        BootInfoError::BadStack,
        BootInfoError::BadInitramfs,
        BootInfoError::BadRsdp,
        BootInfoError::BadSmbios,
        BootInfoError::BadFramebuffer,
        BootInfoError::BadEntropy,
    ];

    /// The ADR's numeric code, 1–25.
    pub const fn code(self) -> u32 {
        self as u32
    }

    /// The ADR's name, e.g. `BadMagic`.
    pub const fn name(self) -> &'static str {
        match self {
            BootInfoError::TooShort => "TooShort",
            BootInfoError::BadMagic => "BadMagic",
            BootInfoError::UnsupportedVersion => "UnsupportedVersion",
            BootInfoError::BadHeaderSize => "BadHeaderSize",
            BootInfoError::BadTotalSize => "BadTotalSize",
            BootInfoError::ReservedNotZero => "ReservedNotZero",
            BootInfoError::BadBootSource => "BadBootSource",
            BootInfoError::BadSelfAddress => "BadSelfAddress",
            BootInfoError::BadMemoryMapBounds => "BadMemoryMapBounds",
            BootInfoError::BadMemoryRange => "BadMemoryRange",
            BootInfoError::UnknownMemoryKind => "UnknownMemoryKind",
            BootInfoError::MemoryMapUnsorted => "MemoryMapUnsorted",
            BootInfoError::MemoryMapOverlap => "MemoryMapOverlap",
            BootInfoError::MemoryMapNotCanonical => "MemoryMapNotCanonical",
            BootInfoError::NoUsableMemory => "NoUsableMemory",
            BootInfoError::BadString => "BadString",
            BootInfoError::BadSelfRange => "BadSelfRange",
            BootInfoError::BadKernelRange => "BadKernelRange",
            BootInfoError::BadPageTableRoot => "BadPageTableRoot",
            BootInfoError::BadStack => "BadStack",
            BootInfoError::BadInitramfs => "BadInitramfs",
            BootInfoError::BadRsdp => "BadRsdp",
            BootInfoError::BadSmbios => "BadSmbios",
            BootInfoError::BadFramebuffer => "BadFramebuffer",
            BootInfoError::BadEntropy => "BadEntropy",
        }
    }

    /// The error with this code, or `None`.
    pub const fn from_code(code: u32) -> Option<Self> {
        if code >= 1 && code <= 25 {
            Some(Self::ALL[(code - 1) as usize])
        } else {
            None
        }
    }
}

impl core::fmt::Display for BootInfoError {
    /// `BOOTINFO-REJECT <code> <name>`, the kernel's serial report.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "BOOTINFO-REJECT {} {}", self.code(), self.name())
    }
}

impl core::error::Error for BootInfoError {}
