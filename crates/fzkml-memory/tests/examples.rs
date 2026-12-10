//! Worked examples for the region list and the frame allocator, with exact
//! expected values.

use fzkml_boot_info::{MemoryKind, MemoryMapEntry};
use fzkml_memory::*;

const MIB: u64 = 1 << 20;
const P: u64 = PAGE_SIZE;

fn region(start: u64, end: u64) -> Region {
    Region::new(start, end).unwrap()
}

#[test]
fn region_rules() {
    assert_eq!(Region::new(1, P), Err(RegionError::Unaligned));
    assert_eq!(Region::new(P, P), Err(RegionError::Empty));
    assert_eq!(Region::new(0, PHYS_LIMIT + P), Err(RegionError::AboveLimit));
    let r = region(P, 4 * P);
    assert_eq!((r.len(), r.frames()), (3 * P, 3));
    assert!(r.contains(region(2 * P, 3 * P)));
    assert!(r.overlaps(region(3 * P, 5 * P)));
    assert!(!r.overlaps(region(4 * P, 5 * P)));
}

#[test]
fn region_list_merges_and_rejects_overlap() {
    let mut l = RegionList::<4>::new();
    l.add(4 * P, P).unwrap();
    l.add(P, P).unwrap();
    l.add(2 * P, 2 * P).unwrap(); // joins both neighbours
    assert_eq!(l.as_slice(), &[region(P, 5 * P)]);
    assert_eq!(l.add(4 * P, 2 * P), Err(RegionError::Overlap));
    assert_eq!(l.add(P, 1), Err(RegionError::Unaligned));
    assert_eq!(l.add(P, 0), Err(RegionError::Empty));
    assert_eq!(l.add(u64::MAX - P + 1, 2 * P), Err(RegionError::Wraps));
    for i in 0..3 {
        l.add((10 + 2 * i) * P, P).unwrap();
    }
    assert_eq!(l.add(20 * P, P), Err(RegionError::CapacityExceeded));
    assert_eq!(l.len(), 4);
}

#[test]
fn region_list_clips_at_64_tib() {
    let mut l = RegionList::<4>::new();
    l.add(PHYS_LIMIT - P, 3 * P).unwrap();
    l.add(PHYS_LIMIT + 8 * P, P).unwrap();
    // A range ending exactly at 2^64 is valid in ADR 0003.
    l.add(u64::MAX - P + 1, P).unwrap();
    assert_eq!(l.as_slice(), &[region(PHYS_LIMIT - P, PHYS_LIMIT)]);
    assert_eq!(l.clipped_bytes(), 4 * P);
}

#[test]
fn region_list_exclude_and_take_top() {
    let mut l = RegionList::<2>::new();
    l.add(0, 16 * P).unwrap();
    l.exclude(4 * P + 1, P).unwrap(); // rounds out to 4P..6P
    assert_eq!(l.as_slice(), &[region(0, 4 * P), region(6 * P, 16 * P)]);
    // A second split would need a third slot.
    assert_eq!(l.exclude(8 * P, P), Err(RegionError::CapacityExceeded));
    l.exclude(2 * P, 6 * P).unwrap(); // trims both
    assert_eq!(l.as_slice(), &[region(0, 2 * P), region(8 * P, 16 * P)]);
    l.exclude(100 * P, P).unwrap(); // nothing there
    assert_eq!(l.take_top(3 * P - 5).unwrap(), region(13 * P, 16 * P));
    assert_eq!(l.take_top(5 * P).unwrap(), region(8 * P, 13 * P));
    assert_eq!(l.take_top(5 * P), Err(RegionError::NoSpace));
    assert_eq!(l.as_slice(), &[region(0, 2 * P)]);
    assert_eq!(l.total_bytes(), 2 * P);
}

#[test]
fn usable_regions_from_a_memory_map() {
    let map = [
        MemoryMapEntry::new(0, 0x9F000, MemoryKind::Usable),
        MemoryMapEntry::new(0x9F000, 0x61000, MemoryKind::Reserved),
        MemoryMapEntry::new(MIB, MIB, MemoryKind::KernelImage),
        MemoryMapEntry::new(2 * MIB, 6 * MIB, MemoryKind::Usable),
        MemoryMapEntry::new(8 * MIB, MIB, MemoryKind::LoaderReclaimable),
        MemoryMapEntry::new(9 * MIB, 7 * MIB, MemoryKind::Usable),
        MemoryMapEntry::new(16 * MIB, MIB, MemoryKind::AcpiNvs),
        MemoryMapEntry::new(0xFEC0_0000, P, MemoryKind::Reserved),
    ];
    let l = RegionList::<8>::usable(&map).unwrap();
    assert_eq!(
        l.as_slice(),
        &[region(2 * MIB, 8 * MIB), region(9 * MIB, 16 * MIB)]
    );
    assert_eq!(RegionList::<8>::ram_span(&map), Some(region(0, 17 * MIB)));
    let mut in_place = RegionList::<8>::new();
    in_place.add_usable(&map).unwrap();
    assert_eq!(in_place.as_slice(), l.as_slice());
}

#[test]
fn storage_size() {
    // One 4 MiB block: 1024 frames. Order k has 1024 >> k bits, at least
    // one word each, plus one summary word each, plus the managed bitmap.
    let words = FrameAllocator::storage_words(region(0, 4 * MIB));
    let per_order: usize = (0..ORDERS).map(|k| (1024usize >> k).div_ceil(64) + 1).sum();
    assert_eq!(words, per_order + 16 + 1);
    // The span widens to 4 MiB boundaries.
    assert_eq!(
        FrameAllocator::storage_words(region(5 * MIB, 6 * MIB)),
        words
    );
    let mut short = vec![0; words - 1];
    assert_eq!(
        FrameAllocator::new(region(0, 4 * MIB), &mut short).err(),
        Some(BuildError::StorageTooSmall { needed: words })
    );
    assert_eq!(
        FrameAllocator::from_regions(&[], &mut short).err(),
        Some(BuildError::NoRegions)
    );
}

#[test]
fn split_merge_and_stats() {
    // 1 MiB..3 MiB: 512 frames, not 4 MiB-aligned. Built as two aligned
    // order-8 blocks (1 MiB each).
    let r = region(MIB, 3 * MIB);
    let mut storage = vec![0; FrameAllocator::storage_words(r)];
    let mut a = FrameAllocator::from_regions(&[r], &mut storage).unwrap();
    assert_eq!(a.span(), region(0, 4 * MIB));
    assert_eq!(
        a.free_blocks().collect::<Vec<_>>(),
        vec![(MIB, 8), (2 * MIB, 8)]
    );
    let s = a.stats();
    assert_eq!(
        (s.total_frames, s.free_frames, s.largest_free_order),
        (512, 512, Some(8))
    );
    assert_eq!(
        s.to_string(),
        "frames total=512 (2 MiB) free=512 (2 MiB) largest=1024 KiB"
    );

    // Highest first: the top frame of the top block.
    let hi = a.allocate(0).unwrap();
    assert_eq!(hi, 3 * MIB - P);
    // Lowest below a limit: the bottom of the bottom block.
    let lo = a.allocate_below(0, 2 * MIB).unwrap();
    assert_eq!(lo, MIB);
    assert_eq!(a.allocate_below(9, 3 * MIB), Err(AllocError::OutOfMemory));
    assert_eq!(a.allocate_below(0, MIB), Err(AllocError::OutOfMemory));
    assert_eq!(a.stats().free_frames, 510);
    assert_eq!(a.stats().largest_free_order, Some(7));

    a.free(hi, 0).unwrap();
    a.free(lo, 0).unwrap();
    assert_eq!(
        a.free_blocks().collect::<Vec<_>>(),
        vec![(MIB, 8), (2 * MIB, 8)]
    );

    // Unmanaged frames, and managed ones added twice.
    assert_eq!(a.free(0, 0), Err(FreeError::NotManaged));
    assert_eq!(
        a.add_region(region(2 * MIB, 4 * MIB)),
        Err(AddError::AlreadyManaged)
    );
    assert_eq!(
        a.add_region(region(4 * MIB, 5 * MIB)),
        Err(AddError::OutsideSpan)
    );
    // Reclaiming 3 MiB..4 MiB and 0..1 MiB merges everything into one block.
    a.add_region(region(3 * MIB, 4 * MIB)).unwrap();
    a.add_region(region(0, MIB)).unwrap();
    assert_eq!(a.free_blocks().collect::<Vec<_>>(), vec![(0, 10)]);
    assert_eq!(a.stats().largest_free_bytes(), 4 * MIB);
}
