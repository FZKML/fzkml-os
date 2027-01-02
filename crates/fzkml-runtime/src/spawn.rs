//! Creating, filling and starting a process in one call (ADR 0008, "Create,
//! fill and start").

use fzkml_abi::{
    ABI_VERSION, CapEntry, Error, MAX_ARGS, ObjectType, Right, START_MAGIC, StartInfoHeader,
};
use fzkml_elf::{ElfError, Limits};
use zerocopy::IntoBytes;

use crate::{Slot, slots, sys};

const PAGE: u64 = 4096;

/// Where `init` finds the initramfs, and where a creator briefly maps a
/// child's memory to fill it. Both are far above any image, below the kernel's
/// own area.
pub(crate) const ARCHIVE: u64 = 0x7FF0_0000_0000;
const WINDOW: u64 = 0x7FF8_0000_0000;

// What the image does not say. The kernel uses the same places for `init`.
const AREA: u64 = 0x7FFF_0000_0000;
const START_INFO: u64 = AREA + (1 << 20);
const IPC_BUFFER: u64 = AREA + (2 << 20);
const STACK: u64 = AREA + (3 << 20);
const STACK_SIZE: u64 = 64 << 10;

const LIMITS: Limits = Limits {
    // Below what `memory` uses.
    vaddr_max: crate::memory::FIRST - 1,
    ..Limits::PROCESS
};

/// Consecutive slots the creator sets aside for a child: its `Process`, its
/// `AddressSpace`, its `Thread`, and its memory.
pub const CHILD_SLOTS: u32 = 24;
const _: () = assert!(3 + LIMITS.max_load_segments as u32 + 3 <= CHILD_SLOTS);

/// Most capabilities a child can be given at start.
pub const MAX_GRANTS: usize = 32;

/// A capability the child is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grant {
    /// The creator's, which needs `COPY`. See [`sys::cap_copy`] for regions. Deleting or revoking it takes the
    /// child's away. The child's own `Process`, `AddressSpace` and `Thread` are
    /// in the first three slots set aside for it.
    pub from: Slot,
    /// The child's slot.
    pub to: Slot,
    /// Its type, for StartInfo.
    pub kind: ObjectType,
    /// At most the creator's.
    pub rights: u32,
    /// A tag for the child.
    pub role: u32,
    /// For an endpoint or a notification: the badge it gets. 0 leaves the
    /// creator's.
    pub badge: u64,
}

/// What to make.
#[derive(Clone, Copy, Debug)]
pub struct Child<'a> {
    /// The ELF file.
    pub image: &'a [u8],
    /// The first of [`CHILD_SLOTS`] empty slots of the creator.
    pub at: Slot,
    /// The creator's endpoint capability for the child's reports, which arrive
    /// with its badge. It needs `SEND` and `COPY`, and has to stay.
    pub reports: Slot,
    /// Bytes of the creator's quota the child gets, for all of its memory.
    pub quota: u64,
    /// The size of its capability table.
    pub table_slots: u32,
    /// All it holds, by ascending slot.
    pub grants: &'a [Grant],
    /// At most [`MAX_ARGS`] bytes.
    pub args: &'a [u8],
}

/// Why there is no child. Nothing is left of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnError {
    /// The image breaks a rule of ADR 0008.
    Image(ElfError),
    /// Too many grants, not in order, or too long arguments.
    Request,
    /// The kernel refused. Mostly `QuotaExceeded`.
    Kernel(Error),
}

impl From<Error> for SpawnError {
    fn from(e: Error) -> Self {
        SpawnError::Kernel(e)
    }
}

/// The right to use the address range through which children are filled. There
/// is one, in the [`Context`](crate::Context).
#[derive(Debug)]
pub struct Spawner(());

impl Spawner {
    #[cfg_attr(not(target_os = "none"), allow(dead_code))]
    pub(crate) fn new() -> Spawner {
        Spawner(())
    }

    /// Create a process and start it. Its memory belongs to it and is paid for
    /// from its quota. This process needs slots 1 and 2.
    pub fn spawn(&mut self, child: &Child<'_>) -> Result<Running, SpawnError> {
        let elf = fzkml_elf::parse(child.image, &LIMITS).map_err(SpawnError::Image)?;
        let mut start = [0; START_MAX];
        let start = start_info(child, &mut start).ok_or(SpawnError::Request)?;
        let [process, space, thread] = [0, 1, 2].map(|n| Slot(child.at.0 + n));
        sys::proc_create(
            slots::PROCESS,
            child.reports,
            process,
            space,
            child.quota,
            child.table_slots,
        )?;
        let running = Running { process };
        let filled = (|| {
            let mut memory = Memory {
                process,
                space,
                next: Slot(thread.0 + 1),
            };
            for s in elf.load_segments() {
                // The CPU cannot refuse reads of what may be written or executed.
                let access = Right::Read.bit()
                    | if s.writable() { Right::Write.bit() } else { 0 }
                    | if s.executable() {
                        Right::Execute.bit()
                    } else {
                        0
                    };
                memory.add(s.header.p_vaddr, s.header.p_memsz, s.data, access)?;
            }
            let read_write = Right::Read.bit() | Right::Write.bit();
            memory.add(STACK, STACK_SIZE, &[], read_write)?;
            memory.add(IPC_BUFFER, PAGE, &[], read_write)?;
            memory.add(START_INFO, start.len() as u64, start, Right::Read.bit())?;
            sys::obj_create(process, ObjectType::Thread, thread, 0)?;
            for g in child.grants {
                let to = sys::Place::In(process, g.to);
                match g.badge {
                    0 => sys::cap_copy(g.from, to, g.rights),
                    badge => sys::cap_mint_badge(g.from, to, g.rights, badge),
                }?;
            }
            configure(thread, elf.entry())?;
            sys::thread_start(thread)
        })();
        match filled {
            Ok(()) => Ok(running),
            Err(e) => {
                running.destroy();
                Err(e.into())
            }
        }
    }
}

impl Spawner {
    /// Create a region of this process's in the empty slot `to` that starts with
    /// `contents` and is zero up to a whole page, to give to children. Give it
    /// without `WRITE`, and keep it for as long as one of them runs.
    pub fn region(&mut self, to: Slot, contents: &[u8]) -> Result<(), Error> {
        let pages = (contents.len() as u64).div_ceil(PAGE).max(1);
        sys::obj_create(slots::PROCESS, ObjectType::MemoryRegion, to, pages)?;
        fill(to, contents)
    }
}

/// Write `contents` to the start of a region that was just created, is all
/// zeroes, and is large enough.
#[allow(unsafe_code)]
fn fill(region: Slot, contents: &[u8]) -> Result<(), Error> {
    if contents.is_empty() {
        return Ok(());
    }
    let used = (contents.len() as u64).div_ceil(PAGE);
    let read_write = Right::Read.bit() | Right::Write.bit();
    // SAFETY: nobody else has the region, whose original stays in this slot
    // until after `as_unmap`.
    unsafe { sys::as_map(slots::ADDRESS_SPACE, region, WINDOW, 0, used, read_write) }?;
    // SAFETY: `contents` fits in the `used` pages, which were just mapped for
    // writing where nothing was, so they do not overlap it.
    unsafe {
        core::ptr::copy_nonoverlapping(contents.as_ptr(), WINDOW as *mut u8, contents.len());
    }
    // SAFETY: nothing refers to it any more.
    unsafe { sys::as_unmap(slots::ADDRESS_SPACE, WINDOW, used) }
}

#[allow(unsafe_code)]
fn configure(thread: Slot, entry: u64) -> Result<(), Error> {
    let stack = STACK + STACK_SIZE - 8;
    // SAFETY: the thread is another process's.
    unsafe { sys::thread_configure(thread, entry, stack, IPC_BUFFER, START_INFO) }
}

/// A child's memory, as it is made.
struct Memory {
    process: Slot,
    space: Slot,
    next: Slot,
}

impl Memory {
    /// Memory of the child's at `at` that starts with `contents` and is zero
    /// after it.
    #[allow(unsafe_code)]
    fn add(&mut self, at: u64, len: u64, contents: &[u8], access: u32) -> Result<(), Error> {
        let (region, pages) = (self.next, len.div_ceil(PAGE));
        // The slot was empty, or this fails: the region is new.
        sys::obj_create(self.process, ObjectType::MemoryRegion, region, pages)?;
        self.next.0 += 1;
        fill(region, contents)?;
        // SAFETY: the address space is another process's.
        unsafe { sys::as_map(self.space, region, at, 0, pages, access) }
    }
}

/// A child that was started.
#[derive(Debug)]
pub struct Running {
    process: Slot,
}

impl Running {
    /// Its `Process`.
    #[must_use]
    pub fn process(&self) -> Slot {
        self.process
    }

    /// End it if it has not ended, and forget it. All slots set aside for it
    /// are empty again. An EXIT report may still arrive.
    #[allow(unsafe_code)]
    pub fn destroy(self) {
        // SAFETY: the slot still holds the child's `Process`, because no safe
        // call moves one. What ends with it is the child's: its threads, and its
        // memory, which is no longer mapped here.
        let _ = unsafe { sys::cap_delete(self.process) };
    }
}

/// Largest StartInfo there is.
const START_MAX: usize =
    size_of::<StartInfoHeader>() + MAX_GRANTS * size_of::<CapEntry>() + MAX_ARGS;

/// Write the child's StartInfo; `None` if the request breaks a rule.
fn start_info<'b>(child: &Child<'_>, out: &'b mut [u8; START_MAX]) -> Option<&'b [u8]> {
    let caps_off = size_of::<StartInfoHeader>();
    let args_off = caps_off + child.grants.len() * size_of::<CapEntry>();
    let total = args_off + child.args.len();
    let ordered = child.grants.is_sorted_by(|a, b| a.to < b.to);
    if child.grants.len() > MAX_GRANTS || child.args.len() > MAX_ARGS || !ordered {
        return None;
    }
    let header = StartInfoHeader {
        magic: START_MAGIC,
        abi_version: ABI_VERSION,
        total_size: total as u32,
        flags: 0,
        table_slots: child.table_slots,
        ipc_buffer_virt: IPC_BUFFER,
        stack_virt: STACK,
        stack_size: STACK_SIZE,
        caps_off: caps_off as u32,
        caps_count: child.grants.len() as u32,
        args_off: args_off as u32,
        args_len: child.args.len() as u32,
    };
    let out = &mut out[..total];
    out[..caps_off].copy_from_slice(header.as_bytes());
    let (entries, _) = out[caps_off..args_off].as_chunks_mut::<{ size_of::<CapEntry>() }>();
    for (g, entry) in child.grants.iter().zip(entries) {
        let e = CapEntry {
            slot: g.to.0,
            object_type: g.kind.code(),
            rights: g.rights,
            role: g.role,
            base: 0,
            length: 0,
        };
        entry.copy_from_slice(e.as_bytes());
    }
    out[args_off..].copy_from_slice(child.args);
    Some(out)
}

/// Map the initramfs the kernel gave `init`, for good.
///
/// # Safety
///
/// Slot 16 holds it: a region that nobody can write, and that stays.
#[cfg(target_os = "none")]
#[allow(unsafe_code)]
pub(crate) unsafe fn map_archive() -> Result<&'static [u8], Error> {
    let region = slots::FIRST_FREE;
    let id = sys::cap_identify(region)?;
    if id.kind != ObjectType::MemoryRegion {
        return Err(Error::WrongType);
    }
    let read = Right::Read.bit();
    // SAFETY: nobody writes it, says the caller.
    unsafe { sys::as_map(slots::ADDRESS_SPACE, region, ARCHIVE, 0, id.window, read) }?;
    let len = (id.window * PAGE) as usize;
    // SAFETY: just mapped, and it stays, says the caller.
    Ok(unsafe { core::slice::from_raw_parts(ARCHIVE as *const u8, len) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::start::StartInfo;

    const GRANT: Grant = Grant {
        from: Slot(40),
        to: Slot(16),
        kind: ObjectType::Endpoint,
        rights: 1 << 3,
        role: 7,
        badge: 0,
    };

    fn child<'a>(grants: &'a [Grant], args: &'a [u8]) -> Child<'a> {
        Child {
            image: &[],
            at: Slot(100),
            reports: Slot(20),
            quota: 1 << 20,
            table_slots: 64,
            grants,
            args,
        }
    }

    /// What a creator writes, the child accepts.
    #[test]
    fn start_info_agrees_with_its_reader() {
        #[repr(align(8))]
        struct Aligned([u8; START_MAX]);
        let second = Grant {
            to: Slot(63),
            role: 0,
            ..GRANT
        };
        for (grants, args) in [
            (&[][..], &b""[..]),
            (&[GRANT, second], b"oom"),
            (&[GRANT], &[b'x'; MAX_ARGS]),
        ] {
            let mut out = Aligned([0xAA; START_MAX]);
            let bytes = start_info(&child(grants, args), &mut out.0).unwrap();
            let info = StartInfo::parse(bytes).unwrap();
            assert_eq!(info.args(), args);
            assert_eq!(info.header().stack_virt, STACK);
            let got = info.caps().iter().map(|c| (c.slot, c.role));
            assert!(got.eq(grants.iter().map(|g| (g.to.0, g.role))));
        }
    }

    #[test]
    fn bad_requests_are_refused() {
        let mut out = [0; START_MAX];
        let mut refused =
            |grants: &[Grant], args: &[u8]| start_info(&child(grants, args), &mut out).is_none();
        assert!(refused(&[GRANT, GRANT], b""), "the same slot twice");
        assert!(refused(&[GRANT; MAX_GRANTS + 1], b""));
        assert!(refused(&[], &[0; MAX_ARGS + 1]));
    }
}
