//! Property tests for the frame allocator (KOS-203, ADR 0006), over seeded
//! random memory maps and operation sequences. Reproducible: every case
//! derives from `SEED`. Set `FZKML_PROPTEST_CASES` to run more cases.

mod common;

use std::collections::BTreeMap;

use common::*;
use fzkml_boot_info::{MemoryKind, PAGE_SIZE};
use fzkml_memory::*;

const SEED: u64 = 0x4B4F_532D_3230_3321; // "KOS-203!"

/// Live allocations, start → (end, order).
type Live = BTreeMap<u64, (u64, u8)>;

fn overlaps_live(live: &Live, start: u64, end: u64) -> bool {
    live.range(..end)
        .next_back()
        .is_some_and(|(_, &(e, _))| e > start)
}

fn random_order(rng: &mut Rng) -> u8 {
    if rng.chance(70) {
        rng.below(3) as u8
    } else {
        rng.below(u64::from(MAX_ORDER) + 1) as u8
    }
}

/// Run `f` for each case on a fresh allocator built from a random map.
fn each_case(default: u64, mut f: impl FnMut(&mut Rng, &[Region], FrameAllocator<'_>)) {
    let mut rng = Rng(SEED);
    for _ in 0..cases(default) {
        let map = random_map(&mut rng);
        let regions = RegionList::<64>::usable(&map).expect("region list");
        if regions.is_empty() {
            continue; // all usable memory was below 1 MiB
        }
        let span = regions.hull().unwrap();
        let mut storage = storage_for(span);
        let alloc = FrameAllocator::from_regions(regions.as_slice(), &mut storage).expect("build");
        f(&mut rng, regions.as_slice(), alloc);
    }
}

/// Check the allocator's free blocks against the model: disjoint from every
/// live allocation and from each other, inside the regions, and adding up,
/// with the live allocations, to the total.
fn check_consistent(a: &FrameAllocator<'_>, regions: &[Region], live: &Live) {
    let mut free: Vec<(u64, u64)> = a
        .free_blocks()
        .map(|(p, o)| (p, p + block_bytes(o)))
        .collect();
    free.sort_unstable();
    for w in free.windows(2) {
        assert!(w[0].1 <= w[1].0, "free blocks overlap: {w:x?}");
    }
    let mut free_frames = 0;
    for &(s, e) in &free {
        assert!(
            inside(regions, s, e),
            "free block {s:#x}..{e:#x} outside the regions"
        );
        assert!(
            !overlaps_live(live, s, e),
            "free block {s:#x}..{e:#x} is allocated"
        );
        free_frames += (e - s) / PAGE_SIZE;
    }
    let live_frames: u64 = live.values().map(|&(_, o)| 1u64 << o).sum();
    let stats = a.stats();
    assert_eq!(stats.free_frames, free_frames);
    assert_eq!(stats.total_frames, free_frames + live_frames);
    assert_eq!(
        stats.total_frames,
        regions.iter().map(|r| r.frames()).sum::<u64>()
    );
    let largest = a.free_blocks().map(|(_, o)| o).max();
    assert_eq!(stats.largest_free_order, largest);
}

/// One random allocation or free against the model. Returns false on OOM.
fn step(rng: &mut Rng, a: &mut FrameAllocator<'_>, regions: &[Region], live: &mut Live) -> bool {
    if !live.is_empty() && rng.chance(40) {
        let nth = rng.below(live.len() as u64) as usize;
        let (&start, &(_, order)) = live.iter().nth(nth).unwrap();
        a.free(start, order).expect("freeing a live block");
        live.remove(&start);
        return true;
    }
    let order = random_order(rng);
    let size = block_bytes(order);
    let span = a.span();
    let limit = rng
        .chance(30)
        .then(|| span.start() + rng.below(span.len() / PAGE_SIZE + 1) * PAGE_SIZE);
    let result = match limit {
        Some(limit) => a.allocate_below(order, limit),
        None => a.allocate(order),
    };
    match result {
        Ok(p) => {
            assert_eq!(p % size, 0, "block {p:#x} of order {order} misaligned");
            assert!(
                inside(regions, p, p + size),
                "block {p:#x} outside the regions"
            );
            assert!(
                !overlaps_live(live, p, p + size),
                "block {p:#x} of order {order} handed out twice"
            );
            if let Some(limit) = limit {
                assert!(p + size <= limit, "block {p:#x} ends above {limit:#x}");
            }
            live.insert(p, (p + size, order));
            true
        }
        Err(AllocError::OutOfMemory) => {
            // Nothing that would have fitted may be free.
            let fits = a
                .free_blocks()
                .any(|(fp, fo)| fo >= order && limit.is_none_or(|l| fp + size <= l));
            assert!(
                !fits,
                "OOM for order {order} below {limit:x?} with a fitting block free"
            );
            false
        }
        Err(e) => panic!("unexpected {e:?}"),
    }
}

#[test]
fn no_frame_is_handed_out_twice() {
    each_case(300, |rng, regions, mut a| {
        let mut live = Live::new();
        for i in 0..400 {
            step(rng, &mut a, regions, &mut live);
            if i % 50 == 0 {
                check_consistent(&a, regions, &live);
            }
        }
        check_consistent(&a, regions, &live);
    });
}

#[test]
fn free_everything_restores_the_initial_state() {
    each_case(300, |rng, regions, mut a| {
        let initial = snapshot(&a);
        assert_eq!(initial.stats.free_frames, initial.stats.total_frames);
        let mut live = Live::new();
        for _ in 0..rng.below(600) {
            step(rng, &mut a, regions, &mut live);
        }
        let mut blocks: Vec<(u64, u8)> = live.iter().map(|(&s, &(_, o))| (s, o)).collect();
        rng.shuffle(&mut blocks);
        for (s, o) in blocks {
            a.free(s, o).unwrap();
        }
        assert_eq!(snapshot(&a), initial);
    });
}

#[test]
fn allocating_to_exhaustion_takes_every_frame_once() {
    each_case(100, |rng, regions, mut a| {
        let initial = snapshot(&a);
        let mut live = Live::new();
        // Mixed orders until even order 0 fails.
        loop {
            let order = if rng.chance(50) { 0 } else { random_order(rng) };
            match a.allocate(order) {
                Ok(p) => {
                    let end = p + block_bytes(order);
                    assert!(!overlaps_live(&live, p, end), "{p:#x} handed out twice");
                    live.insert(p, (end, order));
                }
                Err(AllocError::OutOfMemory) if order == 0 => break,
                Err(AllocError::OutOfMemory) => {}
                Err(e) => panic!("{e:?}"),
            }
        }
        let stats = a.stats();
        assert_eq!(stats.free_frames, 0);
        assert_eq!(stats.largest_free_order, None);
        assert_eq!(a.free_blocks().count(), 0);
        check_consistent(&a, regions, &live);

        let mut blocks: Vec<(u64, u8)> = live.iter().map(|(&s, &(_, o))| (s, o)).collect();
        rng.shuffle(&mut blocks);
        for (s, o) in blocks {
            a.free(s, o).unwrap();
        }
        assert_eq!(snapshot(&a), initial);
    });
}

#[test]
fn single_frames_to_exhaustion_count_the_total() {
    each_case(100, |_, regions, mut a| {
        let total = a.stats().total_frames;
        let mut got = Vec::new();
        while let Ok(p) = a.allocate(0) {
            got.push(p);
        }
        assert_eq!(got.len() as u64, total);
        let mut sorted = got.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), got.len(), "a frame was handed out twice");
        for &p in &got {
            assert!(inside(regions, p, p + PAGE_SIZE));
        }
    });
}

#[test]
fn bad_frees_change_nothing() {
    each_case(300, |rng, regions, mut a| {
        let mut live = Live::new();
        for _ in 0..rng.below(200) {
            step(rng, &mut a, regions, &mut live);
        }
        // Double free.
        if let Some((&s, &(_, o))) = live.iter().next() {
            a.free(s, o).unwrap();
            live.remove(&s);
            assert_eq!(a.free(s, o), Err(FreeError::NotAllocated));
        }
        let before = snapshot(&a);
        let span = a.span();

        // Freeing a free block, or part of one.
        let free: Vec<(u64, u8)> = a.free_blocks().collect();
        if !free.is_empty() {
            let (p, o) = free[rng.below(free.len() as u64) as usize];
            let sub = rng.below(u64::from(o) + 1) as u8;
            let off = rng.below(1 << (o - sub)) * block_bytes(sub);
            assert_eq!(a.free(p + off, sub), Err(FreeError::NotAllocated));
        }
        // Freeing a live block with too large an order, when the other half
        // is free or unmanaged.
        for (&s, &(_, o)) in live.iter().take(8) {
            if o == MAX_ORDER {
                continue;
            }
            let big = s / block_bytes(o + 1) * block_bytes(o + 1);
            let buddy = if big == s { s + block_bytes(o) } else { big };
            let buddy_end = buddy + block_bytes(o);
            let half_free = free
                .iter()
                .any(|&(p, fo)| p < buddy_end && buddy < p + block_bytes(fo));
            if half_free || !inside(regions, buddy, buddy_end) {
                assert!(
                    a.free(big, o + 1).is_err(),
                    "order {} free at {big:#x}",
                    o + 1
                );
            }
        }
        assert_eq!(a.free(PAGE_SIZE * 3, 1), Err(FreeError::Unaligned));
        assert_eq!(a.free(0, MAX_ORDER + 1), Err(FreeError::BadOrder));
        assert_eq!(a.allocate(MAX_ORDER + 1), Err(AllocError::BadOrder));
        assert_eq!(a.free(span.end(), 0), Err(FreeError::OutsideSpan));
        if span.start() > 0 {
            assert_eq!(
                a.free(span.start() - PAGE_SIZE, 0),
                Err(FreeError::OutsideSpan)
            );
        }
        // A frame in the span but in no region.
        let hole = (span.start()..span.end())
            .step_by(PAGE_SIZE as usize)
            .find(|&p| !inside(regions, p, p + PAGE_SIZE));
        if let Some(h) = hole {
            assert_eq!(a.free(h, 0), Err(FreeError::NotManaged));
        }
        assert_eq!(snapshot(&a), before);
        check_consistent(&a, regions, &live);
    });
}

#[test]
fn adding_regions_later_equals_adding_them_at_once() {
    let mut rng = Rng(SEED ^ 1);
    for _ in 0..cases(200) {
        let map = random_map(&mut rng);
        let usable = RegionList::<64>::usable(&map).unwrap();
        let Some(span) = RegionList::<64>::ram_span(&map) else {
            continue;
        };
        if usable.is_empty() {
            continue;
        }

        let mut s1 = storage_for(span);
        let mut all = FrameAllocator::new(span, &mut s1).unwrap();
        for &r in usable.as_slice() {
            all.add_region(r).unwrap();
        }

        // Half now, a few operations, the rest later (the reclaim path).
        let mut s2 = storage_for(span);
        let mut later = FrameAllocator::new(span, &mut s2).unwrap();
        let mut regions = usable.as_slice().to_vec();
        rng.shuffle(&mut regions);
        let (now, rest) = regions.split_at(regions.len() / 2);
        for &r in now {
            later.add_region(r).unwrap();
        }
        let mut live = Vec::new();
        for _ in 0..rng.below(50) {
            let o = random_order(&mut rng);
            if let Ok(p) = later.allocate(o) {
                live.push((p, o));
            }
        }
        for &r in rest {
            later.add_region(r).unwrap();
        }
        if let Some(&r) = regions.first() {
            assert_eq!(later.add_region(r), Err(AddError::AlreadyManaged));
        }
        for (p, o) in live {
            later.free(p, o).unwrap();
        }
        assert_eq!(snapshot(&later), snapshot(&all));
    }
}

#[test]
fn region_list_is_usable_memory_above_1_mib() {
    let mut rng = Rng(SEED ^ 2);
    for _ in 0..cases(500) {
        let map = random_map(&mut rng);
        let mut list = RegionList::<64>::usable(&map).unwrap();
        let mut holes = Vec::new();
        for _ in 0..rng.below(4) {
            let s = rng.below(1 << 20) * PAGE_SIZE / 4 + rng.below(PAGE_SIZE);
            let l = rng.pages(1024) - rng.below(PAGE_SIZE);
            if list.exclude(s, l).is_ok() {
                holes.push((
                    s / PAGE_SIZE * PAGE_SIZE,
                    (s + l).div_ceil(PAGE_SIZE) * PAGE_SIZE,
                ));
            }
        }
        let r = list.as_slice();
        for w in r.windows(2) {
            assert!(
                w[0].end() < w[1].start(),
                "not sorted, disjoint and merged: {w:x?}"
            );
        }
        let usable = |p: u64| {
            map.iter().any(|e| {
                e.memory_kind() == Some(MemoryKind::Usable)
                    && u128::from(e.phys_start.get()) <= u128::from(p)
                    && u128::from(p) < e.end()
            })
        };
        // Every frame of the hull and a little beyond: in the list exactly
        // when it is usable, at or above 1 MiB, and not excluded.
        let top = map.last().map(|e| e.end() as u64).unwrap_or(0);
        for p in (0..top).step_by(PAGE_SIZE as usize) {
            let expect =
                usable(p) && p >= LOW_MEMORY_END && !holes.iter().any(|&(s, e)| s <= p && p < e);
            assert_eq!(inside(r, p, p + PAGE_SIZE), expect, "frame {p:#x}");
        }
    }
}
