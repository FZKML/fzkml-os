//! The rules, with a vault that writes down what it is asked and has no
//! cryptography.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use fzkml_custody::{Custody, MAX_BODY, Public, ROTATION, Refusal, Role, Signature, Vault};

/// What is on the disk, by number, and what was signed.
#[derive(Default)]
struct Disk {
    made: u8,
    keys: BTreeMap<u8, usize>,
    signed: Vec<(u8, String)>,
    broken: bool,
}

type Shared = Rc<RefCell<Disk>>;

/// Erased when dropped, unless the machine stopped.
struct Secret(u8, Shared, bool);

impl Drop for Secret {
    fn drop(&mut self) {
        if !self.2 {
            self.1.borrow_mut().keys.remove(&self.0);
        }
    }
}

struct Stand(Shared);

fn public(n: u8) -> Public {
    [n; 32]
}

impl Vault for Stand {
    type Secret = Secret;
    fn make(&mut self, role: Role) -> Option<(Secret, Public)> {
        let mut d = self.0.borrow_mut();
        if d.broken {
            return None;
        }
        d.made += 1;
        let n = d.made;
        let place = Role::ALL.iter().position(|r| *r == role).unwrap();
        d.keys.insert(n, place);
        Some((Secret(n, self.0.clone(), false), public(n)))
    }
    fn sign(&mut self, with: &Secret, domain: &str, body: &[u8]) -> Option<Signature> {
        let mut d = self.0.borrow_mut();
        assert!(d.keys.contains_key(&with.0), "an erased key signs");
        if d.broken {
            return None;
        }
        d.signed.push((with.0, domain.to_string()));
        let mut s = [with.0; 64];
        s[1] = body.len() as u8;
        Some(s)
    }
}

fn new() -> (Custody<Stand>, Shared) {
    let disk = Shared::default();
    (Custody::new(Stand(disk.clone())), disk)
}

#[test]
fn a_role_signs_its_own_statements_with_its_own_key() {
    let (mut c, disk) = new();
    for (i, role) in Role::ALL.into_iter().enumerate() {
        assert_eq!(Role::from_badge(i as u64 + 1), Some(role));
        assert_eq!(c.public(role), Err(Refusal::NoKey));
        assert_eq!(c.sign(role, role.domains()[0], b""), Err(Refusal::NoKey));
        assert_eq!(c.create(role), Ok(public(i as u8 + 1)));
        assert_eq!(c.create(role), Err(Refusal::HasKey));
    }
    for nobody in [0, 9, u64::MAX] {
        assert_eq!(Role::from_badge(nobody), None);
    }
    let mut all: Vec<&str> = Role::ALL
        .iter()
        .flat_map(|r| r.domains())
        .copied()
        .collect();
    all.extend([
        "",
        "issuer-credential-v1",
        "role-enrollment-v1",
        "run-hello",
    ]);
    for (i, role) in Role::ALL.into_iter().enumerate() {
        for domain in &all {
            let may = role.domains().contains(domain) && *domain != ROTATION;
            let want = if may {
                Ok(i as u8 + 1)
            } else {
                Err(Refusal::NotItsStatement)
            };
            assert_eq!(
                c.sign(role, domain, b"x").map(|s| s[0]),
                want,
                "{role:?} {domain}"
            );
        }
    }
    let hello = |c: &mut Custody<Stand>, n| c.sign(Role::Coordinator, "run-hello-v1", &vec![0; n]);
    assert!(hello(&mut c, MAX_BODY).is_ok());
    assert_eq!(hello(&mut c, MAX_BODY + 1), Err(Refusal::TooLong));
    disk.borrow_mut().broken = true;
    assert_eq!(hello(&mut c, 1), Err(Refusal::Vault));
    assert_eq!(new().0.public(Role::Recipient(4)), Err(Refusal::NoKey));
}

#[test]
fn without_randomness_there_is_no_key() {
    let (mut c, disk) = new();
    disk.borrow_mut().broken = true;
    assert_eq!(c.create(Role::Authority), Err(Refusal::Vault));
    assert_eq!(c.public(Role::Authority), Err(Refusal::NoKey));
    disk.borrow_mut().broken = false;
    let one = c.create(Role::Authority).unwrap();
    disk.borrow_mut().broken = true;
    assert_eq!(c.prepare(one), Err(Refusal::Vault));
    disk.borrow_mut().broken = false;
    // Nothing was begun.
    assert!(c.sign(Role::Authority, "run-manifest-v1", b"").is_ok());
}

#[test]
fn a_hand_over_is_all_that_is_signed_while_it_lasts() {
    let (mut c, disk) = new();
    let one = c.create(Role::Authority).unwrap();
    c.create(Role::Client(1)).unwrap();
    assert_eq!(c.hand_over(b"r"), Err(Refusal::NothingPrepared));
    assert_eq!(c.prepare(public(9)), Err(Refusal::NotCurrent));
    let two = c.prepare(one).unwrap();
    assert_ne!(one, two);
    // A lost answer: the same key again, not a third.
    assert_eq!(c.prepare(one), Ok(two));
    let manifest = |c: &mut Custody<Stand>| c.sign(Role::Authority, "run-manifest-v1", b"");
    assert_eq!(manifest(&mut c), Err(Refusal::Unsettled));
    assert!(c.sign(Role::Client(1), "run-hello-v1", b"").is_ok());
    let [old, new] = c.hand_over(b"r").unwrap();
    assert_eq!((old[0], new[0]), (one[0], two[0]));
    // The ledger names neither: it is another ledger. Nothing is lost.
    assert_eq!(c.settle(public(9)), Err(Refusal::UnknownKey));
    assert_eq!(disk.borrow().keys.len(), 3);
    assert_eq!(manifest(&mut c), Err(Refusal::Unsettled));
    c.settle(two).unwrap();
    assert_eq!(manifest(&mut c).unwrap()[0], two[0]);
    assert!(
        !disk.borrow().keys.contains_key(&one[0]),
        "the old key is still there"
    );
    // Said again, by a caller that did not hear.
    assert_eq!(c.settle(two), Ok(()));
    assert_eq!(c.prepare(one), Err(Refusal::NotCurrent));
}

/// Rotate, with a stop after each step, and start again from what is stored.
#[test]
fn a_crash_leaves_one_key_which_is_the_ledgers() {
    for stop in 0..=4 {
        let (mut c, disk) = new();
        let one = c.create(Role::Authority).unwrap();
        let mut ledger = one;
        let mut two = one;
        for step in 0..stop {
            match step {
                0 => two = c.prepare(one).unwrap(),
                1 => drop(c.hand_over(b"r").unwrap()),
                2 => ledger = two,
                _ => c.settle(ledger).unwrap(),
            }
        }
        // The machine stops: nothing in memory is erased from the disk.
        std::mem::forget(c);
        let stored: Vec<u8> = disk.borrow().keys.keys().copied().collect();
        // In whichever order they are found.
        for reverse in [false, true] {
            let copy = Shared::default();
            copy.borrow_mut().keys = disk.borrow().keys.clone();
            copy.borrow_mut().made = 10;
            let mut c = Custody::new(Stand(copy.clone()));
            let mut found = stored.clone();
            if reverse {
                found.reverse();
            }
            for &n in &found {
                let key = Secret(n, copy.clone(), false);
                c.restore(Role::Authority, key, public(n)).unwrap();
            }
            let early = c.sign(Role::Authority, "run-manifest-v1", b"");
            assert_eq!(early, Err(Refusal::Unsettled));
            c.settle(ledger).unwrap();
            assert_eq!(c.public(Role::Authority), Ok(ledger), "stop {stop}");
            let signed = c.sign(Role::Authority, "run-manifest-v1", b"").unwrap();
            assert_eq!(signed[0], ledger[0]);
            assert_eq!(
                copy.borrow().keys.keys().copied().collect::<Vec<_>>(),
                [ledger[0]]
            );
            // And it can go on.
            assert!(c.prepare(ledger).is_ok());
        }
    }
}

#[test]
fn what_was_stored_is_put_back_once() {
    let (mut c, disk) = new();
    let key = |n| {
        disk.borrow_mut().keys.insert(n, 0);
        Secret(n, disk.clone(), true)
    };
    let client = Role::Client(2);
    assert_eq!(c.restore(client, key(1), public(1)), Ok(()));
    assert_eq!(c.restore(client, key(2), public(2)), Err(Refusal::HasKey));
    assert_eq!(c.public(client), Ok(public(1)));
    for (n, want) in [(3, Ok(())), (4, Ok(())), (5, Err(Refusal::HasKey))] {
        assert_eq!(c.restore(Role::Authority, key(n), public(n)), want);
    }
    assert_eq!(
        c.restore(Role::Client(9), key(6), public(6)),
        Err(Refusal::NoKey)
    );
}
