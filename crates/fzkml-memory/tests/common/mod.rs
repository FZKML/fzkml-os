//! Shared test helpers: a seeded generator, random memory maps, and an
//! allocator snapshot for state comparisons.
#![allow(dead_code, unreachable_pub)]

use fzkml_boot_info::{MemoryKind, MemoryMapEntry, PAGE_SIZE};
use fzkml_memory::{FrameAllocator, Region, Stats};

/// SplitMix64: small, seedable, and good enough to drive test cases.
#[derive(Debug, Clone)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n`; `n` > 0.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// True with probability `percent`/100.
    pub fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    /// A length of 1 to `max` pages, in bytes, skewed towards short ones.
    pub fn pages(&mut self, max: u64) -> u64 {
        let bits = 64 - max.leading_zeros() as u64;
        let cap = (1u64 << self.below(bits + 1)).min(max).max(1);
        (1 + self.below(cap)) * PAGE_SIZE
    }

    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i as u64 + 1) as usize;
            v.swap(i, j);
        }
    }
}

/// Number of cases: `FZKML_PROPTEST_CASES`, or `default`.
pub fn cases(default: u64) -> u64 {
    std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

const KINDS: [MemoryKind; 12] = MemoryKind::ALL;

/// A random canonical memory map (ADR 0003): sorted, disjoint, adjacent
/// entries of different kinds, at least one `Usable`. It starts in the
/// first 2 MiB so the 1 MiB exclusion matters, and spans at most a few GiB.
pub fn random_map(rng: &mut Rng) -> Vec<MemoryMapEntry> {
    let n = 1 + rng.below(40) as usize;
    let mut map: Vec<MemoryMapEntry> = Vec::with_capacity(n + 1);
    let mut at = rng.below(512) * PAGE_SIZE;
    for _ in 0..n {
        if rng.chance(40) {
            at += rng.pages(4096);
        }
        let kind = if rng.chance(50) {
            MemoryKind::Usable
        } else {
            KINDS[rng.below(12) as usize]
        };
        let max = if rng.chance(10) { 1 << 17 } else { 4096 };
        let len = rng.pages(max);
        match map.last_mut() {
            Some(last) if last.memory_kind() == Some(kind) && last.end() == u128::from(at) => {
                last.length.set(last.length.get() + len);
            }
            _ => map.push(MemoryMapEntry::new(at, len, kind)),
        }
        at += len;
    }
    if !map
        .iter()
        .any(|e| e.memory_kind() == Some(MemoryKind::Usable))
    {
        map.push(MemoryMapEntry::new(
            at + PAGE_SIZE,
            rng.pages(4096),
            MemoryKind::Usable,
        ));
    }
    map
}

/// Bitmap storage for an allocator over `span`.
pub fn storage_for(span: Region) -> Vec<u64> {
    vec![u64::MAX; FrameAllocator::storage_words(span)]
}

/// Everything observable about an allocator's free memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub stats: Stats,
    pub counts: [u64; fzkml_memory::ORDERS],
    pub blocks: Vec<(u64, u8)>,
}

pub fn snapshot(a: &FrameAllocator<'_>) -> Snapshot {
    Snapshot {
        stats: a.stats(),
        counts: a.free_block_counts(),
        blocks: a.free_blocks().collect(),
    }
}

/// Whether `start..end` lies inside one of `regions`.
pub fn inside(regions: &[Region], start: u64, end: u64) -> bool {
    regions.iter().any(|r| r.start() <= start && end <= r.end())
}
