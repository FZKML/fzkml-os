//! StartInfo, checked (ADR 0008, "StartInfo"). The kernel does not check what
//! a creator writes, so the child does.

use fzkml_abi::{
    ABI_VERSION, CapEntry, MAX_ARGS, MAX_START_INFO, ObjectType, START_MAGIC, StartInfoHeader,
};
use zerocopy::FromBytes;

use crate::Slot;

const HEADER: usize = size_of::<StartInfoHeader>();
const KNOWN_FLAGS: u32 = fzkml_abi::START_FLAG_INIT | fzkml_abi::START_FLAG_ENTROPY_TEST;

/// Why a StartInfo area was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartError {
    /// It is shorter than its header, or than the header says.
    Truncated,
    /// The magic is wrong.
    Magic,
    /// It is for another ABI version.
    Version,
    /// The total size is out of range.
    Size,
    /// An undefined flag is set.
    Flags,
    /// The IPC buffer or the stack is not where one can be.
    Address,
    /// The capability entries are misplaced.
    Entries,
    /// An entry has an unknown type, an undefined right, or a slot that is 0,
    /// outside the table or not above the previous one.
    Entry,
    /// The arguments are misplaced or too long.
    Args,
}

/// A StartInfo area that keeps the rules.
#[derive(Clone, Copy, Debug)]
pub struct StartInfo<'a> {
    header: &'a StartInfoHeader,
    caps: &'a [CapEntry],
    args: &'a [u8],
}

/// The size a header gives, if it is in range: how much to look at.
pub fn total_size(header: &StartInfoHeader) -> Result<usize, StartError> {
    if header.magic != START_MAGIC {
        return Err(StartError::Magic);
    }
    if header.abi_version != ABI_VERSION {
        return Err(StartError::Version);
    }
    let size = header.total_size as usize;
    if !(HEADER..=MAX_START_INFO).contains(&size) {
        return Err(StartError::Size);
    }
    Ok(size)
}

impl<'a> StartInfo<'a> {
    /// Check `bytes`, which are 8-aligned and may be longer than the area.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, StartError> {
        let (header, _) =
            StartInfoHeader::ref_from_prefix(bytes).map_err(|_| StartError::Truncated)?;
        let bytes = bytes
            .get(..total_size(header)?)
            .ok_or(StartError::Truncated)?;
        if header.flags & !KNOWN_FLAGS != 0 {
            return Err(StartError::Flags);
        }
        if header.ipc_buffer_virt == 0
            || !header.ipc_buffer_virt.is_multiple_of(4096)
            || header.stack_virt.checked_add(header.stack_size).is_none()
        {
            return Err(StartError::Address);
        }
        let after_header = |off: u32, len: usize| {
            let from = off as usize;
            let to = from.checked_add(len)?;
            (from >= HEADER).then(|| bytes.get(from..to))?
        };
        let caps = (header.caps_count as usize)
            .checked_mul(size_of::<CapEntry>())
            .and_then(|len| after_header(header.caps_off, len))
            .and_then(|b| <[CapEntry]>::ref_from_bytes(b).ok())
            .ok_or(StartError::Entries)?;
        let mut last = 0;
        for c in caps {
            let defined = ObjectType::from_code(c.object_type).map(ObjectType::defined_rights);
            if c.slot <= last
                || c.slot >= header.table_slots
                || defined.is_none_or(|d| c.rights & !d != 0)
            {
                return Err(StartError::Entry);
            }
            last = c.slot;
        }
        let args = Some(header.args_len as usize)
            .filter(|&len| len <= MAX_ARGS)
            .and_then(|len| after_header(header.args_off, len))
            .ok_or(StartError::Args)?;
        Ok(StartInfo { header, caps, args })
    }

    /// The header.
    #[must_use]
    pub fn header(&self) -> &'a StartInfoHeader {
        self.header
    }

    /// The capabilities at start, by ascending slot.
    #[must_use]
    pub fn caps(&self) -> &'a [CapEntry] {
        self.caps
    }

    /// The argument bytes.
    #[must_use]
    pub fn args(&self) -> &'a [u8] {
        self.args
    }

    /// The first capability of this type that its creator tagged `role`.
    #[must_use]
    pub fn find(&self, kind: ObjectType, role: u32) -> Option<Slot> {
        self.caps
            .iter()
            .find(|c| c.object_type == kind.code() && c.role == role)
            .map(|c| Slot(c.slot))
    }

    /// Whether `slot` held a capability at start.
    #[must_use]
    pub fn has(&self, slot: Slot) -> bool {
        self.caps.iter().any(|c| c.slot == slot.0)
    }
}

/// Where the first thread's stack is.
#[derive(Clone, Copy, Debug)]
pub struct Stack {
    bottom: u64,
    size: u64,
}

impl Stack {
    /// Of a process whose creator wrote this header.
    #[cfg_attr(not(target_os = "none"), allow(dead_code))]
    pub(crate) fn of(header: &StartInfoHeader) -> Stack {
        Stack {
            bottom: header.stack_virt,
            size: header.stack_size,
        }
    }

    /// How much of it has been used so far, in bytes. The creator maps it as
    /// zeroes; this finds the deepest place that no longer is one.
    #[must_use]
    #[allow(unsafe_code)]
    pub fn peak(self) -> usize {
        // Whole words only, whatever the header says.
        let first = self.bottom.next_multiple_of(8);
        let end = self.bottom + self.size;
        let mut at = first;
        while at + 8 <= end {
            // SAFETY: aligned, and in the stack, which the creator maps for as
            // long as the process runs. It is no Rust object: it lies below
            // the frames in use. Any bytes are a `u64`, and the only thread
            // that writes there is this one, which is here.
            if unsafe { (at as *const u64).read_volatile() } != 0 {
                break;
            }
            at += 8;
        }
        (end - at) as usize
    }
}
