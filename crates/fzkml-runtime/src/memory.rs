//! Memory shared with other processes (ADR 0008, "Sharing memory with a
//! client"), without `unsafe` for services.
//!
//! - [`Loan`]: a service owns the memory, lends it to a client, and takes it
//!   back before it reads what the client wrote. The client can then neither
//!   change it nor make the service fault.
//! - [`Borrowed`]: the client's side.
//! - [`Memory::input`]: what the supervisor gives to read.

use core::ptr::NonNull;

use fzkml_abi::{CapEntry, Error, ObjectType, Right};

use crate::ipc::{Message, Transfer};
use crate::sys::{Identity, Place};
use crate::{Slot, slots, sys};

const PAGE: u64 = 4096;
/// Where the memory of this module is mapped: above any image, below what
/// `spawn` uses.
pub(crate) const FIRST: u64 = 0x7FE0_0000_0000;
const END: u64 = crate::spawn::ARCHIVE;

/// The right to use the addresses set aside for shared memory. There is one, in
/// the [`Context`](crate::Context). No address is used twice.
#[derive(Debug)]
pub struct Memory {
    next: u64,
    /// What this process held at start. Not `Context::start`, which a service
    /// can replace.
    held: &'static [CapEntry],
}

impl Memory {
    #[cfg_attr(not(target_os = "none"), allow(dead_code))]
    pub(crate) fn new(held: &'static [CapEntry]) -> Memory {
        Memory { next: FIRST, held }
    }

    /// Set `pages` aside, with an unmapped page behind them.
    fn take(&mut self, pages: u64) -> Result<u64, Error> {
        let at = self.next;
        let end = pages
            .checked_add(1)
            .and_then(|n| n.checked_mul(PAGE))
            .and_then(|n| n.checked_add(at));
        self.next = end.filter(|&e| e <= END).ok_or(Error::QuotaExceeded)?;
        Ok(at)
    }

    /// Create memory of at least `bytes` bytes to lend out. Its capability goes
    /// to the empty slot `own`, and the one to lend is made in the empty slot
    /// `lent`. It is paid for by this process.
    #[allow(unsafe_code)]
    pub fn loan(&mut self, own: Slot, lent: Slot, bytes: usize) -> Result<Loan, Error> {
        let pages = (bytes as u64).div_ceil(PAGE).max(1);
        let at = self.take(pages)?;
        sys::obj_create(slots::PROCESS, ObjectType::MemoryRegion, own, pages)?;
        // SAFETY: the region is new, and `Loan` lets nobody else write while it
        // gives out a reference. It deletes neither capability nor mapping.
        let mapped =
            unsafe { sys::as_map(slots::ADDRESS_SPACE, own, at, 0, pages, Right::Read.bit()) };
        if let Err(e) = mapped {
            // SAFETY: it is not mapped anywhere.
            let _ = unsafe { sys::cap_delete(own) };
            return Err(e);
        }
        Ok(Loan {
            own,
            lent,
            at: at as *const u8,
            len: (pages * PAGE) as usize,
            out: false,
        })
    }

    /// Map memory that came in a message, to write to it. Not this process's own:
    /// the original of a region fails with `InvalidArgument`.
    #[allow(unsafe_code)]
    pub fn borrow(&mut self, region: Slot) -> Result<Borrowed, Error> {
        let id = foreign(region)?;
        let at = self.take(id.window)?;
        let access = Right::Read.bit() | Right::Write.bit();
        // SAFETY: `Borrowed` never makes a reference to it. If it is a copy of a
        // `Loan` of this process, `take_back` unmaps this before it gives out one.
        unsafe { sys::as_map(slots::ADDRESS_SPACE, region, at, 0, id.window, access) }?;
        Ok(Borrowed {
            at: at as *mut u8,
            len: (id.window * PAGE) as usize,
        })
    }

    /// Map, for good, a region this process held at start and may only read. Its
    /// length is in whole pages.
    ///
    /// The supervisor that lists such a region promises that nobody writes it
    /// and that it stays for as long as this process runs, as it does for
    /// StartInfo itself.
    #[allow(unsafe_code)]
    pub fn input(&mut self, region: Slot) -> Result<&'static [u8], Error> {
        let listed = self.held.iter().find(|c| c.slot == region.0);
        let id = sys::cap_identify(region)?;
        if id.kind != ObjectType::MemoryRegion {
            return Err(Error::WrongType);
        }
        let write = Right::Write.bit();
        // The slot could have been filled since, with a client's region.
        if listed.is_none_or(|c| {
            c.object_type != ObjectType::MemoryRegion.code() || (c.rights | id.rights) & write != 0
        }) {
            return Err(Error::InsufficientRights);
        }
        let at = self.take(id.window)?;
        // SAFETY: nobody writes it, promises the supervisor.
        unsafe {
            sys::as_map(
                slots::ADDRESS_SPACE,
                region,
                at,
                0,
                id.window,
                Right::Read.bit(),
            )
        }?;
        let len = (id.window * PAGE) as usize;
        // SAFETY: just mapped, initialised, and it stays, as above.
        Ok(unsafe { core::slice::from_raw_parts(at as *const u8, len) })
    }
}

/// The region in a slot, if it is not the original. What is mapped through an
/// original stays mapped when a [`Loan`] is taken back, and could be written
/// while there is a reference to it.
fn foreign(region: Slot) -> Result<Identity, Error> {
    let id = sys::cap_identify(region)?;
    match (id.kind, id.original) {
        (ObjectType::MemoryRegion, false) => Ok(id),
        (ObjectType::MemoryRegion, true) => Err(Error::InvalidArgument),
        _ => Err(Error::WrongType),
    }
}

/// Memory of this process that one client at a time can be lent.
#[derive(Debug)]
pub struct Loan {
    own: Slot,
    lent: Slot,
    at: *const u8,
    len: usize,
    out: bool,
}

impl Loan {
    /// How many bytes there are. Whole pages, so maybe more than asked for.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.len
    }

    /// Whether a client may have it.
    #[must_use]
    pub fn is_out(&self) -> bool {
        self.out
    }

    /// Put a capability to read and write it into `message`. The receiver has to
    /// offer a slot. It is one loan until [`Loan::take_back`], whether the
    /// message is delivered or not; while it lasts this fails with
    /// [`Error::InvalidState`].
    #[allow(unsafe_code)]
    pub fn lend(&mut self, message: &mut Message) -> Result<(), Error> {
        if self.out {
            return Err(Error::InvalidState);
        }
        self.out = true;
        let rights = Right::Read.bit() | Right::Write.bit();
        // SAFETY: `take_back` gives out the only references, and they have ended:
        // `self` is borrowed. It revokes this before it gives out another.
        unsafe { sys::cap_copy_any(self.own, Place::Own(self.lent), rights) }?;
        // Moved, so that the client has the only one, and the slot is free.
        message
            .attach(self.lent, Transfer::Move)
            .map_err(|_| Error::InvalidArgument)
    }

    /// Take it back from whoever has it, and look at what is in it. Nobody else
    /// can write while the result lives: every capability to it but our own is
    /// gone, with all that was mapped through them.
    #[allow(unsafe_code)]
    pub fn take_back(&mut self) -> Result<&[u8], Error> {
        // SAFETY: our own mapping is made with the capability that stays, and no
        // safe call takes an original region out of its slot. What else this
        // unmaps, nothing in this process has references to: at most a
        // `Borrowed`, if a service lends to itself. That was mapped through a
        // copy, see `foreign`.
        unsafe { sys::cap_revoke(self.own) }?;
        self.out = false;
        // SAFETY: mapped in `Memory::loan`, for good, and all of it is
        // initialised. Nobody can write it now: `lend` needs `&mut self`, and no
        // other safe call copies an original region with `WRITE` or maps one to
        // write to it.
        Ok(unsafe { core::slice::from_raw_parts(self.at, self.len) })
    }
}

/// Memory of another process that this one may write to for a while.
#[derive(Debug)]
pub struct Borrowed {
    at: *mut u8,
    len: usize,
}

/// More than fits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfRange;

impl Borrowed {
    /// How many bytes there are.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.len
    }

    /// Let go of the memory and map another region at the same place, which has
    /// to be large enough for it. So a client that borrows again and again needs
    /// no new addresses.
    #[allow(unsafe_code)]
    pub fn replace(&mut self, region: Slot) -> Result<(), Error> {
        let id = foreign(region)?;
        let (at, pages) = (self.at as u64, self.len as u64 / PAGE);
        if id.window > pages {
            return Err(Error::InvalidArgument);
        }
        // SAFETY: only `write` uses it, which holds no reference.
        unsafe { sys::as_unmap(slots::ADDRESS_SPACE, at, pages) }?;
        self.len = 0;
        let access = Right::Read.bit() | Right::Write.bit();
        // SAFETY: as in `Memory::borrow`.
        unsafe { sys::as_map(slots::ADDRESS_SPACE, region, at, 0, id.window, access) }?;
        self.len = (id.window * PAGE) as usize;
        Ok(())
    }

    /// Write `bytes` from offset `at`. **If the owner has taken the memory back,
    /// this process faults,** as ADR 0008 has it. So only write between
    /// receiving the memory and the call that uses it.
    #[allow(unsafe_code)]
    pub fn write(&mut self, at: usize, bytes: &[u8]) -> Result<(), OutOfRange> {
        let end = at.checked_add(bytes.len()).ok_or(OutOfRange)?;
        if end > self.len {
            return Err(OutOfRange);
        }
        let to = NonNull::new(self.at.wrapping_add(at)).ok_or(OutOfRange)?;
        // SAFETY: in the range that `Memory::borrow` mapped, which nothing else
        // in this process uses, so it does not overlap `bytes`. If it is no
        // longer mapped, the write ends the process and nothing else happens.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), to.as_ptr(), bytes.len()) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_used_once_and_run_out() {
        let mut m = Memory::new(&[]);
        let a = m.take(17).unwrap();
        let b = m.take(1).unwrap();
        assert_eq!((a, b), (FIRST, FIRST + 18 * PAGE));
        assert_eq!(m.take(u64::MAX), Err(Error::QuotaExceeded));
        assert_eq!(m.take(u64::MAX / PAGE), Err(Error::QuotaExceeded));
        assert_eq!(m.take((END - FIRST) / PAGE), Err(Error::QuotaExceeded));
        // What failed took nothing.
        assert_eq!(m.take(1), Ok(b + 2 * PAGE));
    }

    #[test]
    fn writes_stay_inside() {
        let mut page = [0u8; 16];
        let mut b = Borrowed {
            at: page.as_mut_ptr(),
            len: page.len(),
        };
        assert_eq!(b.write(14, &[1, 2]), Ok(()));
        for (at, len) in [(14, 3), (16, 1), (17, 0), (usize::MAX, 1)] {
            assert_eq!(b.write(at, &[9; 4][..len]), Err(OutOfRange), "{at} {len}");
        }
        assert_eq!(b.write(16, &[]), Ok(()));
        assert_eq!(page[13..], [0, 1, 2]);
    }
}
