//! The page-table logic against a model: a host `TableMemory` and a map
//! of what each 4 KiB virtual page should translate to.

use std::collections::BTreeMap;

use fzkml_paging::{
    AddressSpace, Cache, Error, Flags, Flush, Mapping, PageSize, TableMemory, bits, slot_base,
};

/// Tables as boxed arrays, at made-up physical addresses, with an optional
/// limit on how many can be allocated.
#[derive(Default)]
struct HostMemory {
    tables: BTreeMap<u64, Box<[u64; 512]>>,
    next: u64,
    limit: Option<usize>,
}

impl HostMemory {
    fn new() -> Self {
        HostMemory {
            next: 0x10_0000,
            ..Default::default()
        }
    }
}

impl TableMemory for HostMemory {
    fn read(&self, table: u64, index: usize) -> u64 {
        self.tables
            .get(&table)
            .expect("read of a page that is not a table")[index]
    }
    fn write(&mut self, table: u64, index: usize, entry: u64) {
        self.tables
            .get_mut(&table)
            .expect("write to a page that is not a table")[index] = entry;
    }
    fn alloc_table(&mut self) -> Option<u64> {
        if self.limit.is_some_and(|l| self.tables.len() >= l) {
            return None;
        }
        let t = self.next;
        self.next += 4096;
        self.tables.insert(t, Box::new([0; 512]));
        Some(t)
    }
}

const K: u64 = 4096;
const M2: u64 = 2 << 20;
const G1: u64 = 1 << 30;

#[test]
fn map_translate_unmap_round_trip() {
    let mut mem = HostMemory::new();
    let space = AddressSpace::new(&mut mem).unwrap();
    let v = slot_base(448) + 5 * K;
    space
        .map(
            &mut mem,
            v,
            0x1234_5000,
            PageSize::Size4K,
            Flags::READ_WRITE,
        )
        .unwrap();
    assert_eq!(space.physical(&mem, v + 0x123), Some(0x1234_5123));
    let m = space.translate(&mem, v).unwrap();
    assert_eq!(m.flags, Flags::READ_WRITE);
    assert_eq!(m.size, PageSize::Size4K);
    assert_eq!(
        space.map(&mut mem, v, 0x9000, PageSize::Size4K, Flags::READ),
        Err(Error::AlreadyMapped)
    );
    let (phys, flush) = space.unmap(&mut mem, v, PageSize::Size4K).unwrap();
    assert_eq!((phys, flush.0), (0x1234_5000, v));
    assert_eq!(space.translate(&mem, v), None);
    assert_eq!(
        space.unmap(&mut mem, v, PageSize::Size4K),
        Err(Error::NotMapped)
    );
    // Remapping reuses the tables.
    let before = mem.tables.len();
    space
        .map(&mut mem, v, 0x7000, PageSize::Size4K, Flags::READ)
        .unwrap();
    assert_eq!(mem.tables.len(), before);
}

#[test]
fn large_pages_and_entries() {
    let mut mem = HostMemory::new();
    let space = AddressSpace::new(&mut mem).unwrap();
    let base = slot_base(256);
    space
        .map(&mut mem, base, 0, PageSize::Size1G, Flags::READ_WRITE)
        .unwrap();
    space
        .map(&mut mem, base + G1, G1, PageSize::Size2M, Flags::READ)
        .unwrap();
    let m = space.translate(&mem, base + 0x1234_5678).unwrap();
    assert_eq!((m.virt, m.phys, m.size), (base, 0, PageSize::Size1G));
    assert_eq!(
        space.physical(&mem, base + G1 + 0x1F_FFFF),
        Some(G1 + 0x1F_FFFF)
    );
    // A 4 KiB page inside a large one is refused.
    assert_eq!(
        space.map(
            &mut mem,
            base + 4 * K,
            0x1000,
            PageSize::Size4K,
            Flags::READ
        ),
        Err(Error::AlreadyMapped)
    );
    // Unmap with the wrong size.
    assert_eq!(
        space.unmap(&mut mem, base, PageSize::Size2M),
        Err(Error::SizeMismatch)
    );
    // Entry bits: PS set, NX set, leaf decides permissions.
    let pml4e = space.root_entry(&mem, 256);
    assert_eq!(pml4e & (bits::NO_EXECUTE | bits::USER), 0);
    assert_ne!(pml4e & bits::WRITABLE, 0);
}

#[test]
fn refusals_change_nothing() {
    let mut mem = HostMemory::new();
    let space = AddressSpace::new(&mut mem).unwrap();
    let rwx = Flags {
        executable: true,
        ..Flags::READ_WRITE
    };
    let v = slot_base(448);
    assert_eq!(
        space.map(&mut mem, v, 0, PageSize::Size4K, rwx),
        Err(Error::WriteAndExecute)
    );
    assert_eq!(
        space.map(&mut mem, v + 1, 0, PageSize::Size4K, Flags::READ),
        Err(Error::Misaligned)
    );
    assert_eq!(
        space.map(&mut mem, v, K, PageSize::Size2M, Flags::READ),
        Err(Error::Misaligned)
    );
    assert_eq!(
        space.map(
            &mut mem,
            0x0000_8000_0000_0000,
            0,
            PageSize::Size4K,
            Flags::READ
        ),
        Err(Error::NonCanonical)
    );
    assert_eq!(
        space.map(&mut mem, v, 1 << 52, PageSize::Size4K, Flags::READ),
        Err(Error::PhysicalTooHigh)
    );
    assert_eq!(mem.tables.len(), 1, "a refusal allocated tables");
    space
        .map(&mut mem, v, 0, PageSize::Size4K, Flags::READ)
        .unwrap();
    assert_eq!(space.protect(&mut mem, v, rwx), Err(Error::WriteAndExecute));
    assert_eq!(space.translate(&mem, v).unwrap().flags, Flags::READ);
    // Out of memory part-way: no mapping appears.
    let mut mem = HostMemory::new();
    mem.limit = Some(2);
    let space = AddressSpace::new(&mut mem).unwrap();
    assert_eq!(
        space.map(&mut mem, v, 0, PageSize::Size4K, Flags::READ),
        Err(Error::OutOfMemory)
    );
    assert_eq!(space.translate(&mem, v), None);
}

#[test]
fn protect_and_cache_types_round_trip() {
    let mut mem = HostMemory::new();
    let space = AddressSpace::new(&mut mem).unwrap();
    let v = slot_base(472);
    for (i, cache) in [Cache::WriteBack, Cache::WriteCombining, Cache::Uncached]
        .into_iter()
        .enumerate()
    {
        let f = Flags::READ_WRITE.with_cache(cache);
        space
            .map(&mut mem, v + i as u64 * K, 0xFEC0_0000, PageSize::Size4K, f)
            .unwrap();
        assert_eq!(space.translate(&mem, v + i as u64 * K).unwrap().flags, f);
    }
    let f = space.protect(&mut mem, v, Flags::READ_EXECUTE).unwrap();
    assert_eq!(f.0, v);
    assert_eq!(space.translate(&mem, v).unwrap().flags, Flags::READ_EXECUTE);
    assert_eq!(
        space.protect(&mut mem, v + 0x10, Flags::READ),
        Err(Error::Misaligned)
    );
}

#[test]
fn map_range_uses_large_pages_where_aligned() {
    let mut mem = HostMemory::new();
    let space = AddressSpace::new(&mut mem).unwrap();
    let base = slot_base(256);
    // From 8 KiB below a 2 MiB boundary to past 2 GiB: small pages, then
    // 2 MiB pages, a 1 GiB page from 1 GiB, 2 MiB pages and small ones.
    let start = M2 - 2 * K;
    let len = 2 * G1 + 2 * M2;
    space
        .map_range(
            &mut mem,
            base + start,
            start,
            len,
            Flags::READ_WRITE,
            PageSize::Size1G,
        )
        .unwrap();
    let mut sizes = BTreeMap::new();
    space.for_each_leaf(&mem, &mut |m: Mapping| {
        assert_eq!(m.virt - base, m.phys);
        *sizes.entry(m.size).or_insert(0u64) += 1;
    });
    assert_eq!(sizes[&PageSize::Size1G], 1);
    assert_eq!(sizes[&PageSize::Size4K], 2 + (M2 - 2 * K) / K);
    let total: u64 = sizes.iter().map(|(s, n)| s.bytes() * n).sum();
    assert_eq!(total, len);
    // With max 2 MiB there is no 1 GiB page.
    let mut mem = HostMemory::new();
    let space = AddressSpace::new(&mut mem).unwrap();
    space
        .map_range(&mut mem, base, 0, G1, Flags::READ, PageSize::Size2M)
        .unwrap();
    let mut n = 0;
    space.for_each_leaf(&mem, &mut |m| {
        assert_eq!(m.size, PageSize::Size2M);
        n += 1;
    });
    assert_eq!(n, 512);
}

#[test]
fn link_and_ensure_slot() {
    let mut mem = HostMemory::new();
    let a = AddressSpace::new(&mut mem).unwrap();
    let pdpt = a.ensure_slot(&mut mem, 456).unwrap();
    assert_eq!(a.ensure_slot(&mut mem, 456).unwrap(), pdpt);
    let b = AddressSpace::new(&mut mem).unwrap();
    b.link_slot(&mut mem, 456, pdpt, false).unwrap();
    assert_eq!(
        b.link_slot(&mut mem, 456, pdpt, false),
        Err(Error::AlreadyMapped)
    );
    // A mapping made through one space appears in the other.
    let v = slot_base(456) + 3 * K;
    a.map(&mut mem, v, 0x5000, PageSize::Size4K, Flags::READ_WRITE)
        .unwrap();
    assert_eq!(b.physical(&mem, v), Some(0x5000));
}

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

/// Random maps, unmaps and protects over a small window, checked against a
/// model of every 4 KiB page after each step. `FZKML_PROPTEST_CASES`
/// scales it.
#[test]
fn random_operations_match_the_model() {
    let steps: u64 = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4000);
    let mut rng = Rng(0x205);
    let mut mem = HostMemory::new();
    let space = AddressSpace::new(&mut mem).unwrap();
    // Window: 8 MiB in slot 448, so 4 KiB and 2 MiB pages collide often.
    let base = slot_base(448);
    let pages = 8 * M2 / K / 2;
    // model: 4 KiB page index -> (phys of that page, flags, page start, size)
    let mut model: BTreeMap<u64, (u64, Flags, u64, PageSize)> = BTreeMap::new();
    let flag_set = [
        Flags::READ,
        Flags::READ_WRITE,
        Flags::READ_EXECUTE,
        Flags::READ_WRITE.with_cache(Cache::Uncached),
    ];
    for _ in 0..steps {
        let size = if rng.below(4) == 0 {
            PageSize::Size2M
        } else {
            PageSize::Size4K
        };
        let per = size.bytes() / K;
        let page = rng.below(pages) / per * per;
        let v = base + page * K;
        let flags = flag_set[rng.below(4) as usize];
        match rng.below(3) {
            0 => {
                let phys = rng.below(1 << 20) * size.bytes();
                let free = (page..page + per).all(|p| !model.contains_key(&p));
                let r = space.map(&mut mem, v, phys, size, flags);
                assert_eq!(r.is_ok(), free, "map {v:#x} {size:?}: {r:?}");
                if free {
                    for i in 0..per {
                        model.insert(page + i, (phys + i * K, flags, v, size));
                    }
                }
            }
            1 => {
                let r = space.unmap(&mut mem, v, size);
                match model.get(&page).copied() {
                    Some((phys, _, start, s)) if start == v && s == size => {
                        assert_eq!(r.map(|x| x.0), Ok(phys));
                        for i in 0..per {
                            model.remove(&(page + i));
                        }
                    }
                    _ => assert!(r.is_err(), "unmap {v:#x} {size:?} should fail"),
                }
            }
            _ => {
                let r = space.protect(&mut mem, v, flags);
                match model.get(&page).copied() {
                    Some((_, _, start, s)) if start == v => {
                        assert!(r.is_ok());
                        for i in 0..s.bytes() / K {
                            model.get_mut(&(page + i)).unwrap().1 = flags;
                        }
                    }
                    _ => assert!(r.is_err()),
                }
            }
        }
    }
    for p in 0..pages {
        let v = base + p * K;
        let got = space
            .translate(&mem, v)
            .map(|m| (m.phys + (v - m.virt), m.flags));
        let want = model.get(&p).map(|&(phys, f, _, _)| (phys, f));
        assert_eq!(got, want, "page {p}");
    }
    // The walk sees exactly the model's pages.
    let mut seen = 0;
    space.for_each_leaf(&mem, &mut |m| seen += m.size.bytes() / K);
    assert_eq!(seen, model.len() as u64);
}

/// Whatever is mapped, unmapping and detaching every page leaves the PML4
/// and the slot's PDPT, and no table is detached while it is in use.
#[test]
fn detaching_empty_tables_leaves_only_the_pdpt() {
    let mut mem = HostMemory::new();
    let space = AddressSpace::new(&mut mem).unwrap();
    let pdpt = space.ensure_slot(&mut mem, 448).unwrap();
    let base = slot_base(448);
    // Two pages of one table, one in the next, and one under another PD.
    let pages = [0, 0x1000, 1 << 21, 1 << 30].map(|o| base + o);
    for (i, v) in pages.into_iter().enumerate() {
        space
            .map(
                &mut mem,
                v,
                i as u64 * 0x1000,
                PageSize::Size4K,
                Flags::READ,
            )
            .unwrap();
    }
    assert_eq!(mem.tables.len(), 2 + 2 + 3);
    for (i, want) in [0, 1, 2, 2].into_iter().enumerate() {
        let _ = space.unmap(&mut mem, pages[i], PageSize::Size4K).unwrap();
        let d = space.detach_empty(&mut mem, pages[i]);
        assert_eq!(d.flush, Flush(pages[i]));
        let gone: Vec<u64> = d.tables.into_iter().flatten().collect();
        assert_eq!(gone.len(), want, "page {i}");
        for t in gone {
            mem.tables.remove(&t).unwrap();
        }
        for v in &pages[i + 1..] {
            assert!(space.translate(&mem, *v).is_some());
        }
    }
    assert_eq!(mem.tables.len(), 2);
    assert!(mem.tables.contains_key(&pdpt));
    // Nothing left to detach, and a hole or a bad address is harmless.
    for v in [pages[0], slot_base(456), 1 << 47] {
        assert_eq!(space.detach_empty(&mut mem, v).tables, [None; 2]);
    }
    // A large page is not a table.
    space
        .map(&mut mem, base, 0, PageSize::Size1G, Flags::READ)
        .unwrap();
    assert_eq!(space.detach_empty(&mut mem, base).tables, [None; 2]);
}

/// A map that runs out of memory for the page table has made the page
/// directory already; detaching takes it back.
#[test]
fn detaching_undoes_a_map_that_ran_out() {
    let mut mem = HostMemory::new();
    let space = AddressSpace::new(&mut mem).unwrap();
    space.ensure_slot(&mut mem, 448).unwrap();
    mem.limit = Some(3);
    let v = slot_base(448);
    assert_eq!(
        space.map(&mut mem, v, 0, PageSize::Size4K, Flags::READ),
        Err(Error::OutOfMemory)
    );
    assert_eq!(mem.tables.len(), 3);
    let d = space.detach_empty(&mut mem, v);
    assert!(d.tables[0].is_none() && d.tables[1].is_some());
}

/// Two address spaces share the kernel half; clearing the user half returns
/// every page and table of it once, and nothing of the kernel's.
#[test]
fn user_half_comes_apart_and_the_kernel_half_is_shared() {
    let mut mem = HostMemory::new();
    let kernel = AddressSpace::new(&mut mem).unwrap();
    kernel.ensure_slot(&mut mem, 448).unwrap();
    let user = AddressSpace::new(&mut mem).unwrap();
    user.share_kernel_half(&mut mem, &kernel);
    // Mapped after the sharing, seen in both.
    let k = slot_base(448) + 0x5000;
    kernel
        .map(&mut mem, k, 0x7000, PageSize::Size4K, Flags::READ_WRITE)
        .unwrap();
    assert_eq!(user.physical(&mem, k), Some(0x7000));
    let before = mem.tables.len();

    let u = Flags {
        user: true,
        ..Flags::READ_WRITE
    };
    let pages = [
        (0x1_0000, PageSize::Size4K),
        (0x1_1000, PageSize::Size4K),
        (0x4000_0000, PageSize::Size2M),
        (0x80_0000_0000, PageSize::Size1G),
        (0x7FFF_FFFF_E000, PageSize::Size4K),
    ];
    for (n, (v, size)) in pages.into_iter().enumerate() {
        user.map(&mut mem, v, (n as u64 + 1) << 30, size, u)
            .unwrap();
        assert!(kernel.translate(&mem, v).is_none());
    }
    let made = mem.tables.len() - before;
    let (mut leaves, mut tables) = (Vec::new(), Vec::new());
    user.clear_user_half(&mut mem, &mut |m| leaves.push((m.virt, m.size)), &mut |t| {
        tables.push(t);
    });
    assert_eq!(leaves, pages);
    assert_eq!(tables.len(), made);
    for t in tables {
        let t = mem.tables.remove(&t).expect("a table returned twice");
        assert!(t.iter().all(|e| *e == 0), "a table still in use");
    }
    assert_eq!(mem.tables.len(), before);
    assert_eq!(user.physical(&mem, k), Some(0x7000));
}

#[test]
fn ranges_in_the_user_half() {
    let mut mem = HostMemory::new();
    let space = AddressSpace::new(&mut mem).unwrap();
    let u = Flags {
        user: true,
        borrowed: true,
        ..Flags::READ
    };
    let page = 4096;
    // Three pages on each side of a 512 GiB boundary: two tables per level.
    let (start, end) = ((1 << 39) - 3 * page, (1 << 39) + 3 * page);
    assert!(space.first_leaf(&mem, 0, 1 << 47).is_none());
    assert_eq!(space.missing_tables(&mem, start, end), 6);
    let before = mem.tables.len();
    space.ensure_tables(&mut mem, start, end).unwrap();
    assert_eq!(mem.tables.len(), before + 6);
    assert_eq!(space.missing_tables(&mem, start, end), 0);
    // The PDPT and page directory are there for a neighbour.
    let next = 1 << 21;
    assert_eq!(space.missing_tables(&mem, start, end + next), 1);

    let pages: Vec<u64> = (start..end).step_by(4096).collect();
    for v in &pages {
        space
            .map(&mut mem, *v, *v + (7 << 30), PageSize::Size4K, u)
            .unwrap();
    }
    assert_eq!(mem.tables.len(), before + 6);
    assert_eq!(space.first_leaf(&mem, 0, 1 << 47).unwrap().virt, start);
    assert!(space.first_leaf(&mem, 0, start).is_none());
    assert!(space.first_leaf(&mem, end, 1 << 47).is_none());
    assert!(space.first_leaf(&mem, start, start).is_none());

    let mut gone = Vec::new();
    space.unmap_range(&mut mem, pages[1], pages[4], &mut |m| {
        assert!(m.flags.borrowed && m.flags.user && !m.flags.writable);
        assert_eq!(m.phys, m.virt + (7 << 30));
        gone.push(m.virt);
    });
    assert_eq!(gone, pages[1..4]);
    gone.clear();
    space.unmap_range(&mut mem, 0, 1 << 47, &mut |m| gone.push(m.virt));
    assert_eq!(gone, [pages[0], pages[4], pages[5]]);
    assert!(space.first_leaf(&mem, 0, 1 << 47).is_none());

    // Without memory it fails, and what it made can be used later.
    mem.limit = Some(mem.tables.len() + 1);
    let far = 5 << 39;
    assert_eq!(
        space.ensure_tables(&mut mem, far, far + page),
        Err(Error::OutOfMemory)
    );
    assert_eq!(space.missing_tables(&mem, far, far + page), 2);
}
