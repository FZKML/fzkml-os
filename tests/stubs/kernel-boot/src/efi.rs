//! The few UEFI 2.10 table layouts this stub reads (section 4). Only the
//! fields it uses are typed; the rest are padding of the right size.

use core::ffi::c_void;

pub(crate) type Status = usize;
pub(crate) const SUCCESS: Status = 0;
pub(crate) const ALLOCATE_ANY_PAGES: u32 = 0;
pub(crate) const LOADER_DATA: u32 = 2;

#[repr(C)]
#[derive(Debug)]
pub(crate) struct TableHeader {
    pub(crate) signature: u64,
    pub(crate) revision: u32,
    pub(crate) header_size: u32,
    pub(crate) crc32: u32,
    pub(crate) reserved: u32,
}

#[repr(C)]
#[derive(Debug)]
pub(crate) struct SystemTable {
    pub(crate) hdr: TableHeader,
    pub(crate) firmware_vendor: *const u16,
    pub(crate) firmware_revision: u32,
    pub(crate) console_in_handle: *mut c_void,
    pub(crate) con_in: *mut c_void,
    pub(crate) console_out_handle: *mut c_void,
    pub(crate) con_out: *mut c_void,
    pub(crate) standard_error_handle: *mut c_void,
    pub(crate) std_err: *mut c_void,
    pub(crate) runtime_services: *mut c_void,
    pub(crate) boot_services: *const BootServices,
    pub(crate) number_of_table_entries: usize,
    pub(crate) configuration_table: *const ConfigurationTable,
}

#[repr(C)]
#[derive(Debug)]
pub(crate) struct ConfigurationTable {
    pub(crate) vendor_guid: [u8; 16],
    pub(crate) vendor_table: *const c_void,
}

pub(crate) type AllocatePages = unsafe extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status;
pub(crate) type GetMemoryMap =
    unsafe extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status;
pub(crate) type ExitBootServices = unsafe extern "efiapi" fn(*mut c_void, usize) -> Status;
pub(crate) type LocateProtocol =
    unsafe extern "efiapi" fn(*const [u8; 16], *mut c_void, *mut *mut c_void) -> Status;
pub(crate) type SetWatchdogTimer =
    unsafe extern "efiapi" fn(usize, u64, usize, *const u16) -> Status;

/// EFI_BOOT_SERVICES up to LocateProtocol.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct BootServices {
    pub(crate) hdr: TableHeader,
    _raise_restore_tpl: [usize; 2],
    pub(crate) allocate_pages: AllocatePages,
    _free_pages: usize,
    pub(crate) get_memory_map: GetMemoryMap,
    /// AllocatePool through UnloadImage: 21 entries.
    _pool_to_unload_image: [usize; 21],
    pub(crate) exit_boot_services: ExitBootServices,
    _monotonic_count_and_stall: [usize; 2],
    pub(crate) set_watchdog_timer: SetWatchdogTimer,
    /// ConnectController through LocateHandleBuffer: 7 entries.
    _connect_to_locate_handle_buffer: [usize; 7],
    pub(crate) locate_protocol: LocateProtocol,
}

const _: () = assert!(core::mem::offset_of!(BootServices, allocate_pages) == 40);
const _: () = assert!(core::mem::offset_of!(BootServices, get_memory_map) == 56);
const _: () = assert!(core::mem::offset_of!(BootServices, exit_boot_services) == 232);
const _: () = assert!(core::mem::offset_of!(BootServices, set_watchdog_timer) == 256);
const _: () = assert!(core::mem::offset_of!(BootServices, locate_protocol) == 320);
const _: () = assert!(core::mem::offset_of!(SystemTable, boot_services) == 96);
const _: () = assert!(core::mem::offset_of!(SystemTable, configuration_table) == 112);

/// GUID text to its on-disk byte order (first three fields little-endian).
pub(crate) const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6],
        d[7],
    ]
}

pub(crate) const ACPI_20_TABLE: [u8; 16] = guid(
    0x8868_E871,
    0xE4F1,
    0x11D3,
    [0xBC, 0x22, 0x00, 0x80, 0xC7, 0x3C, 0x88, 0x81],
);
pub(crate) const ACPI_10_TABLE: [u8; 16] = guid(
    0xEB9D_2D30,
    0x2D88,
    0x11D3,
    [0x9A, 0x16, 0x00, 0x90, 0x27, 0x3F, 0xC1, 0x4D],
);
pub(crate) const SMBIOS3_TABLE: [u8; 16] = guid(
    0xF2FD_1544,
    0x9794,
    0x4A2C,
    [0x99, 0x2E, 0xE5, 0xBB, 0xCF, 0x20, 0xE3, 0x94],
);
pub(crate) const SMBIOS_TABLE: [u8; 16] = guid(
    0xEB9D_2D31,
    0x2D88,
    0x11D3,
    [0x9A, 0x16, 0x00, 0x90, 0x27, 0x3F, 0xC1, 0x4D],
);

/// A memory descriptor as GetMemoryMap returns it (the stride is the
/// descriptor size the firmware reports, which may be larger).
pub(crate) struct Descriptor {
    pub(crate) kind: u32,
    pub(crate) phys_start: u64,
    pub(crate) pages: u64,
}

impl Descriptor {
    pub(crate) fn read(b: &[u8]) -> Self {
        let u64_at = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap_or([0; 8]));
        Descriptor {
            kind: u32::from_le_bytes(b[0..4].try_into().unwrap_or([0; 4])),
            phys_start: u64_at(8),
            pages: u64_at(24),
        }
    }
}

pub(crate) const GRAPHICS_OUTPUT_PROTOCOL: [u8; 16] = guid(
    0x9042_A9DE,
    0x23DC,
    0x4A38,
    [0x96, 0xFB, 0x7A, 0xDE, 0xD0, 0x80, 0x51, 0x6A],
);

/// EFI_GRAPHICS_OUTPUT_PROTOCOL: three functions, then the mode pointer.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct GraphicsOutput {
    _query_set_blt: [usize; 3],
    pub(crate) mode: *const GraphicsMode,
}

/// EFI_GRAPHICS_OUTPUT_PROTOCOL_MODE.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct GraphicsMode {
    pub(crate) max_mode: u32,
    pub(crate) mode: u32,
    pub(crate) info: *const GraphicsModeInfo,
    pub(crate) size_of_info: usize,
    pub(crate) frame_buffer_base: u64,
    pub(crate) frame_buffer_size: usize,
}

/// EFI_GRAPHICS_OUTPUT_MODE_INFORMATION.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct GraphicsModeInfo {
    pub(crate) version: u32,
    pub(crate) horizontal_resolution: u32,
    pub(crate) vertical_resolution: u32,
    /// 0: RGBX 8 bits per colour; 1: BGRX; 2: bit mask; 3: Blt only.
    pub(crate) pixel_format: u32,
    pub(crate) pixel_information: [u32; 4],
    pub(crate) pixels_per_scan_line: u32,
}

const _: () = assert!(core::mem::offset_of!(GraphicsOutput, mode) == 24);
const _: () = assert!(core::mem::offset_of!(GraphicsMode, frame_buffer_base) == 24);
const _: () = assert!(core::mem::offset_of!(GraphicsModeInfo, pixels_per_scan_line) == 32);
