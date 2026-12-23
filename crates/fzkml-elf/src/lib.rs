//! A bounded parser for static ELF64 x86-64 executables (KOS-102).
//!
//! The UEFI and BIOS loaders use it to load the kernel (ADR 0003, "Kernel
//! image requirements"), and the user-space loader will use it later
//! (KOS-308). It is `no_std`, has no `alloc`, no `unsafe` code and no
//! dependencies. It reads only what [`parse`] has bounds-checked, and every
//! count and size is capped by [`Limits`].
//!
//! [`parse`] runs its checks in the order of [`ElfError`]'s codes and reports
//! the first that fails. On success, [`Elf::load_segments`] yields each
//! `PT_LOAD` segment with its file bytes, in ascending address order, and the
//! caller copies them and zeroes the rest of `memsz`. The parser applies no
//! relocations: images with a dynamic section or an interpreter are
//! rejected.
#![no_std]

#[doc(hidden)]
pub mod fuzz;

/// ELF header size for ELF64.
pub const EHDR_SIZE: usize = 64;
/// Program header entry size for ELF64.
pub const PHDR_SIZE: usize = 56;
/// Page size used by [`Limits::require_page_aligned`].
pub const PAGE_SIZE: u64 = 4096;

/// `e_type`: executable file.
pub const ET_EXEC: u16 = 2;
/// `e_machine`: AMD x86-64.
pub const EM_X86_64: u16 = 62;
/// `p_type`: loadable segment.
pub const PT_LOAD: u32 = 1;
/// `p_type`: dynamic linking information.
pub const PT_DYNAMIC: u32 = 2;
/// `p_type`: program interpreter.
pub const PT_INTERP: u32 = 3;
/// `p_type`: thread-local storage.
pub const PT_TLS: u32 = 7;
/// `p_type`: whether the stack is executable (GNU).
pub const PT_GNU_STACK: u32 = 0x6474_E551;
/// `p_flags`: execute.
pub const PF_X: u32 = 1;
/// `p_flags`: write.
pub const PF_W: u32 = 2;
/// `p_flags`: read.
pub const PF_R: u32 = 4;

/// The bounds a caller sets on an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest file, in bytes.
    pub max_file_size: u64,
    /// Largest `e_phnum`.
    pub max_program_headers: u16,
    /// Largest number of `PT_LOAD` segments.
    pub max_load_segments: u16,
    /// Largest sum of `p_memsz` over `PT_LOAD` segments.
    pub max_total_memsz: u64,
    /// Every `PT_LOAD` must have page-aligned `p_offset` and `p_vaddr`.
    pub require_page_aligned: bool,
    /// Lowest virtual address a segment may use.
    pub vaddr_min: u64,
    /// Highest virtual address a segment may use (inclusive).
    pub vaddr_max: u64,
    /// The further rules of ADR 0008 for a process: no `PT_TLS`, and no
    /// `PT_GNU_STACK` that asks for an executable stack.
    pub process: bool,
}

impl Limits {
    /// The kernel image rules of ADR 0003: page-aligned segments in the top
    /// 2 GiB, at most 64 MiB of memory. The file and header counts are
    /// bounds this crate chooses, well above what the kernel needs.
    pub const KERNEL: Limits = Limits {
        max_file_size: 128 << 20,
        max_program_headers: 64,
        max_load_segments: 16,
        max_total_memsz: 64 << 20,
        require_page_aligned: true,
        vaddr_min: 0xFFFF_FFFF_8000_0000,
        vaddr_max: u64::MAX,
        process: false,
    };

    /// The rules of ADR 0008 for a process's image, with the user range of
    /// ADR 0006. The counts and sizes are bounds this crate chooses for
    /// `init`.
    pub const PROCESS: Limits = Limits {
        max_file_size: 64 << 20,
        max_program_headers: 64,
        max_load_segments: 16,
        max_total_memsz: 64 << 20,
        require_page_aligned: true,
        vaddr_min: 0x1_0000,
        vaddr_max: 0x7FFF_FFFF_EFFF,
        process: true,
    };
}

/// Why an image was rejected. Codes are stable; the corpus in
/// `tests/corpus/` names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ElfError {
    /// Fewer than 64 bytes.
    TooShort = 1,
    /// Larger than [`Limits::max_file_size`].
    FileTooLarge = 2,
    /// `e_ident` does not start with `7F 'E' 'L' 'F'`.
    BadMagic = 3,
    /// Not `ELFCLASS64`.
    BadClass = 4,
    /// Not little-endian (`ELFDATA2LSB`).
    BadEndianness = 5,
    /// `EI_VERSION` or `e_version` is not 1.
    BadVersion = 6,
    /// `e_type` is not `ET_EXEC` (static PIE is not accepted).
    BadType = 7,
    /// `e_machine` is not `EM_X86_64`.
    BadMachine = 8,
    /// `e_ehsize` is not 64, or `e_phentsize` is not 56.
    BadHeaderSize = 9,
    /// `e_phnum` is 0, `PN_XNUM` or above the limit, `e_phoff` is not
    /// 8-aligned, or the table runs past the file.
    BadProgramHeaderTable = 10,
    /// No `PT_LOAD` segment, or more than the limit.
    BadLoadSegmentCount = 11,
    /// A `PT_INTERP` or `PT_DYNAMIC` segment is present.
    NotStatic = 12,
    /// A `PT_LOAD` segment has `p_filesz > p_memsz`, `p_memsz` zero, file
    /// bytes past the end of the file, an address range that wraps,
    /// `p_align` not a power of two, or `p_vaddr` and `p_offset` not
    /// congruent modulo `p_align`. As in the ELF specification, a `p_align`
    /// of 0 means 1.
    BadSegment = 13,
    /// [`Limits::require_page_aligned`] is set and a segment's `p_offset`
    /// or `p_vaddr` is not page-aligned.
    SegmentNotPageAligned = 14,
    /// A segment lies outside `vaddr_min ..= vaddr_max`.
    SegmentOutsideWindow = 15,
    /// `PT_LOAD` segments are not in strictly ascending `p_vaddr` order.
    SegmentsUnsorted = 16,
    /// Two `PT_LOAD` segments overlap in memory.
    SegmentsOverlap = 17,
    /// A segment is both writable and executable.
    WritableAndExecutable = 18,
    /// The sum of `p_memsz` exceeds [`Limits::max_total_memsz`].
    MemoryTooLarge = 19,
    /// `e_entry` is not inside an executable `PT_LOAD` segment.
    BadEntry = 20,
    /// [`Limits::process`] is set and there is a `PT_TLS` segment.
    ThreadLocalStorage = 21,
    /// [`Limits::process`] is set and `PT_GNU_STACK` has the execute flag.
    ExecutableStack = 22,
}

impl ElfError {
    /// Every error, in code order.
    pub const ALL: [ElfError; 22] = [
        ElfError::TooShort,
        ElfError::FileTooLarge,
        ElfError::BadMagic,
        ElfError::BadClass,
        ElfError::BadEndianness,
        ElfError::BadVersion,
        ElfError::BadType,
        ElfError::BadMachine,
        ElfError::BadHeaderSize,
        ElfError::BadProgramHeaderTable,
        ElfError::BadLoadSegmentCount,
        ElfError::NotStatic,
        ElfError::BadSegment,
        ElfError::SegmentNotPageAligned,
        ElfError::SegmentOutsideWindow,
        ElfError::SegmentsUnsorted,
        ElfError::SegmentsOverlap,
        ElfError::WritableAndExecutable,
        ElfError::MemoryTooLarge,
        ElfError::BadEntry,
        ElfError::ThreadLocalStorage,
        ElfError::ExecutableStack,
    ];

    /// The numeric code, 1–20.
    pub const fn code(self) -> u32 {
        self as u32
    }

    /// The name, e.g. `BadMagic`.
    pub const fn name(self) -> &'static str {
        match self {
            ElfError::TooShort => "TooShort",
            ElfError::FileTooLarge => "FileTooLarge",
            ElfError::BadMagic => "BadMagic",
            ElfError::BadClass => "BadClass",
            ElfError::BadEndianness => "BadEndianness",
            ElfError::BadVersion => "BadVersion",
            ElfError::BadType => "BadType",
            ElfError::BadMachine => "BadMachine",
            ElfError::BadHeaderSize => "BadHeaderSize",
            ElfError::BadProgramHeaderTable => "BadProgramHeaderTable",
            ElfError::BadLoadSegmentCount => "BadLoadSegmentCount",
            ElfError::NotStatic => "NotStatic",
            ElfError::BadSegment => "BadSegment",
            ElfError::SegmentNotPageAligned => "SegmentNotPageAligned",
            ElfError::SegmentOutsideWindow => "SegmentOutsideWindow",
            ElfError::SegmentsUnsorted => "SegmentsUnsorted",
            ElfError::SegmentsOverlap => "SegmentsOverlap",
            ElfError::WritableAndExecutable => "WritableAndExecutable",
            ElfError::MemoryTooLarge => "MemoryTooLarge",
            ElfError::BadEntry => "BadEntry",
            ElfError::ThreadLocalStorage => "ThreadLocalStorage",
            ElfError::ExecutableStack => "ExecutableStack",
        }
    }

    /// The error with this code, or `None`.
    pub const fn from_code(code: u32) -> Option<Self> {
        if code >= 1 && code as usize <= Self::ALL.len() {
            Some(Self::ALL[(code - 1) as usize])
        } else {
            None
        }
    }
}

impl core::fmt::Display for ElfError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "ELF-REJECT {} {}", self.code(), self.name())
    }
}

impl core::error::Error for ElfError {}

/// One program header, as read from the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct ProgramHeader {
    pub p_type: u32,
    pub p_flags: u32,
    pub p_offset: u64,
    pub p_vaddr: u64,
    pub p_paddr: u64,
    pub p_filesz: u64,
    pub p_memsz: u64,
    pub p_align: u64,
}

impl ProgramHeader {
    fn read(b: &[u8]) -> Self {
        ProgramHeader {
            p_type: u32_at(b, 0),
            p_flags: u32_at(b, 4),
            p_offset: u64_at(b, 8),
            p_vaddr: u64_at(b, 16),
            p_paddr: u64_at(b, 24),
            p_filesz: u64_at(b, 32),
            p_memsz: u64_at(b, 40),
            p_align: u64_at(b, 48),
        }
    }

    /// One past the last byte in memory, as `u128` so 2^64 is representable.
    pub fn vaddr_end(&self) -> u128 {
        u128::from(self.p_vaddr) + u128::from(self.p_memsz)
    }
}

/// A `PT_LOAD` segment of a parsed image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadSegment<'a> {
    /// The program header.
    pub header: ProgramHeader,
    /// The `p_filesz` bytes to copy to `p_vaddr`. The remaining
    /// `p_memsz - p_filesz` bytes are zero.
    pub data: &'a [u8],
}

impl LoadSegment<'_> {
    /// `PF_R` is set.
    pub fn readable(&self) -> bool {
        self.header.p_flags & PF_R != 0
    }
    /// `PF_W` is set.
    pub fn writable(&self) -> bool {
        self.header.p_flags & PF_W != 0
    }
    /// `PF_X` is set.
    pub fn executable(&self) -> bool {
        self.header.p_flags & PF_X != 0
    }
}

/// An image that passed every check.
#[derive(Clone, Copy, Debug)]
pub struct Elf<'a> {
    bytes: &'a [u8],
    entry: u64,
    phoff: usize,
    phnum: usize,
}

impl<'a> Elf<'a> {
    /// `e_entry`; inside an executable segment.
    pub fn entry(&self) -> u64 {
        self.entry
    }

    /// The whole file.
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Every program header, in file order.
    pub fn program_headers(&self) -> impl Iterator<Item = ProgramHeader> + 'a {
        let table = &self.bytes[self.phoff..self.phoff + self.phnum * PHDR_SIZE];
        table
            .as_chunks::<PHDR_SIZE>()
            .0
            .iter()
            .map(|c| ProgramHeader::read(c))
    }

    /// The `PT_LOAD` segments, in ascending address order.
    pub fn load_segments(&self) -> impl Iterator<Item = LoadSegment<'a>> + 'a {
        let bytes = self.bytes;
        self.program_headers()
            .filter(|p| p.p_type == PT_LOAD)
            .map(move |p| {
                let start = p.p_offset as usize;
                LoadSegment {
                    header: p,
                    data: &bytes[start..start + p.p_filesz as usize],
                }
            })
    }

    /// Lowest `p_vaddr` and one past the highest byte, over all segments.
    pub fn vaddr_range(&self) -> (u64, u128) {
        let mut segs = self.load_segments();
        let first = segs.next().map_or(0, |s| s.header.p_vaddr);
        let end = self
            .load_segments()
            .map(|s| s.header.vaddr_end())
            .max()
            .unwrap_or(0);
        (first, end)
    }

    /// Sum of `p_memsz` over the `PT_LOAD` segments.
    pub fn total_memsz(&self) -> u64 {
        // Bounded by max_total_memsz during parsing, so this cannot overflow.
        self.load_segments().map(|s| s.header.p_memsz).sum()
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    let mut a = [0u8; 4];
    a.copy_from_slice(&b[at..at + 4]);
    u32::from_le_bytes(a)
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(a)
}

/// Parse and check `bytes` against `limits`.
pub fn parse<'a>(bytes: &'a [u8], limits: &Limits) -> Result<Elf<'a>, ElfError> {
    use ElfError as E;
    // 1, 2: sizes.
    if bytes.len() < EHDR_SIZE {
        return Err(E::TooShort);
    }
    if bytes.len() as u64 > limits.max_file_size {
        return Err(E::FileTooLarge);
    }
    // 3-6: e_ident and e_version.
    if bytes[..4] != [0x7F, b'E', b'L', b'F'] {
        return Err(E::BadMagic);
    }
    if bytes[4] != 2 {
        return Err(E::BadClass);
    }
    if bytes[5] != 1 {
        return Err(E::BadEndianness);
    }
    if bytes[6] != 1 || u32_at(bytes, 20) != 1 {
        return Err(E::BadVersion);
    }
    // 7-9: type, machine, header sizes.
    if u16_at(bytes, 16) != ET_EXEC {
        return Err(E::BadType);
    }
    if u16_at(bytes, 18) != EM_X86_64 {
        return Err(E::BadMachine);
    }
    if u16_at(bytes, 52) as usize != EHDR_SIZE || u16_at(bytes, 54) as usize != PHDR_SIZE {
        return Err(E::BadHeaderSize);
    }
    let entry = u64_at(bytes, 24);
    let phoff = u64_at(bytes, 32);
    let phnum = u16_at(bytes, 56);

    // 10: the program header table.
    let table_end = u128::from(phoff) + u128::from(phnum) * PHDR_SIZE as u128;
    if phnum == 0
        || phnum == 0xFFFF
        || phnum > limits.max_program_headers
        || !phoff.is_multiple_of(8)
        || table_end > bytes.len() as u128
    {
        return Err(E::BadProgramHeaderTable);
    }
    let elf = Elf {
        bytes,
        entry,
        phoff: phoff as usize,
        phnum: phnum as usize,
    };

    // 11: load segment count.
    let loads = elf
        .program_headers()
        .filter(|p| p.p_type == PT_LOAD)
        .count();
    if loads == 0 || loads > usize::from(limits.max_load_segments) {
        return Err(E::BadLoadSegmentCount);
    }
    // 12: static only.
    if elf
        .program_headers()
        .any(|p| matches!(p.p_type, PT_INTERP | PT_DYNAMIC))
    {
        return Err(E::NotStatic);
    }
    let segs = || elf.program_headers().filter(|p| p.p_type == PT_LOAD);
    // 13: each segment on its own.
    let file_len = bytes.len() as u128;
    if segs().any(|p| {
        p.p_memsz == 0
            || p.p_filesz > p.p_memsz
            || u128::from(p.p_offset) + u128::from(p.p_filesz) > file_len
            || p.vaddr_end() > 1 << 64
            || !p.p_align.max(1).is_power_of_two()
            || p.p_vaddr % p.p_align.max(1) != p.p_offset % p.p_align.max(1)
    }) {
        return Err(E::BadSegment);
    }
    // 14: page alignment.
    if limits.require_page_aligned
        && segs()
            .any(|p| !p.p_offset.is_multiple_of(PAGE_SIZE) || !p.p_vaddr.is_multiple_of(PAGE_SIZE))
    {
        return Err(E::SegmentNotPageAligned);
    }
    // 15: address window.
    if segs()
        .any(|p| p.p_vaddr < limits.vaddr_min || p.vaddr_end() - 1 > u128::from(limits.vaddr_max))
    {
        return Err(E::SegmentOutsideWindow);
    }
    // 16, 17: order and overlap. Sorted, so only neighbours can overlap.
    let mut prev: Option<ProgramHeader> = None;
    for p in segs() {
        if prev.is_some_and(|q| p.p_vaddr <= q.p_vaddr) {
            return Err(E::SegmentsUnsorted);
        }
        prev = Some(p);
    }
    let mut prev: Option<ProgramHeader> = None;
    for p in segs() {
        if prev.is_some_and(|q| q.vaddr_end() > u128::from(p.p_vaddr)) {
            return Err(E::SegmentsOverlap);
        }
        prev = Some(p);
    }
    // 18: W^X.
    if segs().any(|p| p.p_flags & PF_W != 0 && p.p_flags & PF_X != 0) {
        return Err(E::WritableAndExecutable);
    }
    // 19: total memory. At most 64K segments, each < 2^64: sum in u128.
    let total: u128 = segs().map(|p| u128::from(p.p_memsz)).sum();
    if total > u128::from(limits.max_total_memsz) {
        return Err(E::MemoryTooLarge);
    }
    // 20: entry point.
    if !segs().any(|p| {
        p.p_flags & PF_X != 0
            && u128::from(entry) >= u128::from(p.p_vaddr)
            && u128::from(entry) < p.vaddr_end()
    }) {
        return Err(E::BadEntry);
    }
    // 21, 22: what a process may not ask for.
    let any = |kind, flags| {
        limits.process
            && elf
                .program_headers()
                .any(|p| p.p_type == kind && p.p_flags & flags == flags)
    };
    if any(PT_TLS, 0) {
        return Err(E::ThreadLocalStorage);
    }
    if any(PT_GNU_STACK, PF_X) {
        return Err(E::ExecutableStack);
    }
    Ok(elf)
}
