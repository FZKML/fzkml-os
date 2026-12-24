//! Capability tables, derivation and object lifetime (ADR 0007, KOS-305).
//!
//! [`Caps`] holds every object and every process's table. Each operation
//! checks in the order ADR 0007 lists, and changes nothing if it fails.
//! Deleting and tearing down walk links kept in the slots and objects: they
//! neither allocate nor recurse.
//!
//! The kernel is process 0. It holds the originals of the objects it makes
//! at boot, and `init`'s, in a table no process can name.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod check;
#[cfg(kani)]
mod proofs;
mod teardown;

use alloc::vec::Vec;
use core::mem::size_of;

use fzkml_abi::{Error, MAX_CAPS, ObjectType, Right};

/// The most slots a table may have (ADR 0007, C3).
pub const MAX_SLOTS: u32 = 4096;
/// What a page of a region, or of page tables, costs.
pub const PAGE: u64 = 4096;

/// An object: its place in the kernel's list, and how often that place was
/// used before, so that an ID never names a later object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ObjId {
    index: u32,
    generation: u32,
}

/// The kernel, as a holder of capabilities.
pub const KERNEL: ObjId = ObjId {
    index: 0,
    generation: 0,
};

/// What a capability says, without where it is or what it comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capability {
    /// The object it names.
    pub object: ObjId,
    /// The object's type.
    pub kind: ObjectType,
    /// A subset of [`ObjectType::defined_rights`].
    pub rights: u32,
    /// 0 is "unbadged".
    pub badge: u64,
    /// The offset inside the object and the length, for objects with a window;
    /// otherwise (0, 0).
    pub window: (u64, u64),
}

/// What mint changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refine {
    /// Nothing: a copy.
    Nothing,
    /// Set this badge.
    Badge(u64),
    /// Narrow the window to this offset inside the object, and this length.
    Window(u64, u64),
}

const fn has_badge(kind: ObjectType) -> bool {
    matches!(kind, ObjectType::Endpoint | ObjectType::Notification)
}

const fn has_window(kind: ObjectType) -> bool {
    matches!(
        kind,
        ObjectType::MemoryRegion | ObjectType::MmioRegion | ObjectType::IoPortRange
    )
}

impl Capability {
    /// Whether it carries `right`.
    #[must_use]
    pub const fn has(&self, right: Right) -> bool {
        self.rights & right.bit() != 0
    }

    /// The capability that copy or mint makes of this one (ADR 0007, "Copy",
    /// rows 2 to 4, and "Mint", rows 5 to 7).
    ///
    /// # Errors
    ///
    /// The first row that applies.
    pub fn derive(&self, rights: u32, refine: Refine) -> Result<Capability, Error> {
        if !self.has(Right::Copy) {
            return Err(Error::InsufficientRights);
        }
        if rights & !self.kind.defined_rights() != 0 {
            return Err(Error::UndefinedRights);
        }
        if rights & !self.rights != 0 {
            return Err(Error::RightsNotSubset);
        }
        let mut child = Capability { rights, ..*self };
        match refine {
            Refine::Nothing => {}
            Refine::Badge(badge) => {
                if !has_badge(self.kind) || badge == 0 {
                    return Err(Error::InvalidArgument);
                }
                if self.badge != 0 {
                    return Err(Error::BadgeAlreadySet);
                }
                child.badge = badge;
            }
            Refine::Window(offset, len) => {
                if !has_window(self.kind) {
                    return Err(Error::InvalidArgument);
                }
                let (start, have) = self.window;
                let inside = offset >= start
                    && offset
                        .checked_add(len)
                        .is_some_and(|end| end <= start + have);
                if len == 0 || !inside {
                    return Err(Error::WindowNotSubset);
                }
                child.window = (offset, len);
            }
        }
        Ok(child)
    }
}

/// Where a capability is: a slot of a process's table. The slot after the last
/// one a process can name is the kernel's copy of its fault endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place {
    process: u32,
    slot: u32,
}

/// A filled slot: the capability and its links in the derivation tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Held {
    cap: Capability,
    /// `None` for the original.
    parent: Option<Place>,
    first_child: Option<Place>,
    next: Option<Place>,
    prev: Option<Place>,
    /// Its name for [`Watcher::deleted`]; 0 if nobody asked.
    serial: u64,
}

/// A process's table and quota.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Table {
    /// The slots a process can name, then the fault endpoint.
    slots: Vec<Option<Held>>,
    /// False once it was torn down.
    live: bool,
    quota: u64,
    used: u64,
    /// The first object charged to it.
    first_charged: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Object<T> {
    kind: ObjectType,
    payload: Option<T>,
    /// Where the original is. `None` while it is being destroyed.
    original: Option<Place>,
    /// The process that pays, and how much.
    charged: u32,
    cost: u64,
    next_charged: Option<u32>,
    prev_charged: Option<u32>,
    table: Option<Table>,
    /// On the list of objects being destroyed, and the next one there.
    dying: bool,
    next_dying: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry<T> {
    generation: u32,
    object: Option<Object<T>>,
}

/// Every object, table and capability.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caps<T> {
    entries: Vec<Entry<T>>,
    /// Entries without an object. Its capacity is kept at that of `entries`,
    /// so that destroying an object never allocates.
    free: Vec<u32>,
    last_serial: u64,
}

/// Is told what a deletion takes along.
pub trait Watcher<T> {
    /// A capability that [`Caps::watch`] gave this serial is gone.
    /// `with_holder` if that is because the process that held it was
    /// destroyed.
    ///
    /// If its object is being destroyed too, this is called only for types
    /// with a window, and before the object's [`ended`](Self::ended): what was
    /// mapped through it goes first.
    fn deleted(&mut self, serial: u64, with_holder: bool);

    /// An object is gone.
    fn ended(&mut self, kind: ObjectType, payload: T);
}

/// For those who watch no capability.
impl<T, F: FnMut(ObjectType, T)> Watcher<T> for F {
    fn deleted(&mut self, _: u64, _: bool) {}

    fn ended(&mut self, kind: ObjectType, payload: T) {
        self(kind, payload);
    }
}

/// A capability to send with a message: moved, or else copied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transfer {
    pub slot: u32,
    pub moves: bool,
}

/// The arguments of `proc_create` beside the slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewProcess {
    /// Bytes, taken from the paying process.
    pub quota: u64,
    /// The size of the table, slot 0 included.
    pub slots: u32,
}

/// What an object costs its process, in bytes, beside a child's quota.
#[must_use]
pub fn cost(kind: ObjectType, pages: u64) -> Option<u64> {
    let fixed = match kind {
        ObjectType::Process | ObjectType::Endpoint | ObjectType::Notification => 256,
        ObjectType::MemoryRegion => 256_u64.checked_add(pages.checked_mul(PAGE)?)?,
        // A stack of 16 KiB (ADR 0006) and the registers.
        ObjectType::Thread => 16384 + 1024,
        // Its PML4.
        ObjectType::AddressSpace => PAGE,
        // Made at boot; the kernel pays nothing for them.
        ObjectType::Irq
        | ObjectType::IoPortRange
        | ObjectType::MmioRegion
        | ObjectType::KernelLog => 0,
    };
    Some(fixed)
}

/// What a table of `slots` costs its own process, the hidden slot included.
#[must_use]
pub const fn table_cost(slots: u32) -> u64 {
    (slots as u64 + 1) * size_of::<Option<Held>>() as u64
}

fn empty_table(slots: u32) -> Option<Vec<Option<Held>>> {
    let mut v = Vec::new();
    v.try_reserve_exact(slots as usize + 1).ok()?;
    v.resize_with(slots as usize + 1, || None);
    Some(v)
}

impl<T> Caps<T> {
    /// Only the kernel, with a table of `slots` and all of `memory` to give
    /// away; `None` without memory for the table.
    #[must_use]
    pub fn new(kernel: T, slots: u32, memory: u64) -> Option<Self> {
        let table = Table {
            slots: empty_table(slots)?,
            live: true,
            quota: memory,
            used: 0,
            first_charged: None,
        };
        let mut entries = Vec::new();
        entries.try_reserve(1).ok()?;
        entries.push(Entry {
            generation: 0,
            object: Some(Object {
                kind: ObjectType::Process,
                payload: Some(kernel),
                original: None,
                charged: 0,
                cost: 0,
                next_charged: None,
                prev_charged: None,
                table: Some(table),
                dying: false,
                next_dying: None,
            }),
        });
        Some(Self {
            entries,
            free: Vec::new(),
            last_serial: 0,
        })
    }

    pub(crate) fn object(&self, index: u32) -> &Object<T> {
        self.entries[index as usize]
            .object
            .as_ref()
            .expect("a link to an object that is gone")
    }

    pub(crate) fn object_mut(&mut self, index: u32) -> &mut Object<T> {
        self.entries[index as usize]
            .object
            .as_mut()
            .expect("a link to an object that is gone")
    }

    pub(crate) fn table(&self, process: u32) -> &Table {
        self.object(process).table.as_ref().expect("not a process")
    }

    pub(crate) fn table_mut(&mut self, process: u32) -> &mut Table {
        self.object_mut(process)
            .table
            .as_mut()
            .expect("not a process")
    }

    pub(crate) fn slot_mut(&mut self, at: Place) -> &mut Option<Held> {
        &mut self.table_mut(at.process).slots[at.slot as usize]
    }

    pub(crate) fn held(&self, at: Place) -> &Held {
        self.table(at.process).slots[at.slot as usize]
            .as_ref()
            .expect("a link to an empty slot")
    }

    pub(crate) fn held_mut(&mut self, at: Place) -> &mut Held {
        self.slot_mut(at).as_mut().expect("a link to an empty slot")
    }

    fn id(&self, index: u32) -> ObjId {
        ObjId {
            index,
            generation: self.entries[index as usize].generation,
        }
    }

    /// Whether the object still exists.
    #[must_use]
    pub fn exists(&self, id: ObjId) -> bool {
        self.entries
            .get(id.index as usize)
            .is_some_and(|e| e.generation == id.generation && e.object.is_some())
    }

    /// The kernel's side of an object that exists.
    #[must_use]
    pub fn payload(&self, id: ObjId) -> Option<&T> {
        self.exists(id)
            .then(|| self.object(id.index).payload.as_ref())
            .flatten()
    }

    /// [`payload`](Self::payload), to change it.
    #[must_use]
    pub fn payload_mut(&mut self, id: ObjId) -> Option<&mut T> {
        if !self.exists(id) {
            return None;
        }
        self.object_mut(id.index).payload.as_mut()
    }

    /// The process `id`, if it exists and was not torn down.
    fn live(&self, id: ObjId) -> Result<u32, Error> {
        let live = self.exists(id) && self.object(id.index).table.as_ref().is_some_and(|t| t.live);
        // The caller of a system call is always live. The kernel gets this
        // for a process that ended in the meantime.
        if live {
            Ok(id.index)
        } else {
            Err(Error::InvalidArgument)
        }
    }

    fn source(&self, process: u32, slot: u32) -> Result<(Place, Capability), Error> {
        let slots = &self.table(process).slots;
        if slot as usize >= slots.len() - 1 {
            return Err(Error::InvalidSlot);
        }
        let held = slots[slot as usize].as_ref().ok_or(Error::EmptySlot)?;
        Ok((Place { process, slot }, held.cap))
    }

    fn vacant(&self, process: u32, slot: u32) -> Result<Place, Error> {
        let slots = &self.table(process).slots;
        if slot == 0 || slot as usize >= slots.len() - 1 {
            return Err(Error::InvalidSlot);
        }
        if slots[slot as usize].is_some() {
            return Err(Error::SlotOccupied);
        }
        Ok(Place { process, slot })
    }

    /// The table to place into: the caller's for slot 0, else that of the
    /// process the slot names (ADR 0007, "Placement into another table").
    fn target(&self, caller: u32, slot: u32) -> Result<u32, Error> {
        if slot == 0 {
            return Ok(caller);
        }
        let (_, cap) = self.source(caller, slot)?;
        expect(&cap, ObjectType::Process, Right::Control)?;
        self.live(cap.object)
    }

    /// The capability in a slot, and whether it is the original (`identify`).
    ///
    /// # Errors
    ///
    /// `InvalidSlot` or `EmptySlot`.
    pub fn identify(&self, caller: ObjId, slot: u32) -> Result<(Capability, bool), Error> {
        let (at, cap) = self.source(self.live(caller)?, slot)?;
        Ok((cap, self.held(at).parent.is_none()))
    }

    /// The capability in a slot, for an operation on an object of type `kind`
    /// that needs `right`.
    ///
    /// # Errors
    ///
    /// `InvalidSlot`, `EmptySlot`, `WrongType` or `InsufficientRights`.
    pub fn lookup(
        &self,
        caller: ObjId,
        slot: u32,
        kind: ObjectType,
        right: Right,
    ) -> Result<Capability, Error> {
        let (_, cap) = self.source(self.live(caller)?, slot)?;
        expect(&cap, kind, right)?;
        Ok(cap)
    }

    /// Name the capability in a slot, so that [`Watcher::deleted`] is called
    /// when it goes. Moving it does not change the name.
    ///
    /// # Errors
    ///
    /// `InvalidSlot` or `EmptySlot`.
    pub fn watch(&mut self, caller: ObjId, slot: u32) -> Result<u64, Error> {
        let (at, _) = self.source(self.live(caller)?, slot)?;
        Ok(self.name(at))
    }

    /// [`watch`](Self::watch) the kernel's copy of a process's fault endpoint,
    /// if it has one.
    pub fn watch_fault_endpoint(&mut self, process: ObjId) -> Option<(Capability, u64)> {
        let p = self.live(process).ok()?;
        let slot = self.table(p).slots.len() as u32 - 1;
        let at = Place { process: p, slot };
        let cap = self.slot_mut(at).as_ref()?.cap;
        Some((cap, self.name(at)))
    }

    fn name(&mut self, at: Place) -> u64 {
        if self.held(at).serial == 0 {
            self.last_serial += 1;
            self.held_mut(at).serial = self.last_serial;
        }
        self.held(at).serial
    }

    /// Whether `caller` may send these capabilities in a message: rows 2 and 3
    /// of ADR 0007, "Transfer in an IPC message".
    ///
    /// # Errors
    ///
    /// `InvalidSlot`, `EmptySlot` or `InsufficientRights`.
    pub fn check_transfer(&self, caller: ObjId, send: &[Transfer]) -> Result<(), Error> {
        let caller = self.live(caller)?;
        for (i, t) in send.iter().enumerate() {
            self.source(caller, t.slot)?;
            if send[..i].iter().any(|u| u.slot == t.slot) {
                return Err(Error::InvalidSlot);
            }
        }
        for t in send.iter().filter(|t| !t.moves) {
            if !self.source(caller, t.slot)?.1.has(Right::Copy) {
                return Err(Error::InsufficientRights);
            }
        }
        Ok(())
    }

    /// Transfer capabilities with a message, all or none, into the first
    /// slots that are empty of those `to` offers. Returns those slots.
    ///
    /// # Errors
    ///
    /// As [`check_transfer`](Self::check_transfer), then `TransferRefused`.
    pub fn transfer(
        &mut self,
        from: ObjId,
        send: &[Transfer],
        to: ObjId,
        offered: &[u32],
    ) -> Result<[u32; MAX_CAPS], Error> {
        self.check_transfer(from, send)?;
        let (from, to) = (self.live(from)?, self.live(to)?);
        let mut slots = [0; MAX_CAPS];
        let mut n = 0;
        for &slot in offered {
            if n < send.len().min(MAX_CAPS)
                && !slots[..n].contains(&slot)
                && self.vacant(to, slot).is_ok()
            {
                slots[n] = slot;
                n += 1;
            }
        }
        if n < send.len() {
            return Err(Error::TransferRefused);
        }
        for (t, &slot) in send.iter().zip(&slots) {
            let (at, cap) = self.source(from, t.slot)?;
            let to = Place { process: to, slot };
            if t.moves {
                self.relocate(at, to);
            } else {
                self.insert_child(at, to, cap);
            }
        }
        Ok(slots)
    }

    /// Copy or mint `slot` into `to` of the table `target` names.
    ///
    /// # Errors
    ///
    /// As ADR 0007 lists for copy and mint.
    pub fn copy(
        &mut self,
        caller: ObjId,
        slot: u32,
        target: u32,
        to: u32,
        rights: u32,
        refine: Refine,
    ) -> Result<(), Error> {
        let caller = self.live(caller)?;
        let (from, cap) = self.source(caller, slot)?;
        let child = cap.derive(rights, refine)?;
        let to = self.vacant(self.target(caller, target)?, to)?;
        self.insert_child(from, to, child);
        Ok(())
    }

    /// Move `slot` to `to` of the table `target` names.
    ///
    /// # Errors
    ///
    /// As ADR 0007 lists for move.
    pub fn move_to(&mut self, caller: ObjId, slot: u32, target: u32, to: u32) -> Result<(), Error> {
        let caller = self.live(caller)?;
        let (from, cap) = self.source(caller, slot)?;
        let to = self.vacant(self.target(caller, target)?, to)?;
        debug_assert_eq!(self.held(from).cap, cap);
        self.relocate(from, to);
        Ok(())
    }

    /// Move a capability to an empty slot, with its place in the tree.
    fn relocate(&mut self, from: Place, to: Place) {
        let held = self
            .slot_mut(from)
            .take()
            .expect("a move from an empty slot");
        let object = held.cap.object.index;
        match held.prev {
            Some(prev) => self.held_mut(prev).next = Some(to),
            None => match held.parent {
                Some(parent) => self.held_mut(parent).first_child = Some(to),
                None => self.object_mut(object).original = Some(to),
            },
        }
        if let Some(next) = held.next {
            self.held_mut(next).prev = Some(to);
        }
        let mut child = held.first_child;
        while let Some(c) = child {
            let c = self.held_mut(c);
            c.parent = Some(to);
            child = c.next;
        }
        *self.slot_mut(to) = Some(held);
    }

    fn insert_child(&mut self, parent: Place, at: Place, cap: Capability) {
        let next = self.held_mut(parent).first_child.replace(at);
        if let Some(next) = next {
            self.held_mut(next).prev = Some(at);
        }
        *self.slot_mut(at) = Some(Held {
            cap,
            parent: Some(parent),
            first_child: None,
            next,
            prev: None,
            serial: 0,
        });
    }

    /// Make an object charged to the process `payer` names, with its original
    /// in `to` (`obj_create`). `pages` is a region's size, and 0 for others.
    ///
    /// # Errors
    ///
    /// As ADR 0007 lists for create.
    pub fn create(
        &mut self,
        caller: ObjId,
        payer: u32,
        kind: ObjectType,
        to: u32,
        pages: u64,
        payload: T,
    ) -> Result<ObjId, Error> {
        let caller = self.live(caller)?;
        let (_, cap) = self.source(caller, payer)?;
        expect(&cap, ObjectType::Process, Right::Create)?;
        let sized = match kind {
            ObjectType::MemoryRegion => pages > 0,
            ObjectType::Thread | ObjectType::Endpoint | ObjectType::Notification => pages == 0,
            _ => false,
        };
        if !sized {
            return Err(Error::InvalidArgument);
        }
        let payer = self.live(cap.object)?;
        let to = self.vacant(caller, to)?;
        let cost = cost(kind, pages).ok_or(Error::QuotaExceeded)?;
        self.affords(payer, cost)?;
        self.reserve(1)?;
        Ok(self.add(payer, kind, cost, (0, pages), to, payload, None))
    }

    /// Make a process charged to the one `payer` names, with its original in
    /// `to` and its address space's in `space_to` (`proc_create`). The kernel
    /// keeps a copy of the endpoint in `fault`, with `SEND` only.
    ///
    /// # Errors
    ///
    /// As ADR 0007 lists for create.
    #[allow(clippy::too_many_arguments)]
    pub fn create_process(
        &mut self,
        caller: ObjId,
        payer: u32,
        fault: u32,
        to: u32,
        space_to: u32,
        new: NewProcess,
        payload: T,
        space: T,
    ) -> Result<ObjId, Error> {
        let caller = self.live(caller)?;
        let (_, cap) = self.source(caller, payer)?;
        expect(&cap, ObjectType::Process, Right::Create)?;
        if new.slots == 0 || new.slots > MAX_SLOTS {
            return Err(Error::InvalidArgument);
        }
        let payer = self.live(cap.object)?;
        let (endpoint, report) = self.source(caller, fault)?;
        expect(&report, ObjectType::Endpoint, Right::Send)?;
        let report = report.derive(Right::Send.bit(), Refine::Nothing)?;
        let to = self.vacant(caller, to)?;
        let space_to = self.vacant(caller, space_to)?;
        if to == space_to {
            return Err(Error::SlotOccupied);
        }
        let process = self.new_process(payer, to, space_to, new, payload, space)?;
        let hidden = Place {
            process: process.index,
            slot: new.slots,
        };
        self.insert_child(endpoint, hidden, report);
        Ok(process)
    }

    /// Make a process on the kernel's behalf, such as `init`, with both
    /// originals in the kernel's table and no fault endpoint.
    ///
    /// # Errors
    ///
    /// `InvalidSlot`, `SlotOccupied`, `InvalidArgument` or `QuotaExceeded`.
    pub fn create_boot_process(
        &mut self,
        to: u32,
        space_to: u32,
        new: NewProcess,
        payload: T,
        space: T,
    ) -> Result<ObjId, Error> {
        let to = self.vacant(KERNEL.index, to)?;
        let space_to = self.vacant(KERNEL.index, space_to)?;
        if to == space_to {
            return Err(Error::SlotOccupied);
        }
        if new.slots == 0 || new.slots > MAX_SLOTS {
            return Err(Error::InvalidArgument);
        }
        self.new_process(KERNEL.index, to, space_to, new, payload, space)
    }

    fn new_process(
        &mut self,
        payer: u32,
        to: Place,
        space_to: Place,
        new: NewProcess,
        payload: T,
        space: T,
    ) -> Result<ObjId, Error> {
        let full = Err(Error::QuotaExceeded);
        let (Some(own), Some(space_cost)) = (
            cost(ObjectType::Process, 0),
            cost(ObjectType::AddressSpace, 0),
        ) else {
            return full;
        };
        let Some(total) = own.checked_add(new.quota) else {
            return full;
        };
        let used = table_cost(new.slots);
        if used + space_cost > new.quota {
            return full;
        }
        self.affords(payer, total)?;
        self.reserve(2)?;
        let Some(slots) = empty_table(new.slots) else {
            return full;
        };
        let table = Table {
            slots,
            live: true,
            quota: new.quota,
            used,
            first_charged: None,
        };
        let kind = ObjectType::Process;
        let process = self.add(payer, kind, total, (0, 0), to, payload, Some(table));
        let kind = ObjectType::AddressSpace;
        self.add(
            process.index,
            kind,
            space_cost,
            (0, 0),
            space_to,
            space,
            None,
        );
        Ok(process)
    }

    /// Make a boot object, with its original in the kernel's table. `window`
    /// is its size, for those that have one.
    ///
    /// # Errors
    ///
    /// `InvalidSlot`, `SlotOccupied`, or `QuotaExceeded` without memory.
    pub fn create_boot_object(
        &mut self,
        kind: ObjectType,
        to: u32,
        window: u64,
        payload: T,
    ) -> Result<ObjId, Error> {
        let to = self.vacant(KERNEL.index, to)?;
        self.reserve(1)?;
        Ok(self.add(KERNEL.index, kind, 0, (0, window), to, payload, None))
    }

    /// The kernel places a child of a capability in its own table into a
    /// process's.
    ///
    /// # Errors
    ///
    /// As for copy; `InvalidArgument` if the process has ended.
    pub fn grant(&mut self, slot: u32, to: (ObjId, u32), rights: u32) -> Result<(), Error> {
        let (from, cap) = self.source(KERNEL.index, slot)?;
        let child = cap.derive(rights, Refine::Nothing)?;
        let to = self.vacant(self.live(to.0)?, to.1)?;
        self.insert_child(from, to, child);
        Ok(())
    }

    /// Charge `bytes` more to a process: page tables, for one.
    ///
    /// # Errors
    ///
    /// `QuotaExceeded`, or `InvalidArgument` if the process has ended.
    pub fn charge(&mut self, process: ObjId, bytes: u64) -> Result<(), Error> {
        let p = self.live(process)?;
        self.affords(p, bytes)?;
        self.table_mut(p).used += bytes;
        Ok(())
    }

    /// The quota of a process and how much of it is used.
    #[must_use]
    pub fn quota(&self, process: ObjId) -> Option<(u64, u64)> {
        self.exists(process)
            .then(|| self.object(process.index).table.as_ref())
            .flatten()
            .map(|t| (t.quota, t.used))
    }

    fn affords(&self, process: u32, bytes: u64) -> Result<(), Error> {
        let t = self.table(process);
        if bytes <= t.quota - t.used {
            Ok(())
        } else {
            Err(Error::QuotaExceeded)
        }
    }

    /// Make room for `n` objects, so that adding them cannot fail.
    fn reserve(&mut self, n: usize) -> Result<(), Error> {
        let missing = n.saturating_sub(self.free.len());
        let after = self.entries.len() + missing;
        if self.entries.try_reserve(missing).is_err()
            || self.free.try_reserve(after - self.free.len()).is_err()
            || u32::try_from(after).is_err()
        {
            return Err(Error::QuotaExceeded);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        payer: u32,
        kind: ObjectType,
        cost: u64,
        window: (u64, u64),
        to: Place,
        payload: T,
        table: Option<Table>,
    ) -> ObjId {
        let index = self.free.pop().unwrap_or_else(|| {
            self.entries.push(Entry {
                generation: 0,
                object: None,
            });
            self.entries.len() as u32 - 1
        });
        let t = self.table_mut(payer);
        t.used += cost;
        let next_charged = t.first_charged.replace(index);
        if let Some(next) = next_charged {
            self.object_mut(next).prev_charged = Some(index);
        }
        self.entries[index as usize].object = Some(Object {
            kind,
            payload: Some(payload),
            original: Some(to),
            charged: payer,
            cost,
            next_charged,
            prev_charged: None,
            table,
            dying: false,
            next_dying: None,
        });
        let object = self.id(index);
        *self.slot_mut(to) = Some(Held {
            cap: Capability {
                object,
                kind,
                rights: kind.defined_rights(),
                badge: 0,
                window: if has_window(kind) { window } else { (0, 0) },
            },
            parent: None,
            first_child: None,
            next: None,
            prev: None,
            serial: 0,
        });
        object
    }
}

fn expect(cap: &Capability, kind: ObjectType, right: Right) -> Result<(), Error> {
    if cap.kind != kind {
        Err(Error::WrongType)
    } else if !cap.has(right) {
        Err(Error::InsufficientRights)
    } else {
        Ok(())
    }
}
