//! The records against a model: which page of which address space was mapped
//! through which capability.

use std::collections::BTreeMap;

use fzkml_maps::{Maps, Pages, SpaceId};

fn pages(first: u64, count: u64) -> Pages {
    Pages { first, count }
}

fn add(m: &mut Maps<u32>, id: SpaceId, p: Pages, serial: u64) {
    if m.needs_record(id) {
        assert!(m.grow(id));
    }
    m.add(id, p, serial);
}

fn runs(m: &Maps<u32>, id: SpaceId) -> Vec<(u64, u64, u64)> {
    m.assert_invariants();
    let mut v: Vec<_> = m.mapped(id).map(|(p, s)| (p.first, p.count, s)).collect();
    v.sort_unstable();
    v
}

#[test]
fn deleting_a_capability_unmaps_everywhere() {
    let mut m = Maps::new();
    let (a, b) = (m.create(10).unwrap(), m.create(20).unwrap());
    add(&mut m, a, pages(1, 4), 7);
    add(&mut m, a, pages(9, 1), 7);
    // In the same bucket.
    add(&mut m, a, pages(5, 4), 7 + 256);
    add(&mut m, b, pages(1, 4), 7);
    let mut gone = Vec::new();
    m.deleted(7, &mut |s, p| gone.push((*s, p.first, p.count)));
    gone.sort_unstable();
    assert_eq!(gone, [(10, 1, 4), (10, 9, 1), (20, 1, 4)]);
    assert_eq!(runs(&m, a), [(5, 4, 263)]);
    assert_eq!(runs(&m, b), []);
    m.deleted(7, &mut |_, _| panic!("nothing is left"));
}

#[test]
fn a_run_is_cut_from_either_side_and_in_the_middle() {
    let mut m = Maps::new();
    let a = m.create(0).unwrap();
    add(&mut m, a, pages(10, 10), 1);
    assert!(!m.splits(a, pages(5, 7)) && !m.splits(a, pages(18, 2)));
    m.remove(a, pages(5, 7));
    m.remove(a, pages(18, 9));
    assert_eq!(runs(&m, a), [(12, 6, 1)]);
    assert!(m.splits(a, pages(14, 1)) && m.needs_record(a));
    assert!(m.grow(a));
    m.remove(a, pages(14, 1));
    assert_eq!(runs(&m, a), [(12, 2, 1), (15, 3, 1)]);
    // Both halves still go with the capability.
    let mut gone = 0;
    m.deleted(1, &mut |_, p| gone += p.count);
    assert_eq!(gone, 5);
    // Their records serve again.
    assert!(!m.needs_record(a));
}

#[test]
fn a_destroyed_space_gives_its_records_back() {
    let mut m = Maps::new();
    let a = m.create(1).unwrap();
    for i in 0..5 {
        add(&mut m, a, pages(i * 2, 1), i);
    }
    let mut gone = 0;
    assert_eq!(m.destroy(a, &mut |_, p| gone += p.count), 1);
    assert_eq!(gone, 5);
    m.assert_invariants();
    let b = m.create(2).unwrap();
    assert!(m.needs_record(b));
    add(&mut m, b, pages(0, 1), 3);
    assert_eq!(runs(&m, b), [(0, 1, 3)]);
}

/// xorshift64*
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) % n
    }
}

#[test]
fn random_operations_agree_with_the_model() {
    let cases = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(if cfg!(miri) { 3 } else { 500 });
    for case in 1..=cases {
        let mut rng = Rng(case);
        let mut m = Maps::new();
        let mut ids: Vec<_> = (0..3_u32).map(|n| m.create(n).unwrap()).collect();
        let mut model: BTreeMap<(u32, u64), u64> = BTreeMap::new();
        for _ in 0..200 {
            let n = rng.below(3) as u32;
            let id = ids[n as usize];
            let p = pages(rng.below(40), 1 + rng.below(12));
            let range = (n, p.first)..(n, p.first + p.count);
            // Two in one bucket, and one in another.
            let serial = [1, 257, 2][rng.below(3) as usize];
            match rng.below(10) {
                0..=4 => {
                    if model.range(range).next().is_none() {
                        add(&mut m, id, p, serial);
                        model.extend((p.first..p.first + p.count).map(|v| ((n, v), serial)));
                    }
                }
                5..=7 => {
                    if m.splits(id, p) && m.needs_record(id) {
                        assert!(m.grow(id));
                    }
                    m.remove(id, p);
                    model.retain(|k, _| !range.contains(k));
                }
                8 => {
                    m.deleted(serial, &mut |s, p| {
                        for v in p.first..p.first + p.count {
                            assert_eq!(model.remove(&(*s, v)), Some(serial));
                        }
                    });
                    assert!(model.values().all(|s| *s != serial));
                }
                _ => {
                    m.destroy(id, &mut |s, p| {
                        for v in p.first..p.first + p.count {
                            assert!(model.remove(&(*s, v)).is_some());
                        }
                    });
                    assert!(model.keys().all(|(s, _)| *s != n));
                    ids[n as usize] = m.create(n).unwrap();
                }
            }
            m.assert_invariants();
            let mut held = BTreeMap::new();
            for (n, id) in ids.iter().enumerate() {
                for (p, serial) in m.mapped(*id) {
                    held.extend((p.first..p.first + p.count).map(|v| ((n as u32, v), serial)));
                }
            }
            assert_eq!(held, model);
        }
    }
}
