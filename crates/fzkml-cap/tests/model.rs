//! KOS-305: ADR 0007's operations against its failure tables, and its
//! invariants under random operations.

use std::collections::{BTreeMap, BTreeSet};

use fzkml_abi::{Error, ObjectType, Right};
use fzkml_cap::{
    Capability, Caps, KERNEL, NewProcess, ObjId, PAGE, Refine, Watcher, cost, table_cost,
};

type Space = Caps<u32>;
type Place = (ObjId, u32);
/// Every capability, and where its parent is.
type View = BTreeMap<Place, (Capability, Option<Place>)>;

const COPY: u32 = Right::Copy.bit();
const SEND: u32 = Right::Send.bit();
const ALL_PROCESS: u32 = ObjectType::Process.defined_rights();

fn view(c: &Space) -> View {
    let mut v = View::new();
    c.for_each(&mut |at, cap, parent| {
        assert!(v.insert(at, (cap, parent)).is_none());
    });
    v
}

/// The kernel and one process of 16 slots, with its own `Process` capability
/// in slot 1 and an endpoint in slot 2.
fn start(quota: u64) -> (Space, ObjId) {
    let mut c = Caps::new(0, 16, 1 << 40).unwrap();
    let new = NewProcess { quota, slots: 16 };
    let init = c.create_boot_process(1, 2, new, 1, 2).unwrap();
    c.grant(1, (init, 1), ALL_PROCESS).unwrap();
    c.create(init, 1, ObjectType::Endpoint, 2, 0, 3).unwrap();
    c.assert_invariants();
    (c, init)
}

/// A child of `p` with its capabilities in `to` and `to + 1`.
fn child(c: &mut Space, p: ObjId, to: u32, quota: u64) -> ObjId {
    let new = NewProcess { quota, slots: 8 };
    c.create_process(p, 1, 2, to, to + 1, new, 10, 11).unwrap()
}

/// `op` fails with `e` and changes nothing (I6).
#[track_caller]
fn fails<R: std::fmt::Debug>(
    c: &mut Space,
    e: Error,
    op: impl FnOnce(&mut Space) -> Result<R, Error>,
) {
    let before = c.clone();
    assert_eq!(op(c).unwrap_err(), e);
    assert!(*c == before, "a failed operation changed something");
}

fn nothing_ends(_: ObjectType, payload: u32) {
    panic!("object {payload} ended");
}

/// Copy and mint never add a right: every type, every subset of its rights
/// that a source could have, and every mask of the nine defined bits, with and
/// without an undefined one. Exhaustive, so this is a proof for one step, and
/// by induction for any number of them.
#[test]
fn rights_never_increase_exhaustively() {
    for &kind in ObjectType::ALL {
        for held in 0..512 {
            if held & !kind.defined_rights() != 0 {
                continue;
            }
            let source = Capability {
                object: KERNEL,
                kind,
                rights: held,
                badge: 0,
                window: (0, 0),
            };
            for asked in (0..512).chain((9..32).map(|b| 1 << b)) {
                let got = source.derive(asked, Refine::Nothing);
                let want = if held & COPY == 0 {
                    Err(Error::InsufficientRights)
                } else if asked & !kind.defined_rights() != 0 {
                    Err(Error::UndefinedRights)
                } else if asked & !held != 0 {
                    Err(Error::RightsNotSubset)
                } else {
                    Ok(asked)
                };
                assert_eq!(got.map(|c| c.rights), want);
                if let Ok(c) = got {
                    assert_eq!(c.rights & !held, 0);
                }
            }
        }
    }
}

#[test]
fn copy_mint_and_move_failures_in_order() {
    let (mut c, p) = start(1 << 30);
    let q = child(&mut c, p, 3, 1 << 20);
    c.copy(p, 2, 0, 5, SEND, Refine::Nothing).unwrap(); // no COPY
    c.copy(p, 2, 0, 6, SEND | COPY, Refine::Badge(7)).unwrap();
    c.create(p, 1, ObjectType::MemoryRegion, 7, 10, 4).unwrap();
    c.copy(p, 3, 0, 8, COPY, Refine::Nothing).unwrap(); // a process without CONTROL
    let r = Refine::Nothing;
    let everything = u32::MAX;

    // Each fails for its own reason although later rows apply too.
    for slot in [16, 17, u32::MAX] {
        fails(&mut c, Error::InvalidSlot, |c| {
            c.copy(p, slot, 99, 0, everything, r)
        });
        fails(&mut c, Error::InvalidSlot, |c| c.move_to(p, slot, 99, 0));
    }
    for slot in [0, 15] {
        fails(&mut c, Error::EmptySlot, |c| {
            c.copy(p, slot, 99, 0, everything, r)
        });
        fails(&mut c, Error::EmptySlot, |c| c.move_to(p, slot, 99, 0));
    }
    fails(&mut c, Error::InsufficientRights, |c| {
        c.copy(p, 5, 99, 0, everything, r)
    });
    fails(&mut c, Error::UndefinedRights, |c| {
        c.copy(p, 6, 99, 0, everything, r)
    });
    fails(&mut c, Error::RightsNotSubset, |c| {
        c.copy(p, 6, 99, 0, SEND | Right::Grant.bit(), Refine::Badge(0))
    });
    let mint = |c: &mut Space, slot, refine| c.copy(p, slot, 99, 0, COPY, refine);
    fails(&mut c, Error::InvalidArgument, |c| {
        mint(c, 6, Refine::Badge(0))
    });
    fails(&mut c, Error::InvalidArgument, |c| {
        mint(c, 7, Refine::Badge(1))
    });
    fails(&mut c, Error::InvalidArgument, |c| {
        mint(c, 2, Refine::Window(0, 1))
    });
    fails(&mut c, Error::BadgeAlreadySet, |c| {
        mint(c, 6, Refine::Badge(7))
    });
    for (o, l) in [
        (0, 0),
        (0, 11),
        (10, 1),
        (9, 2),
        (u64::MAX, 2),
        (1, u64::MAX),
    ] {
        fails(&mut c, Error::WindowNotSubset, |c| {
            mint(c, 7, Refine::Window(o, l))
        });
    }
    // Placement.
    for (target, e) in [
        (99, Error::InvalidSlot),
        (15, Error::EmptySlot),
        (2, Error::WrongType),
        (8, Error::InsufficientRights),
    ] {
        fails(&mut c, e, |c| c.copy(p, 2, target, 0, SEND, r));
        fails(&mut c, e, |c| c.move_to(p, 2, target, 0));
    }
    // Destination, in the target's own size.
    for (target, to, e) in [
        (0, 0, Error::InvalidSlot),
        (0, 16, Error::InvalidSlot),
        (0, 6, Error::SlotOccupied),
        (3, 0, Error::InvalidSlot),
        (3, 8, Error::InvalidSlot),
    ] {
        fails(&mut c, e, |c| c.copy(p, 2, target, to, SEND, r));
        fails(&mut c, e, |c| c.move_to(p, 2, target, to));
    }
    fails(&mut c, Error::SlotOccupied, |c| c.move_to(p, 2, 0, 2));
    c.exit(q, &mut |_, _| {});
    fails(&mut c, Error::InvalidArgument, |c| {
        c.copy(p, 2, 3, 1, SEND, r)
    });
    c.assert_invariants();
}

#[test]
fn create_failures_in_order() {
    use ObjectType::{AddressSpace, Endpoint, Irq, MemoryRegion, Process, Thread};
    let (mut c, p) = start(1 << 20);
    c.copy(p, 1, 0, 5, COPY, Refine::Nothing).unwrap(); // no CREATE
    c.copy(p, 2, 0, 6, COPY, Refine::Nothing).unwrap(); // no SEND
    c.copy(p, 2, 0, 7, SEND, Refine::Nothing).unwrap(); // no COPY
    let huge = 1 << 40;
    for (payer, kind, to, pages, e) in [
        (99, Irq, 0, 0, Error::InvalidSlot),
        (15, Irq, 0, 0, Error::EmptySlot),
        (2, Irq, 0, 0, Error::WrongType),
        (5, Irq, 0, 0, Error::InsufficientRights),
        (1, Irq, 0, 0, Error::InvalidArgument),
        (1, Process, 0, 0, Error::InvalidArgument),
        (1, AddressSpace, 0, 0, Error::InvalidArgument),
        (1, MemoryRegion, 0, 0, Error::InvalidArgument),
        (1, Endpoint, 0, 1, Error::InvalidArgument),
        (1, MemoryRegion, 0, huge, Error::InvalidSlot),
        (1, MemoryRegion, 16, huge, Error::InvalidSlot),
        (1, MemoryRegion, 2, huge, Error::SlotOccupied),
        (1, MemoryRegion, 8, huge, Error::QuotaExceeded),
        (1, MemoryRegion, 8, u64::MAX, Error::QuotaExceeded),
    ] {
        fails(&mut c, e, |c| c.create(p, payer, kind, to, pages, 0));
    }
    let new = |quota, slots| NewProcess { quota, slots };
    for (payer, fault, to, space, n, e) in [
        (99, 99, 0, 0, new(huge, 0), Error::InvalidSlot),
        (15, 99, 0, 0, new(huge, 0), Error::EmptySlot),
        (2, 99, 0, 0, new(huge, 0), Error::WrongType),
        (5, 99, 0, 0, new(huge, 0), Error::InsufficientRights),
        (1, 99, 0, 0, new(huge, 0), Error::InvalidArgument),
        (1, 99, 0, 0, new(huge, 4097), Error::InvalidArgument),
        (1, 99, 0, 0, new(huge, 8), Error::InvalidSlot),
        (1, 15, 0, 0, new(huge, 8), Error::EmptySlot),
        (1, 1, 0, 0, new(huge, 8), Error::WrongType),
        (1, 6, 0, 0, new(huge, 8), Error::InsufficientRights),
        (1, 7, 0, 0, new(huge, 8), Error::InsufficientRights),
        (1, 2, 0, 9, new(huge, 8), Error::InvalidSlot),
        (1, 2, 8, 2, new(huge, 8), Error::SlotOccupied),
        (1, 2, 8, 8, new(huge, 8), Error::SlotOccupied),
        (1, 2, 8, 9, new(huge, 8), Error::QuotaExceeded),
        (1, 2, 8, 9, new(u64::MAX, 8), Error::QuotaExceeded),
        // Not even its own table.
        (1, 2, 8, 9, new(table_cost(8), 8), Error::QuotaExceeded),
    ] {
        fails(&mut c, e, |c| {
            c.create_process(p, payer, fault, to, space, n, 0, 0)
        });
    }
    // Exactly what is left is enough.
    let (quota, used) = c.quota(p).unwrap();
    let left = quota - used - cost(Thread, 0).unwrap();
    c.create(p, 1, Thread, 8, 0, 0).unwrap();
    let region = cost(MemoryRegion, 1).unwrap() - PAGE;
    let pages = (left - region) / PAGE;
    fails(&mut c, Error::QuotaExceeded, |c| {
        c.create(p, 1, MemoryRegion, 9, pages + 1, 0)
    });
    c.create(p, 1, MemoryRegion, 9, pages, 0).unwrap();
    c.assert_invariants();
}

#[test]
fn delete_and_revoke_failures() {
    let (mut c, p) = start(1 << 20);
    for (slot, e) in [
        (0, Error::EmptySlot),
        (15, Error::EmptySlot),
        (16, Error::InvalidSlot),
        (u32::MAX, Error::InvalidSlot),
    ] {
        fails(&mut c, e, |c| c.delete(p, slot, &mut nothing_ends));
        fails(&mut c, e, |c| c.revoke(p, slot, &mut |_, _| {}));
        fails(&mut c, e, |c| c.identify(p, slot));
        fails(&mut c, e, |c| {
            c.lookup(p, slot, ObjectType::Endpoint, Right::Send)
        });
    }
    fails(&mut c, Error::WrongType, |c| {
        c.lookup(p, 1, ObjectType::Endpoint, Right::Send)
    });
    fails(&mut c, Error::InsufficientRights, |c| {
        c.lookup(p, 2, ObjectType::Endpoint, Right::Control)
    });
}

/// A new process holds what was placed in its table and nothing else (I9),
/// and loses it when the giver revokes (I4).
#[test]
fn a_child_holds_what_it_was_given_until_revoked() {
    let (mut c, p) = start(1 << 30);
    let q = child(&mut c, p, 3, 1 << 20);
    for slot in 0..8 {
        assert_eq!(c.identify(q, slot), Err(Error::EmptySlot));
    }
    c.copy(p, 2, 3, 5, SEND | COPY, Refine::Badge(42)).unwrap();
    let (cap, original) = c.identify(q, 5).unwrap();
    assert_eq!((cap.rights, cap.badge, original), (SEND | COPY, 42, false));
    c.copy(q, 5, 0, 6, SEND, Refine::Nothing).unwrap();
    c.move_to(q, 6, 0, 7).unwrap();
    assert_eq!(c.identify(q, 7).unwrap().0.badge, 42);
    // The child revokes its own first, which leaves what it was given.
    c.revoke(q, 5, &mut |_, _| {}).unwrap();
    assert_eq!(c.identify(q, 7), Err(Error::EmptySlot));
    assert!(c.identify(q, 5).is_ok());
    c.revoke(p, 2, &mut |_, _| {}).unwrap();
    assert_eq!(c.identify(q, 5), Err(Error::EmptySlot));
    assert!(c.identify(p, 2).unwrap().1);
    c.assert_invariants();
}

/// Whoever holds the original, an object ends with the process that pays for
/// it, and everything returns to where it was.
#[test]
fn processes_end_with_what_they_pay_for_and_hold() {
    let (mut c, p) = start(1 << 30);
    let before = (c.quota(p), view(&c));
    let q = child(&mut c, p, 3, 1 << 22);
    // The child can create, gets an endpoint, and has a child of its own.
    c.copy(p, 3, 3, 1, ALL_PROCESS, Refine::Nothing).unwrap();
    c.copy(p, 2, 3, 2, SEND | COPY, Refine::Nothing).unwrap();
    let r = child(&mut c, q, 3, 1 << 20);
    // An object the grandchild pays for, held by the first process.
    c.copy(q, 3, 3, 1, ALL_PROCESS, Refine::Nothing).unwrap();
    c.create(r, 1, ObjectType::Notification, 2, 0, 77).unwrap();
    c.copy(p, 1, 3, 5, Right::Control.bit() | COPY, Refine::Nothing)
        .unwrap();
    c.copy(q, 5, 3, 5, Right::Control.bit(), Refine::Nothing)
        .unwrap();
    c.move_to(r, 2, 5, 9).unwrap();
    assert!(c.identify(p, 9).unwrap().1);
    // The grandchild holds the original of its own grandparent's child.
    c.move_to(p, 4, 0, 10).unwrap();
    c.assert_invariants();

    let mut ended = Vec::new();
    c.exit(r, &mut |k, n| ended.push((k, n)));
    c.assert_invariants();
    assert_eq!(c.identify(p, 9), Err(Error::EmptySlot));
    assert!(ended.contains(&(ObjectType::Notification, 77)));
    assert!(c.exists(r) && c.quota(r) == Some((0, 0)));
    c.exit(r, &mut nothing_ends); // again: nothing
    c.delete(p, 3, &mut |_, _| {}).unwrap();
    c.assert_invariants();
    assert!(!c.exists(q) && !c.exists(r));
    assert_eq!((c.quota(p), view(&c)), before);
}

/// A process may hold the original of its own ancestor, or of itself. Ending
/// either ends both, once.
#[test]
fn ancestors_held_by_descendants_end_together() {
    for (who, own) in [(0, false), (1, false), (0, true), (1, true)] {
        let (mut c, p) = start(1 << 30);
        let before = (c.quota(p), view(&c));
        let q = child(&mut c, p, 3, 1 << 22);
        c.copy(p, 3, 3, 1, ALL_PROCESS, Refine::Nothing).unwrap();
        c.copy(p, 2, 3, 2, SEND | COPY, Refine::Nothing).unwrap();
        let r = child(&mut c, q, 3, 1 << 20);
        // Into q, or on into r, its child: the original of q itself.
        c.move_to(p, 3, 0, 9).unwrap();
        c.copy(p, 9, 0, 10, Right::Control.bit(), Refine::Nothing)
            .unwrap();
        c.move_to(p, 9, 10, 6).unwrap();
        if !own {
            c.move_to(q, 6, 3, 6).unwrap();
        }
        c.assert_invariants();
        let mut n = BTreeMap::new();
        let mut count = |k: ObjectType, _| *n.entry(k.code()).or_insert(0) += 1;
        if who == 0 {
            c.exit(q, &mut count);
        } else {
            c.exit(r, &mut count);
        }
        c.assert_invariants();
        if who == 1 && own {
            assert!(c.exists(q) && c.exists(r));
            c.exit(q, &mut count);
            c.assert_invariants();
        }
        assert!(!c.exists(q) && !c.exists(r));
        assert_eq!(n[&ObjectType::Process.code()], 2);
        assert_eq!(n[&ObjectType::AddressSpace.code()], 2);
        assert_eq!((c.quota(p), view(&c)), before);
    }
}

/// Deep chains must not recurse, and a full tree goes in one call.
#[test]
fn long_chains_are_deleted() {
    let n: u32 = if cfg!(miri) { 60 } else { 4096 };
    let mut c = Caps::new(0, 16, 1 << 40).unwrap();
    let new = NewProcess {
        quota: 1 << 30,
        slots: n,
    };
    let p = c.create_boot_process(1, 2, new, 1, 2).unwrap();
    c.grant(1, (p, 1), ALL_PROCESS).unwrap();
    c.create(p, 1, ObjectType::Endpoint, 2, 0, 3).unwrap();
    for i in 3..n {
        c.copy(p, i - 1, 0, i, SEND | COPY, Refine::Nothing)
            .unwrap();
    }
    c.revoke(p, 2, &mut |_, _| {}).unwrap();
    c.assert_invariants();
    assert_eq!(view(&c).keys().filter(|k| k.0 == p).count(), 2);
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) % n
    }
}

/// The descendants of `root`, found by following parents.
fn descendants(v: &View, root: Place) -> BTreeSet<Place> {
    let mut found = BTreeSet::from([root]);
    loop {
        let more: Vec<_> = v
            .iter()
            .filter(|(at, (_, parent))| {
                parent.is_some_and(|p| found.contains(&p)) && !found.contains(at)
            })
            .map(|(at, _)| *at)
            .collect();
        if more.is_empty() {
            found.remove(&root);
            return found;
        }
        found.extend(more);
    }
}

/// Every operation at random, by random processes. After each, the invariants
/// hold, and the state is the one before with exactly the change the ADR
/// describes; if it failed, without any.
#[test]
fn random_operations() {
    let cases: u64 = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(if cfg!(miri) { 2 } else { 300 });
    let mut done = [0_u32; 7];
    let mut most = 0;
    for case in 0..cases {
        let mut rng = Rng(case * 0x9E37_79B9 + 1);
        let (mut c, init) = start(1 << 24);
        let mut processes = vec![init];
        let mut depth = 0;
        for step in 0..if cfg!(miri) { 60 } else { 250 } {
            processes.retain(|p| c.quota(*p).is_some_and(|q| q.0 > 0)); // not the dead
            let me = processes[rng.below(processes.len() as u64) as usize];
            let mut slot = || rng.below(17) as u32;
            let (a, target, b, d) = (slot(), slot(), slot(), slot());
            let (mut a, mut target, mut b, mut d) = (a, target, b, d);
            let op = rng.below(7);
            if rng.below(2) == 0 {
                target = 0;
            }
            // Slots at random rarely fit together, so half the time look for
            // ones that do.
            if rng.below(2) == 0 {
                let find = |kind: ObjectType, right: Right| {
                    (0..16).find(|s| c.lookup(me, *s, kind, right).is_ok())
                };
                let empty: Vec<u32> = (1..16)
                    .filter(|s| c.identify(me, *s) == Err(Error::EmptySlot))
                    .collect();
                if let [first, .., last] = empty[..] {
                    (b, d) = (first, last);
                }
                if op >= 5 {
                    a = find(ObjectType::Process, Right::Create).unwrap_or(a);
                }
                if op == 5 {
                    target = find(ObjectType::Endpoint, Right::Send).unwrap_or(target);
                } else if op == 0 && rng.below(2) == 0 {
                    // The last such process is most likely a child.
                    target = (0..16)
                        .rev()
                        .find(|s| {
                            c.lookup(me, *s, ObjectType::Process, Right::Control)
                                .is_ok()
                        })
                        .unwrap_or(0);
                    b = 1 + rng.below(7) as u32;
                }
            }
            let before = view(&c);
            let old = c.clone();
            let source = c.identify(me, a).ok().map(|s| s.0);
            let mut ended = 0;
            let result = match op {
                0 => {
                    // Mostly a subset of what is there.
                    let have = source.map_or(0, |s| s.rights);
                    let rights = match rng.below(8) {
                        0 => rng.below(1024) as u32,
                        1 => have & rng.below(512) as u32,
                        _ => have,
                    };
                    let refine = match rng.below(4) {
                        0 => Refine::Badge(rng.below(4)),
                        1 => Refine::Window(rng.below(6), rng.below(6)),
                        _ => Refine::Nothing,
                    };
                    let r = c.copy(me, a, target, b, rights, refine);
                    if r.is_ok() {
                        let mut v = view(&c);
                        let new: Vec<_> = v.keys().filter(|k| !before.contains_key(k)).collect();
                        assert_eq!(new.len(), 1);
                        let at = *new[0];
                        let to = if target == 0 {
                            me
                        } else {
                            c.identify(me, target).unwrap().0.object
                        };
                        assert_eq!(at, (to, b));
                        let (cap, parent) = v.remove(&at).unwrap();
                        assert_eq!(parent, Some((me, a)));
                        let from = source.unwrap();
                        assert_eq!((cap.object, cap.rights), (from.object, rights));
                        assert_eq!(cap.rights & !from.rights, 0);
                        assert_eq!(v, before);
                    }
                    r
                }
                1 => {
                    let r = c.move_to(me, a, target, b);
                    if r.is_ok() {
                        let from = (me, a);
                        let t = if target == 0 {
                            me
                        } else {
                            old.identify(me, target).unwrap().0.object
                        };
                        let fix = |p: Place| if p == from { (t, b) } else { p };
                        let want: View = before
                            .iter()
                            .map(|(at, (cap, parent))| (fix(*at), (*cap, parent.map(fix))))
                            .collect();
                        assert_eq!(view(&c), want);
                    }
                    r
                }
                2..=4 if step % 4 != 0 => Err(Error::Cancelled), // rarely enough to grow
                2 => {
                    let r = c.revoke(me, a, &mut |_, _| {});
                    if r.is_ok() {
                        let gone = descendants(&before, (me, a));
                        let mut want = before.clone();
                        want.retain(|at, _| !gone.contains(at));
                        assert_eq!(view(&c), want);
                    }
                    r
                }
                3 => {
                    let r = c.delete(me, a, &mut |_, _| ended += 1);
                    if r.is_ok() {
                        let now = view(&c);
                        assert!(!now.contains_key(&(me, a)));
                        for at in descendants(&before, (me, a)) {
                            assert!(!now.contains_key(&at), "a descendant survived");
                        }
                        // What is left is as it was.
                        assert!(now.iter().all(|(at, x)| before.get(at) == Some(x)));
                        assert_eq!(before[&(me, a)].1.is_none(), ended > 0);
                    }
                    r
                }
                4 if me != init => {
                    c.exit(me, &mut |_, _| ended += 1);
                    let now = view(&c);
                    // At most the dead process's fault endpoint is left there.
                    assert!(now.keys().filter(|k| k.0 == me).count() <= 1);
                    assert!((0..8).all(|s| c.identify(me, s).is_err()));
                    for (at, _) in before.iter().filter(|(at, _)| at.0 == me && at.1 < 8) {
                        for gone in descendants(&before, *at) {
                            // The dead table is short, so its slot 1 is where
                            // the copy of the fault endpoint is now.
                            let fault = gone == (me, 1)
                                && now.get(&gone).is_some_and(|(cap, _)| {
                                    cap.kind == ObjectType::Endpoint && cap.rights == SEND
                                });
                            assert!(fault || !now.contains_key(&gone));
                        }
                    }
                    Ok(())
                }
                5 => {
                    let new = NewProcess {
                        quota: 1 << (13 + rng.below(9)),
                        slots: 8,
                    };
                    let r = c.create_process(me, a, target, b, d, new, 0, 0);
                    if let Ok(p) = r {
                        processes.push(p);
                        depth = depth.max(processes.len());
                        assert_eq!(view(&c).len(), before.len() + 3);
                    }
                    r.map(|_| ())
                }
                4 => Err(Error::Cancelled), // init does not exit
                _ => {
                    let kind = ObjectType::ALL[2 + rng.below(5) as usize];
                    let pages = if kind == ObjectType::MemoryRegion {
                        5
                    } else {
                        0
                    };
                    let r = c.create(me, a, kind, b, pages, 0).map(|_| ());
                    if r.is_ok() {
                        let mut v = view(&c);
                        let (cap, parent) = v.remove(&(me, b)).unwrap();
                        assert_eq!((cap.kind, cap.rights), (kind, kind.defined_rights()));
                        assert_eq!((parent, v), (None, before));
                    }
                    r
                }
            };
            c.assert_invariants();
            match result {
                Ok(()) => done[op as usize] += 1,
                Err(_) => assert!(c == old, "a failed operation changed something"),
            }
        }
        most = most.max(depth);
        // The end of init is the end of everything but the kernel's own.
        c.delete(KERNEL, 1, &mut |_, _| {}).unwrap();
        c.assert_invariants();
        assert!(view(&c).is_empty());
        assert_eq!(c.quota(KERNEL), Some((1 << 40, 0)));
    }
    println!("succeeded, per operation: {done:?}; at most {most} processes");
    if cases >= 100 {
        assert!(done.iter().all(|n| *n > 100), "too few successes: {done:?}");
    }
}

/// What a watcher was told, in order: `Err(serial)` for a capability.
#[derive(Default)]
struct Told(Vec<Result<u32, u64>>);

impl Watcher<u32> for Told {
    fn deleted(&mut self, serial: u64, _: bool) {
        self.0.push(Err(serial));
    }
    fn ended(&mut self, _: ObjectType, payload: u32) {
        self.0.push(Ok(payload));
    }
}

/// Whichever way a region ends, every watched capability to it is reported
/// first. Of an endpoint, only the end is.
#[test]
fn a_region_ends_after_what_was_mapped_through_it() {
    let read = Right::Read.bit();
    for way in 0..3 {
        let (mut c, init) = start(1 << 20);
        let p = child(&mut c, init, 3, 1 << 16);
        c.create(init, 1, ObjectType::MemoryRegion, 5, 2, 7)
            .unwrap();
        c.copy(init, 5, 0, 6, read, Refine::Nothing).unwrap();
        c.copy(init, 5, 3, 1, read, Refine::Nothing).unwrap();
        c.copy(init, 2, 3, 2, SEND, Refine::Nothing).unwrap();
        let serials = [
            c.watch(init, 5).unwrap(),
            c.watch(init, 6).unwrap(),
            c.watch(p, 1).unwrap(),
        ];
        let endpoint = c.watch(p, 2).unwrap();
        let mut told = Told::default();
        match way {
            0 => c.delete(init, 5, &mut told).unwrap(),
            1 => assert!(c.exit(init, &mut told)),
            _ => c.delete(KERNEL, 1, &mut told).unwrap(),
        }
        c.assert_invariants();
        let end = told.0.iter().position(|t| *t == Ok(7)).unwrap();
        for s in serials {
            let at = told.0.iter().position(|t| *t == Err(s));
            assert!(at.is_some_and(|at| at < end), "{way}: {:?}", told.0);
        }
        assert!(!told.0.contains(&Err(endpoint)), "{way}: {:?}", told.0);
    }
}
