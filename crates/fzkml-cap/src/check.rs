//! ADR 0007's invariants, checked over the whole state. For tests, on the
//! host and in the kernel.

use fzkml_abi::ObjectType;

use crate::{Caps, KERNEL, Place, has_window};

impl<T> Caps<T> {
    /// Check I1 to I3, I7, I8 and I10, and that every link has its
    /// counterpart.
    ///
    /// # Panics
    ///
    /// If one does not hold.
    pub fn assert_invariants(&self) {
        for (index, e) in self.entries.iter().enumerate() {
            let index = index as u32;
            let Some(o) = &e.object else { continue };
            assert!(!o.dying && o.payload.is_some(), "half destroyed");
            if index != KERNEL.index {
                // I7: it has its original and its charged process.
                let at = o.original.expect("no original");
                let h = self.held(at);
                assert!(h.parent.is_none() && h.cap.object == self.id(index));
                assert!(self.table(o.charged).live, "charged to a dead process");
            }
            assert_eq!(o.kind == ObjectType::Process, o.table.is_some());
            let Some(t) = &o.table else { continue };

            // I8: what is charged adds up, and is within the quota.
            assert!(t.used <= t.quota, "over quota");
            let (mut sum, mut at, mut prev) = (0, t.first_charged, None);
            while let Some(c) = at {
                let c_object = self.object(c);
                assert_eq!((c_object.charged, c_object.prev_charged), (index, prev));
                sum += c_object.cost;
                prev = at;
                at = c_object.next_charged;
            }
            assert!(sum <= t.used);

            assert!(t.slots[0].is_none(), "slot 0 is filled");
            for (slot, h) in t.slots.iter().enumerate() {
                let Some(h) = h else { continue };
                let here = Place {
                    process: index,
                    slot: slot as u32,
                };
                // I7: no capability outlives its object.
                assert!(self.exists(h.cap.object), "a dangling capability");
                assert_eq!(self.object(h.cap.object.index).kind, h.cap.kind);
                assert_eq!(h.cap.rights & !h.cap.kind.defined_rights(), 0);
                assert!(!has_window(h.cap.kind) || h.cap.window.1 > 0);
                match h.parent {
                    // I10: the one original is where its object says.
                    None => {
                        assert_eq!(self.object(h.cap.object.index).original, Some(here));
                        assert!(h.next.is_none() && h.prev.is_none());
                    }
                    Some(p) => {
                        let p = &self.held(p).cap;
                        assert_eq!(p.object, h.cap.object);
                        // I1, I2, I3.
                        assert_eq!(h.cap.rights & !p.rights, 0, "more rights");
                        assert!(p.badge == 0 || p.badge == h.cap.badge, "re-badged");
                        assert!(h.cap.window.0 >= p.window.0);
                        assert!(h.cap.window.0 + h.cap.window.1 <= p.window.0 + p.window.1);
                    }
                }
                let (mut child, mut prev) = (h.first_child, None);
                while let Some(c) = child {
                    let c_held = self.held(c);
                    assert_eq!((c_held.parent, c_held.prev), (Some(here), prev));
                    prev = child;
                    child = c_held.next;
                }
                match h.prev {
                    Some(p) => assert_eq!(self.held(p).next, Some(here)),
                    None => {
                        if let Some(p) = h.parent {
                            assert_eq!(self.held(p).first_child, Some(here));
                        }
                    }
                }
            }
        }
        for &f in &self.free {
            assert!(self.entries[f as usize].object.is_none(), "free but used");
        }
        assert!(self.free.capacity() >= self.entries.len() - 1);
    }

    /// Call `f` with every process, slot and capability, the hidden slots
    /// included, and the slot of its parent.
    #[allow(clippy::type_complexity)]
    pub fn for_each(
        &self,
        f: &mut dyn FnMut((crate::ObjId, u32), crate::Capability, Option<(crate::ObjId, u32)>),
    ) {
        for (index, e) in self.entries.iter().enumerate() {
            let Some(t) = e.object.as_ref().and_then(|o| o.table.as_ref()) else {
                continue;
            };
            for (slot, h) in t.slots.iter().enumerate() {
                if let Some(h) = h {
                    f(
                        (self.id(index as u32), slot as u32),
                        h.cap,
                        h.parent.map(|p| (self.id(p.process), p.slot)),
                    );
                }
            }
        }
    }
}
