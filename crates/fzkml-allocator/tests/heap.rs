//! Host tests for the kernel heap (KOS-207), against a simulated address
//! space in which touching an unmapped page panics, as a page fault would.

use std::collections::BTreeMap;

use fzkml_allocator::{
    AllocError, Backing, BuildError, CLASSES, Config, FreeError, Heap, OutOfFrames, PAGE, POISON,
    Stats, class_of, large_pages, metadata_words, slab_objects, slab_order,
};

const BASE: u64 = 0xFFFF_E000_4000_0000;
const SPAN: u64 = 256 << 30;
const MIB: u64 = 1 << 20;

/// A simulated address space with a frame budget.
#[derive(Debug)]
struct Sim {
    pages: BTreeMap<u64, Box<[u64; 512]>>,
    frames: u64,
    /// Fill for freshly mapped pages: frames are not zeroed.
    fill: u64,
}

impl Sim {
    fn new(frames: u64) -> Self {
        Self {
            pages: BTreeMap::new(),
            frames,
            fill: 0xA5A5_A5A5_A5A5_A5A5,
        }
    }

    fn mapped(&self, virt: u64) -> bool {
        self.pages.contains_key(&(virt & !(PAGE - 1)))
    }

    fn map(&mut self, virt: u64, pages: u64) -> Result<(), OutOfFrames> {
        assert!(virt.is_multiple_of(PAGE), "unaligned map {virt:#x}");
        if self.frames < pages {
            return Err(OutOfFrames);
        }
        for i in 0..pages {
            let page = virt + i * PAGE;
            assert!(!self.mapped(page), "mapping {page:#x} twice");
            self.pages.insert(page, Box::new([self.fill; 512]));
        }
        self.frames -= pages;
        Ok(())
    }

    fn unmap(&mut self, virt: u64, pages: u64) {
        for i in 0..pages {
            let page = virt + i * PAGE;
            assert!(
                self.pages.remove(&page).is_some(),
                "unmapping {page:#x}, not mapped"
            );
        }
        self.frames += pages;
    }

    fn word(&self, addr: u64) -> u64 {
        assert!(addr.is_multiple_of(8), "unaligned read {addr:#x}");
        let page = self
            .pages
            .get(&(addr & !(PAGE - 1)))
            .unwrap_or_else(|| panic!("page fault reading {addr:#x}"));
        page[((addr % PAGE) / 8) as usize]
    }

    fn set_word(&mut self, addr: u64, value: u64) {
        assert!(addr.is_multiple_of(8), "unaligned write {addr:#x}");
        let page = self
            .pages
            .get_mut(&(addr & !(PAGE - 1)))
            .unwrap_or_else(|| panic!("page fault writing {addr:#x}"));
        page[((addr % PAGE) / 8) as usize] = value;
    }
}

impl Backing for Sim {
    fn map_slab(&mut self, virt: u64, order: u8) -> Result<(), OutOfFrames> {
        self.map(virt, 1 << order)
    }
    fn unmap_slab(&mut self, virt: u64, order: u8) {
        self.unmap(virt, 1 << order);
    }
    fn map_pages(&mut self, virt: u64, pages: u64) -> Result<(), OutOfFrames> {
        self.map(virt, pages)
    }
    fn unmap_pages(&mut self, virt: u64, pages: u64) {
        self.unmap(virt, pages);
    }
    fn read(&self, addr: u64) -> u64 {
        self.word(addr)
    }
    fn write(&mut self, addr: u64, value: u64) {
        self.set_word(addr, value);
    }
}

fn config(cap: u64, checks: bool) -> Config {
    Config {
        base: BASE,
        span: SPAN,
        cap,
        checks,
    }
}

fn meta(cap: u64) -> Vec<u64> {
    vec![0xFFFF_FFFF_FFFF_FFFF; metadata_words(cap).unwrap()]
}

/// Stats of an empty heap with this cap.
fn empty(cap: u64) -> Stats {
    Stats {
        cap,
        ..Stats::default()
    }
}

/// Write a stamp over a whole allocation, as a user of the memory would.
fn stamp(sim: &mut Sim, addr: u64, size: u64, id: u64) {
    for o in (0..size.max(1)).step_by(8) {
        sim.set_word(addr + o, id ^ o);
    }
}

fn check_stamp(sim: &Sim, addr: u64, size: u64, id: u64) {
    for o in (0..size.max(1)).step_by(8) {
        assert_eq!(
            sim.word(addr + o),
            id ^ o,
            "allocation {addr:#x} was overwritten"
        );
    }
}

#[test]
fn classes_and_orders() {
    assert_eq!(class_of(0, 1), Some(0));
    assert_eq!(class_of(1, 1), Some(0));
    assert_eq!(class_of(17, 8), Some(1));
    assert_eq!(class_of(40, 16), Some(2));
    // Alignment above 16 needs a class that is a multiple of it.
    assert_eq!(class_of(40, 32), Some(3));
    assert_eq!(class_of(100, 64), Some(5));
    assert_eq!(class_of(2048, 2048), Some(13));
    assert_eq!(class_of(2049, 8), None);
    assert_eq!(class_of(16, 4096), None);
    for c in 0..CLASSES.len() {
        let o = slab_order(c);
        assert!(o <= 2);
        assert!(slab_objects(c) >= 8 || o == 2, "class {c}");
        assert!(slab_objects(c) >= 8);
    }
    assert_eq!(large_pages(2049), 1);
    assert_eq!(large_pages(4097), 2);
}

#[test]
fn build_errors() {
    let mut m = meta(MIB);
    assert_eq!(
        Heap::new(config(0, false), &mut m, Sim::new(0)).err(),
        Some(BuildError::BadCap)
    );
    assert_eq!(
        Heap::new(config(MIB + 1, false), &mut m, Sim::new(0)).err(),
        Some(BuildError::BadCap)
    );
    let mut c = config(MIB, false);
    c.base += 8;
    assert_eq!(
        Heap::new(c, &mut m, Sim::new(0)).err(),
        Some(BuildError::BadBase)
    );
    let mut short = vec![0; m.len() - 1];
    assert_eq!(
        Heap::new(config(MIB, false), &mut short, Sim::new(0)).err(),
        Some(BuildError::MetadataSize)
    );
    let mut c = config(MIB, false);
    c.span = MIB;
    assert!(matches!(
        Heap::new(c, &mut m, Sim::new(0)).err(),
        Some(BuildError::SpanTooSmall(_))
    ));
    // 16 MiB, the kernel's smallest cap: 4096 slab slots plus 8191 large.
    assert_eq!(metadata_words(16 * MIB), Some(2 * (4096 + 8191)));
}

#[test]
fn every_class_and_alignment_round_trip() {
    let cap = 8 * MIB;
    let mut m = meta(cap);
    let mut heap = Heap::new(config(cap, true), &mut m, Sim::new(4096)).unwrap();
    let (lo, hi) = heap.range();
    let mut live = Vec::new();
    let mut id = 1;
    // Miri takes minutes for the full set, so it gets a sample of it.
    let (sizes, aligns): (&[u64], &[u64]) = if cfg!(miri) {
        (&[1, 17, 777, 2048, 2049], &[1, 64, 8192])
    } else {
        (
            &[
                1, 8, 16, 17, 33, 48, 63, 100, 200, 500, 777, 1025, 1600, 2048, 2049, 9000, 70_000,
            ],
            &[1, 8, 16, 32, 64, 256, 4096, 8192],
        )
    };
    for &size in sizes {
        for &align in aligns {
            let a = heap.alloc(size, align).unwrap();
            assert!(a.is_multiple_of(align), "{size}/{align} at {a:#x}");
            assert!(lo <= a && a + size <= hi);
            stamp(heap.backing_mut(), a, size, id);
            live.push((a, size, align, id));
            id += 1;
        }
    }
    assert_eq!(heap.stats().live, live.len() as u64);
    for &(a, size, _, id) in &live {
        check_stamp(heap.backing(), a, size, id);
    }
    for (a, size, align, _) in live {
        heap.free(a, size, align).unwrap();
    }
    assert_eq!(heap.stats(), empty(cap));
    assert_eq!(heap.backing().frames, 4096);
    assert!(heap.backing().pages.is_empty());
}

#[test]
fn large_allocations_have_a_guard_page() {
    let cap = 8 * MIB;
    let mut m = meta(cap);
    let mut heap = Heap::new(config(cap, false), &mut m, Sim::new(4096)).unwrap();
    for size in [2049, PAGE, PAGE + 1, 4 * PAGE, 5 * PAGE, MIB] {
        let a = heap.alloc(size, 8).unwrap();
        let pages = large_pages(size);
        assert!(heap.backing().mapped(a + (pages - 1) * PAGE));
        assert!(
            !heap.backing().mapped(a + pages * PAGE),
            "no guard after {size}"
        );
        assert!(!heap.backing().mapped(a - PAGE), "no gap before {size}");
        heap.free(a, size, 8).unwrap();
    }
    assert_eq!(heap.stats(), empty(cap));
}

#[test]
fn the_cap_is_hard() {
    let cap = MIB;
    let mut m = meta(cap);
    let mut heap = Heap::new(config(cap, true), &mut m, Sim::new(1 << 20)).unwrap();
    let mut live = Vec::new();
    loop {
        match heap.alloc(3000, 8) {
            Ok(a) => live.push(a),
            Err(e) => {
                assert_eq!(e, AllocError::CapReached);
                break;
            }
        }
    }
    assert_eq!(live.len() as u64, cap / PAGE);
    assert_eq!(heap.stats().mapped, cap);
    // Small requests fail too once no slab has room and none can be made.
    assert_eq!(heap.alloc(16, 8), Err(AllocError::CapReached));
    assert_eq!(heap.alloc(cap + 1, 8), Err(AllocError::CapReached));
    assert_eq!(heap.stats().failures, 3);
    for a in live {
        heap.free(a, 3000, 8).unwrap();
    }
    assert_eq!(heap.stats().mapped, 0);
    assert_eq!(heap.stats().live, 0);
}

#[test]
fn out_of_frames_changes_nothing() {
    let cap = 4 * MIB;
    let mut m = meta(cap);
    let mut heap = Heap::new(config(cap, true), &mut m, Sim::new(3)).unwrap();
    let a = heap.alloc(64, 8).unwrap(); // one frame
    let b = heap.alloc(5000, 8).unwrap(); // two frames
    let before = heap.stats();
    assert_eq!(heap.alloc(4096, 8), Err(AllocError::OutOfFrames));
    assert_eq!(heap.alloc(1024, 8), Err(AllocError::OutOfFrames));
    let after = heap.stats();
    assert_eq!(after.failures, before.failures + 2);
    assert_eq!(
        Stats {
            failures: before.failures,
            ..after
        },
        before
    );
    // The partly filled slab still serves its class.
    let c = heap.alloc(64, 8).unwrap();
    for (x, size) in [(a, 64), (b, 5000), (c, 64)] {
        heap.free(x, size, 8).unwrap();
    }
    assert_eq!(heap.backing().frames, 3);
    // And everything works again once frames are back.
    let d = heap.alloc(4096, 8).unwrap();
    heap.free(d, 4096, 8).unwrap();
}

#[test]
fn bad_frees_are_refused() {
    let cap = MIB;
    let mut m = meta(cap);
    let mut heap = Heap::new(config(cap, true), &mut m, Sim::new(256)).unwrap();
    let a = heap.alloc(100, 8).unwrap();
    let keep = heap.alloc(100, 8).unwrap();
    let big = heap.alloc(10_000, 8).unwrap();
    let before = heap.stats();
    assert_eq!(heap.free(0x1000, 100, 8), Err(FreeError::NotHeap));
    assert_eq!(heap.free(a + 8, 100, 8), Err(FreeError::Misaligned));
    assert_eq!(heap.free(a, 16, 8), Err(FreeError::WrongLayout));
    assert_eq!(heap.free(a, 100, 3), Err(FreeError::WrongLayout));
    assert_eq!(heap.free(a + 2 * 128, 100, 8), Err(FreeError::Unallocated));
    assert_eq!(heap.free(big + PAGE, 10_000, 8), Err(FreeError::Misaligned));
    assert_eq!(heap.free(big, 20_000, 8), Err(FreeError::WrongLayout));
    // Same area (3 to 4 pages), different page count.
    assert_eq!(heap.free(big, 13_000, 8), Err(FreeError::WrongLayout));
    assert_eq!(heap.free(big, 100, 8), Err(FreeError::WrongLayout));
    assert_eq!(heap.stats(), before);
    heap.free(a, 100, 8).unwrap();
    assert_eq!(heap.free(a, 100, 8), Err(FreeError::DoubleFree));
    heap.free(big, 10_000, 8).unwrap();
    assert_eq!(heap.free(big, 10_000, 8), Err(FreeError::Unallocated));
    heap.free(keep, 100, 8).unwrap();
    // The slab is gone, so the address is no longer allocated.
    assert_eq!(heap.free(keep, 100, 8), Err(FreeError::Unallocated));
    assert_eq!(
        heap.stats(),
        Stats {
            failures: 0,
            ..empty(cap)
        }
    );
}

#[test]
fn use_after_free_is_caught_when_handed_out() {
    let cap = MIB;
    let mut m = meta(cap);
    let mut heap = Heap::new(config(cap, true), &mut m, Sim::new(256)).unwrap();
    let a = heap.alloc(64, 8).unwrap();
    let b = heap.alloc(64, 8).unwrap();
    heap.free(a, 64, 8).unwrap();
    assert_eq!(heap.backing().word(a + 8), POISON);
    heap.backing_mut().set_word(a + 40, 7); // a write after free
    assert_eq!(heap.alloc(64, 8), Err(AllocError::Corrupt { addr: a }));
    // A damaged link is caught with checks off too.
    heap.backing_mut().set_word(a, 0);
    assert_eq!(heap.alloc(64, 8), Err(AllocError::Corrupt { addr: a }));
    // Other classes are unaffected.
    let c = heap.alloc(128, 8).unwrap();
    heap.free(c, 128, 8).unwrap();
    // A free in the damaged slab reports the damage instead of using it.
    assert_eq!(heap.free(b, 64, 8), Err(FreeError::Corrupt { addr: a }));
}

#[test]
fn without_checks_freed_objects_are_not_poisoned() {
    let cap = MIB;
    let mut m = meta(cap);
    let mut heap = Heap::new(config(cap, false), &mut m, Sim::new(256)).unwrap();
    let a = heap.alloc(64, 8).unwrap();
    let b = heap.alloc(64, 8).unwrap();
    stamp(heap.backing_mut(), a, 64, 9);
    heap.free(a, 64, 8).unwrap();
    assert_ne!(heap.backing().word(a + 8), POISON);
    assert_eq!(heap.alloc(64, 8), Ok(a), "the freed object is reused first");
    heap.free(a, 64, 8).unwrap();
    heap.free(b, 64, 8).unwrap();
    assert_eq!(heap.stats().mapped, 0);
}

#[test]
fn slabs_fill_empty_and_are_reused() {
    let cap = 4 * MIB;
    let mut m = meta(cap);
    let mut heap = Heap::new(config(cap, true), &mut m, Sim::new(1024)).unwrap();
    for (c, &class) in CLASSES.iter().enumerate() {
        // The double-free check makes this quadratic in objects per slab:
        // too slow under Miri for the small classes.
        if cfg!(miri) && class < 512 {
            continue;
        }
        let size = u64::from(class);
        let n = slab_objects(c);
        // Two and a half slabs, then free from the middle out.
        let objs: Vec<u64> = (0..n * 5 / 2)
            .map(|_| heap.alloc(size, 8).unwrap())
            .collect();
        assert_eq!(heap.stats().slabs, 3, "class {c}");
        assert_eq!(heap.stats().mapped, 3 * (PAGE << slab_order(c)));
        let mut order: Vec<usize> = (0..objs.len()).collect();
        order.sort_by_key(|&i| (i as i64 - objs.len() as i64 / 2).abs());
        for (k, &i) in order.iter().enumerate() {
            heap.free(objs[i], size, 8).unwrap();
            // Refill one every so often so full and partial slabs mix.
            if k % 7 == 3 {
                let again = heap.alloc(size, 8).unwrap();
                heap.free(again, size, 8).unwrap();
            }
        }
        assert_eq!(heap.stats().mapped, 0, "class {c}");
    }
    assert_eq!(
        heap.stats(),
        Stats {
            failures: 0,
            ..empty(cap)
        }
    );
    assert_eq!(heap.backing().frames, 1024);
}

/// A small deterministic generator (SplitMix64).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn cases() -> u64 {
    std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200)
}

/// Random allocations and frees, checked against what the caller holds:
/// allocations never overlap, never leave the heap, keep their contents,
/// and the heap ends empty with every frame back.
#[test]
fn random_operations() {
    for case in 0..cases() {
        let mut rng = Rng(case);
        let cap = [MIB, 2 * MIB, 8 * MIB][rng.below(3) as usize];
        let frames = [64, 300, 4096][rng.below(3) as usize];
        let checks = rng.below(2) == 0;
        let mut m = meta(cap);
        let mut heap = Heap::new(config(cap, checks), &mut m, Sim::new(frames)).unwrap();
        let (lo, hi) = heap.range();
        let mut live: BTreeMap<u64, (u64, u64, u64)> = BTreeMap::new();
        for id in 0..500u64 {
            if live.is_empty() || rng.below(10) < 6 {
                let size = match rng.below(10) {
                    0 => rng.below(64 * 1024) + 1,
                    1 | 2 => rng.below(8000) + 1,
                    _ => rng.below(2048) + 1,
                };
                let align = 1 << rng.below(10);
                match heap.alloc(size, align) {
                    Ok(a) => {
                        assert!(a.is_multiple_of(align));
                        assert!(lo <= a && a + size <= hi);
                        if let Some((&pa, &(ps, _, _))) = live.range(..=a).next_back() {
                            assert!(pa + ps <= a, "overlap with {pa:#x}");
                        }
                        if let Some((&na, _)) = live.range(a..).next() {
                            assert!(a + size <= na, "overlap with {na:#x}");
                        }
                        stamp(heap.backing_mut(), a, size, id);
                        live.insert(a, (size, align, id));
                    }
                    Err(AllocError::CapReached | AllocError::OutOfFrames) => {}
                    Err(e) => panic!("case {case}: {e:?}"),
                }
            } else {
                let k = rng.below(live.len() as u64) as usize;
                let (&a, &(size, align, id)) = live.iter().nth(k).unwrap();
                check_stamp(heap.backing(), a, size, id);
                heap.free(a, size, align).unwrap();
                live.remove(&a);
            }
            let s = heap.stats();
            assert_eq!(s.live, live.len() as u64);
            assert!(s.mapped <= cap);
            assert_eq!(frames - heap.backing().frames, s.mapped / PAGE);
        }
        for (a, (size, align, id)) in std::mem::take(&mut live) {
            check_stamp(heap.backing(), a, size, id);
            heap.free(a, size, align).unwrap();
        }
        let s = heap.stats();
        assert_eq!(
            (s.live, s.live_bytes, s.mapped, s.slabs, s.large),
            (0, 0, 0, 0, 0)
        );
        assert_eq!(heap.backing().frames, frames, "case {case}");
    }
}
