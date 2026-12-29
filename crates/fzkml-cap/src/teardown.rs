//! Delete, revoke, and the end of objects and processes (ADR 0007,
//! "Derivation and object lifetime").
//!
//! Ending one object can end many: a process takes along what is charged to
//! it and every object whose original it holds, and those may be processes
//! again, its own ancestors among them. So this first collects all of them on
//! a list, then deletes every capability involved, and only then releases the
//! objects, each process after everything charged to it.

use alloc::vec::Vec;

use fzkml_abi::Error;

use crate::{Caps, KERNEL, ObjId, Place, Watcher, has_window};

/// The objects being destroyed, linked through them.
#[derive(Default)]
struct Dying {
    first: Option<u32>,
    last: Option<u32>,
}

impl<T> Caps<T> {
    /// Delete a slot and every descendant of its capability. If it held an
    /// original, its object ends; `watcher` gets each object that does.
    ///
    /// # Errors
    ///
    /// `InvalidSlot` or `EmptySlot`.
    pub fn delete(
        &mut self,
        caller: ObjId,
        slot: u32,
        watcher: &mut dyn Watcher<T>,
    ) -> Result<(), Error> {
        let (at, cap) = self.source(self.live(caller)?, slot)?;
        if self.held(at).parent.is_none() {
            let mut dying = Dying::default();
            self.condemn(&mut dying, cap.object.index);
            self.end(dying, watcher);
        } else {
            self.delete_tree(at, watcher);
        }
        Ok(())
    }

    /// Delete every descendant of the capability in a slot.
    ///
    /// # Errors
    ///
    /// `InvalidSlot` or `EmptySlot`.
    pub fn revoke(
        &mut self,
        caller: ObjId,
        slot: u32,
        watcher: &mut dyn Watcher<T>,
    ) -> Result<(), Error> {
        let (at, _) = self.source(self.live(caller)?, slot)?;
        while let Some(child) = self.held(at).first_child {
            self.delete_tree(child, watcher);
        }
        Ok(())
    }

    /// End a process that exits or is killed. Everything it holds and
    /// everything charged to it goes, and its quota returns to its creator.
    /// The object stays, dead, with the kernel's copy of its fault endpoint,
    /// until its original is deleted, unless the process held that itself.
    ///
    /// Does nothing if it has ended already. Returns whether it did
    /// something and the object is still there.
    pub fn exit(&mut self, process: ObjId, watcher: &mut dyn Watcher<T>) -> bool {
        let Ok(p) = self.live(process) else {
            return false;
        };
        assert_ne!(process, KERNEL, "the kernel cannot exit");
        let mut dying = Dying::default();
        self.condemn_contents(&mut dying, p);
        let hidden = self.table(p).slots.len() as u32 - 1;
        self.delete_slots(p, hidden, watcher);
        self.end(dying, watcher);
        if !self.exists(process) {
            return false;
        }
        let t = self.table_mut(p);
        debug_assert!(t.first_charged.is_none());
        t.live = false;
        // Keep slot 0, which is always empty, and the fault endpoint.
        let fault = t.slots.pop().flatten();
        t.slots.truncate(1);
        t.slots.push(None);
        let quota = core::mem::take(&mut t.quota);
        t.used = 0;
        if let Some(held) = fault {
            let at = Place {
                process: p,
                slot: 1,
            };
            self.relink(&held, at);
            *self.slot_mut(at) = Some(held);
        }
        let o = self.object_mut(p);
        o.cost -= quota;
        let payer = o.charged;
        self.table_mut(payer).used -= quota;
        true
    }

    /// Point what refers to `held` at its new place. It has no children.
    fn relink(&mut self, held: &crate::Held, at: Place) {
        debug_assert!(held.first_child.is_none());
        match (held.prev, held.parent) {
            (Some(prev), _) => self.held_mut(prev).next = Some(at),
            (None, Some(parent)) => self.held_mut(parent).first_child = Some(at),
            (None, None) => {}
        }
        if let Some(next) = held.next {
            self.held_mut(next).prev = Some(at);
        }
    }

    /// Empty a slot and those of all its descendants, leaves first.
    pub(crate) fn delete_tree(&mut self, root: Place, watcher: &mut dyn Watcher<T>) {
        let mut at = root;
        loop {
            if let Some(child) = self.held(at).first_child {
                at = child;
                continue;
            }
            let held = self.slot_mut(at).take().expect("a link to an empty slot");
            // Who waits on an object that is being destroyed learns that when
            // it ends. What is mapped has to go before the frames do.
            let object_dies = self.object(held.cap.object.index).dying;
            if held.serial != 0 && (has_window(held.cap.kind) || !object_dies) {
                watcher.deleted(held.serial, self.object(at.process).dying);
            }
            match (held.prev, held.parent) {
                (Some(prev), _) => self.held_mut(prev).next = held.next,
                (None, Some(parent)) => self.held_mut(parent).first_child = held.next,
                (None, None) => self.object_mut(held.cap.object.index).original = None,
            }
            if let Some(next) = held.next {
                self.held_mut(next).prev = held.prev;
            }
            match held.parent {
                Some(parent) if at != root => at = parent,
                _ => return,
            }
        }
    }

    fn condemn(&mut self, dying: &mut Dying, index: u32) {
        let o = self.object_mut(index);
        if o.dying {
            return;
        }
        o.dying = true;
        match dying.last.replace(index) {
            Some(last) => self.object_mut(last).next_dying = Some(index),
            None => dying.first = Some(index),
        }
    }

    /// Condemn what is charged to a process, and what it holds the original of.
    fn condemn_contents(&mut self, dying: &mut Dying, process: u32) {
        for slot in 0..self.table(process).slots.len() {
            if let Some(h) = &self.table(process).slots[slot]
                && h.parent.is_none()
            {
                let object = h.cap.object.index;
                self.condemn(dying, object);
            }
        }
        let mut charged = self.table(process).first_charged;
        while let Some(c) = charged {
            self.condemn(dying, c);
            charged = self.object(c).next_charged;
        }
    }

    /// Delete the first `n` slots of a process.
    fn delete_slots(&mut self, process: u32, n: u32, watcher: &mut dyn Watcher<T>) {
        for slot in 0..n {
            let at = Place { process, slot };
            if self.slot_mut(at).is_some() {
                self.delete_tree(at, watcher);
            }
        }
    }

    fn end(&mut self, mut dying: Dying, watcher: &mut dyn Watcher<T>) {
        // The list grows while this walks it.
        let mut at = dying.first;
        while let Some(o) = at {
            if self.object(o).table.is_some() {
                self.condemn_contents(&mut dying, o);
            }
            at = self.object(o).next_dying;
        }

        let mut at = dying.first;
        while let Some(o) = at {
            if let Some(original) = self.object(o).original {
                self.delete_tree(original, watcher);
            }
            if self.object(o).table.is_some() {
                let slots = self.table(o).slots.len() as u32;
                self.delete_slots(o, slots, watcher);
            }
            at = self.object(o).next_dying;
        }

        // An object without anything charged to it can go, and then perhaps
        // the process that paid for it.
        let mut at = dying.first;
        while let Some(o) = at {
            at = self.object(o).next_dying;
            let mut o = o;
            while self.object(o).dying && self.release(o, watcher) {
                o = self.object(o).charged;
            }
        }

        let mut at = dying.first;
        while let Some(o) = at {
            at = self.object(o).next_dying;
            let e = &mut self.entries[o as usize];
            e.object = None;
            // An index whose generations are used up is not used again.
            if let Some(g) = e.generation.checked_add(1) {
                e.generation = g;
                debug_assert!(self.free.len() < self.free.capacity());
                self.free.push(o);
            }
        }
    }

    /// Refund an object and hand it over, unless something is still charged
    /// to it or it was handed over already.
    fn release(&mut self, index: u32, watcher: &mut dyn Watcher<T>) -> bool {
        let o = self.object_mut(index);
        if o.table.as_ref().is_some_and(|t| t.first_charged.is_some()) {
            return false;
        }
        let Some(payload) = o.payload.take() else {
            return false;
        };
        if let Some(t) = &mut o.table {
            t.live = false;
            t.slots = Vec::new();
        }
        let (kind, payer, cost) = (o.kind, o.charged, o.cost);
        let (next, prev) = (o.next_charged.take(), o.prev_charged.take());
        match prev {
            Some(prev) => self.object_mut(prev).next_charged = next,
            None => self.table_mut(payer).first_charged = next,
        }
        if let Some(next) = next {
            self.object_mut(next).prev_charged = prev;
        }
        self.table_mut(payer).used -= cost;
        watcher.ended(kind, payload);
        true
    }
}
