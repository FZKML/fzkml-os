//! The heap's books against a model that only knows which blocks are in use.
use fzkml_runtime::buddy::{BLOCK, BadFree, Buddy, MAX_BLOCKS, Node, ORDERS};

/// A small generator, so that a failure repeats.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

#[test]
fn orders() {
    for (size, align, order) in [
        (0, 1, Some(0)),
        (1, 1, Some(0)),
        (BLOCK, 8, Some(0)),
        (BLOCK + 1, 8, Some(1)),
        (1, 4096, Some(6)),
        (3 * BLOCK, 1, Some(2)),
        (BLOCK << (ORDERS - 1), 1, Some(ORDERS - 1)),
        ((BLOCK << (ORDERS - 1)) + 1, 1, None),
        (usize::MAX, 1, None),
    ] {
        assert_eq!(Buddy::order(size, align), order, "{size} at {align}");
    }
    const { assert!(MAX_BLOCKS < 1 << 24) };
}

/// Whatever happens, pieces are aligned, inside, and never overlap; a refusal
/// is honest; and in the end everything joins again.
#[test]
fn random_use() {
    for (seed, blocks) in [
        (1, 1),
        (2, 2),
        (3, 7),
        (4, 64),
        (5, 100),
        (6, 1000),
        (7, 4096),
    ] {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15u64.wrapping_mul(seed));
        let mut table = vec![Node::EMPTY; blocks];
        let mut buddy = Buddy::new();
        let mut in_use = vec![false; blocks];
        let mut held: Vec<(usize, usize)> = Vec::new();
        let (mut refused, mut peak) = (0, 0);
        for _ in 0..20_000 {
            if rng.below(5) < 3 || held.is_empty() {
                let order = rng.below(6);
                let free_piece = (0..blocks >> order)
                    .any(|i| !in_use[i << order..(i + 1) << order].contains(&true));
                match buddy.alloc(&mut table, order) {
                    Some(at) => {
                        assert!(at.is_multiple_of(1 << order));
                        let piece = &mut in_use[at..at + (1 << order)];
                        assert!(!piece.contains(&true), "overlap");
                        piece.fill(true);
                        held.push((at, order));
                    }
                    None => {
                        assert!(!free_piece, "refused order {order} with room");
                        refused += 1;
                    }
                }
            } else {
                let (at, order) = held.swap_remove(rng.below(held.len()));
                assert_eq!(buddy.free(&mut table, at, order + 1), Err(BadFree));
                assert_eq!(buddy.free(&mut table, at, order), Ok(()));
                assert_eq!(buddy.free(&mut table, at, order), Err(BadFree));
                in_use[at..at + (1 << order)].fill(false);
            }
            let used = in_use.iter().filter(|&&b| b).count();
            peak = peak.max(used);
            assert_eq!(buddy.usage(), (used, peak));
        }
        assert!(refused > 0, "never full with {blocks} blocks");
        for (at, order) in held {
            buddy.free(&mut table, at, order).unwrap();
        }
        // The largest piece there can be is there again.
        let largest = blocks.ilog2() as usize;
        assert_eq!(buddy.alloc(&mut table, largest), Some(0));
    }
}

#[test]
fn bad_frees() {
    let mut table = [Node::EMPTY; 8];
    let mut buddy = Buddy::new();
    assert_eq!(buddy.free(&mut table, 0, 0), Err(BadFree), "never used");
    let at = buddy.alloc(&mut table, 1).unwrap();
    assert_eq!(buddy.free(&mut table, at + 1, 0), Err(BadFree), "inside");
    assert_eq!(buddy.free(&mut table, 8, 0), Err(BadFree), "outside");
    assert_eq!(buddy.free(&mut table, usize::MAX, 0), Err(BadFree));
    assert_eq!(buddy.free(&mut table, at, 1), Ok(()));
}
