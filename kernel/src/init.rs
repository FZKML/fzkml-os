//! Starting `init`, the first process, from the initramfs (KOS-308; ADR 0008,
//! "Initial user ABI").
//!
//! The kernel takes the file `init` from the archive and nothing else. It
//! gives the whole archive to that process, which loads everything else.

use alloc::vec::Vec;
use core::fmt;

use fzkml_abi::{
    ABI_VERSION, CapEntry, EntropyState, Error, ObjectType, Right, START_FLAG_ENTROPY_TEST,
    START_FLAG_INIT, START_MAGIC, StartInfoHeader, Syscall, slot,
};
use fzkml_boot_info::{BootInfo, MemoryKind};
use fzkml_cap::{KERNEL, NewProcess, PAGE};
use fzkml_cpio::CpioError;
use fzkml_elf::{ElfError, Limits};
use sha2::{Digest, Sha256};
use zerocopy::IntoBytes;

use crate::process::{End, Process};
use crate::region::Region;
use crate::vm::UserSpace;
use crate::{EXIT_FAIL, arch, caps, frames, kprintln};

/// The file it is started from.
const NAME: &str = "init";
/// The size of its capability table.
const SLOTS: u32 = 1024;
/// What it may not use, for the kernel's heap (ADR 0006: at most 16 MiB) and
/// what else the kernel does not charge to a process.
const RESERVE: u64 = 24 << 20;

// Where things are in the kernel's own table.
const PROCESS: u32 = 1;
const SPACE: u32 = 2;
const THREAD: u32 = 3;
const LOG: u32 = 4;
const INITRAMFS: u32 = 5;
/// Its memory: the segments, the stack, the IPC buffer, StartInfo.
const FIRST_REGION: u32 = 8;

// Where the kernel puts what is not in the ELF file: above every segment,
// each with unmapped memory around it.
const AREA: u64 = 0x7FFF_0000_0000;
const START_INFO: u64 = AREA + (1 << 20);
const IPC_BUFFER: u64 = AREA + (2 << 20);
const STACK: u64 = AREA + (3 << 20);
const STACK_SIZE: u64 = 64 << 10;

const LIMITS: Limits = Limits {
    vaddr_max: AREA - 1,
    ..Limits::PROCESS
};

const COPY: u32 = Right::Copy.bit();
const CREATE: u32 = Right::Create.bit();
const CONTROL: u32 = Right::Control.bit();
const READ: u32 = Right::Read.bit();
const WRITE: u32 = Right::Write.bit();
const EXECUTE: u32 = Right::Execute.bit();

/// What `init` holds (ADR 0008, "What `init` receives from the kernel"): its
/// slot, the type, the rights, and the kernel's slot it is derived from.
/// Device capabilities follow with KOS-402.
const GRANTS: [(u32, ObjectType, u32, u32); 5] = [
    (slot::PROCESS, ObjectType::Process, CREATE | COPY, PROCESS),
    (
        slot::ADDRESS_SPACE,
        ObjectType::AddressSpace,
        CONTROL | COPY,
        SPACE,
    ),
    (slot::THREAD, ObjectType::Thread, CONTROL | COPY, THREAD),
    (slot::LOG, ObjectType::KernelLog, READ | WRITE | COPY, LOG),
    (
        slot::FIRST_DESCRIBED,
        ObjectType::MemoryRegion,
        READ | COPY,
        INITRAMFS,
    ),
];

/// Why there is no `init`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum InitError {
    /// Its last page has something else in it.
    Shared,
    Archive(CpioError),
    Missing,
    Elf(ElfError),
    /// Mostly `QuotaExceeded`: it needs more memory than there is.
    Kernel(Error),
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InitError::Shared => write!(f, "initramfs: its last page is not its own"),
            InitError::Archive(e) => write!(f, "initramfs: {e}"),
            InitError::Missing => write!(f, "initramfs: it has no file {NAME}"),
            InitError::Elf(e) => e.fmt(f),
            InitError::Kernel(e) => f.write_str(e.name()),
        }
    }
}

impl From<Error> for InitError {
    fn from(e: Error) -> Self {
        InitError::Kernel(e)
    }
}

/// Start `init`, wait for its end, and stop: without it there is nothing to
/// do.
pub(crate) fn run(info: &BootInfo<'_>) -> ! {
    match start(info) {
        // ADR 0008 has numbers for the causes of faults and of exits, which
        // overlap, so this uses words.
        Ok(process) => match process.wait() {
            End::Fault([_, vector, _, rip, ..]) => {
                kprintln!("INIT-EXIT exception {vector} {rip:#x}");
            }
            End::Exited(status) => kprintln!("INIT-EXIT exit {status} 0x0"),
            // Nobody else has its original.
            End::Killed | End::Destroyed => kprintln!("INIT-EXIT killed 0 0x0"),
        },
        Err(e) => kprintln!("FZKML-KERNEL-ERROR init: {e}"),
    }
    arch::exit_qemu(EXIT_FAIL)
}

fn start(info: &BootInfo<'_>) -> Result<alloc::sync::Arc<Process>, InitError> {
    let (archive, phys) = initramfs(info)?;
    let digest = Sha256::digest(archive);
    kprintln!("initramfs: sha256 {digest:x}");
    let files = fzkml_cpio::parse(archive).map_err(InitError::Archive)?;
    let file = files.get(NAME).ok_or(InitError::Missing)?;
    let elf = fzkml_elf::parse(file.data, &LIMITS).map_err(InitError::Elf)?;

    // All that is left but the reserve, less what its object costs.
    let process = Process::new(UserSpace::new().ok_or(Error::QuotaExceeded)?);
    let (given, used) = caps::with(|c| c.quota(KERNEL)).unwrap_or_default();
    let free = (given - used).min(frames::stats().free_frames * PAGE);
    let new = NewProcess {
        quota: free.saturating_sub(RESERVE),
        slots: SLOTS,
    };
    let id = caps::adopt(&process, PROCESS, new)?;

    let mut memory = Memory(FIRST_REGION);
    for s in elf.load_segments() {
        // The CPU cannot refuse reads of what may be written or executed.
        let access = match (s.writable(), s.executable()) {
            (false, false) => READ,
            (true, _) => READ | WRITE,
            (false, true) => READ | EXECUTE,
        };
        memory.map(s.header.p_vaddr, s.header.p_memsz, s.data, access)?;
    }
    memory.map(STACK, STACK_SIZE, &[], READ | WRITE)?;
    memory.map(IPC_BUFFER, PAGE, &[], READ | WRITE)?;
    let start = start_info(info.cmdline());
    memory.map(START_INFO, start.len() as u64, &start, READ)?;

    let thread = [PROCESS, ObjectType::Thread as u32, THREAD, 0, 0, 0];
    caps::call_as(KERNEL, Syscall::ObjCreate, &thread.map(u64::from))?;
    #[allow(unsafe_code)]
    // SAFETY: the frames are of kind `Initramfs`, which the allocator never
    // gets, up to the end of the last page (`initramfs` checked that and
    // cleared what follows the archive). Nothing writes to them: the kernel
    // reads them, and `init` gets no `WRITE`.
    let region = unsafe { Region::fixed(phys) };
    caps::adopt_region(INITRAMFS, (archive.len() as u64).div_ceil(PAGE), region)?;
    caps::with(|c| {
        c.create_boot_object(ObjectType::KernelLog, LOG, 0, caps::Payload::None)?;
        GRANTS
            .iter()
            .try_for_each(|&(to, _, rights, from)| c.grant(from, (id, to), rights))
    })?;

    let rsp = STACK + STACK_SIZE - 8;
    let configure = [THREAD.into(), elf.entry(), rsp, IPC_BUFFER, START_INFO, 0];
    caps::call_as(KERNEL, Syscall::ThreadConfigure, &configure)?;
    kprintln!(
        "init: {} bytes from the initramfs ({} files), entry {:#x}, quota {} KiB",
        file.data.len(),
        files.files().count(),
        elf.entry(),
        new.quota / 1024
    );
    caps::call_as(
        KERNEL,
        Syscall::ThreadStart,
        &[THREAD.into(), 0, 0, 0, 0, 0],
    )?;
    Ok(process)
}

/// The next free one of the kernel's slots, for `init`'s memory.
struct Memory(u32);

impl Memory {
    /// Give `init` memory at `virt`, which it pays for, that starts with
    /// `contents`.
    fn map(&mut self, virt: u64, len: u64, contents: &[u8], access: u32) -> Result<(), Error> {
        let pages = len.div_ceil(PAGE);
        let region = Region::with_contents(pages, contents).ok_or(Error::QuotaExceeded)?;
        caps::charge_region(PROCESS, self.0, pages, region)?;
        let map = [SPACE.into(), self.0.into(), virt, 0, pages, access.into()];
        caps::call_as(KERNEL, Syscall::AsMap, &map)?;
        self.0 += 1;
        Ok(())
    }
}

/// The archive, and where it is in physical memory. Its last page is cleared
/// behind it: `init` will see all of that.
#[allow(unsafe_code)]
fn initramfs<'a>(info: &BootInfo<'a>) -> Result<(&'a [u8], u64), InitError> {
    let h = info.header();
    let (phys, size) = (h.initramfs_phys.get(), h.initramfs_size.get());
    let end = phys + size.next_multiple_of(PAGE);
    let own = info.memory_map().iter().any(|e| {
        e.memory_kind() == Some(MemoryKind::Initramfs)
            && e.phys_start.get() <= phys
            && end <= e.phys_start.get() + e.length.get()
    });
    if !own {
        return Err(InitError::Shared);
    }
    let tail = (size % PAGE) as usize;
    if tail != 0 {
        // SAFETY: a frame of kind `Initramfs`, which is RAM in the physmap,
        // and nothing refers to it yet.
        let last = unsafe { frames::SharedPage::new(end - PAGE) };
        let kept = last.read(tail / 8) & ((1 << (tail % 8 * 8)) - 1);
        last.write(tail / 8, kept);
        for word in tail / 8 + 1..frames::SharedPage::WORDS {
            last.write(word, 0);
        }
    }
    let virt = (h.physmap_virt_base.get() + phys) as *const u8;
    // SAFETY: BootInfo validation and the check above say that these are
    // frames of kind `Initramfs`, which the physmap maps. The allocator never
    // hands them out, and nothing writes to them after the above.
    Ok((
        unsafe { core::slice::from_raw_parts(virt, size as usize) },
        phys,
    ))
}

/// ADR 0008, "StartInfo".
fn start_info(cmdline: &str) -> Vec<u8> {
    let caps_off = size_of::<StartInfoHeader>();
    let args_off = caps_off + GRANTS.len() * size_of::<CapEntry>();
    let header = StartInfoHeader {
        magic: START_MAGIC,
        abi_version: ABI_VERSION,
        total_size: (args_off + cmdline.len()) as u32,
        flags: match crate::entropy::state() {
            EntropyState::TestDeterministic => START_FLAG_INIT | START_FLAG_ENTROPY_TEST,
            _ => START_FLAG_INIT,
        },
        table_slots: SLOTS,
        ipc_buffer_virt: IPC_BUFFER,
        stack_virt: STACK,
        stack_size: STACK_SIZE,
        caps_off: caps_off as u32,
        caps_count: GRANTS.len() as u32,
        args_off: args_off as u32,
        args_len: cmdline.len() as u32,
    };
    let mut out = header.as_bytes().to_vec();
    for (slot, kind, rights, _) in GRANTS {
        let entry = CapEntry {
            slot,
            object_type: kind as u32,
            rights,
            role: 0,
            base: 0,
            length: 0,
        };
        out.extend_from_slice(entry.as_bytes());
    }
    out.extend_from_slice(cmdline.as_bytes());
    out
}
