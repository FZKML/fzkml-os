//! Which capability each mapping of a memory region was made through
//! (KOS-307; ADR 0007, "Revocation guarantees").
//!
//! A mapping made through a capability goes when that capability does. The
//! page tables have no room to say which one that was, so [`Maps`] keeps a
//! record for each run of pages mapped in one call: the address space, the
//! pages, and the capability's serial number (`fzkml-cap`, `watch`).
//!
//! The page tables themselves, and frames, are the caller's. It asks here
//! what to unmap, and unmaps it before anything else happens.
//!
//! # Memory
//!
//! Each address space has a pool of records, which its process pays for
//! ([`RECORD_COST`] each). The pool grows when it is empty ([`Maps::grow`])
//! and lasts as long as the address space, as its page tables do. Nothing
//! else here needs memory, so a capability can always be deleted.
#![no_std]

extern crate alloc;

use alloc::vec::Vec;

const NONE: u32 = u32::MAX;
const BUCKETS: usize = 256;

/// What a record costs, in bytes.
pub const RECORD_COST: u64 = 64;

const _: () = assert!(size_of::<Record>() as u64 <= RECORD_COST);

/// Names an address space here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpaceId(u32);

/// A run of pages, by number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pages {
    pub first: u64,
    pub count: u64,
}

impl Pages {
    const fn end(self) -> u64 {
        self.first + self.count
    }

    const fn overlaps(self, other: Pages) -> bool {
        self.first < other.end() && other.first < self.end()
    }
}

/// The two lists a record is in, by index into its `links`.
const SPACE: usize = 0;
const SERIAL: usize = 1;

#[derive(Clone, Copy, Debug)]
struct Link {
    next: u32,
    prev: u32,
}

const UNLINKED: Link = Link {
    next: NONE,
    prev: NONE,
};

/// One in a pool has no pages, and uses only `links[SPACE].next`.
#[derive(Debug)]
struct Record {
    space: u32,
    pages: Pages,
    serial: u64,
    links: [Link; 2],
}

#[derive(Debug)]
struct Space<S> {
    it: S,
    first: u32,
    pool: u32,
}

/// Every address space and its records. `S` is the caller's side of an address
/// space.
#[derive(Debug)]
pub struct Maps<S> {
    spaces: Vec<Option<Space<S>>>,
    records: Vec<Record>,
    /// Records of no address space.
    free: u32,
    /// Lists of the records whose serial numbers have the same low bits.
    buckets: [u32; BUCKETS],
}

const fn bucket(serial: u64) -> usize {
    (serial % BUCKETS as u64) as usize
}

impl<S> Default for Maps<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> Maps<S> {
    #[must_use]
    pub const fn new() -> Self {
        Maps {
            spaces: Vec::new(),
            records: Vec::new(),
            free: NONE,
            buckets: [NONE; BUCKETS],
        }
    }

    /// Add an address space without mappings. `None` without memory.
    pub fn create(&mut self, it: S) -> Option<SpaceId> {
        let i = match self.spaces.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                self.spaces.try_reserve(1).ok()?;
                self.spaces.push(None);
                self.spaces.len() - 1
            }
        };
        let id = u32::try_from(i).ok()?;
        self.spaces[i] = Some(Space {
            it,
            first: NONE,
            pool: NONE,
        });
        Some(SpaceId(id))
    }

    /// Forget an address space. `unmap` is called with each run that is still
    /// mapped in it.
    ///
    /// # Panics
    ///
    /// If `id` was destroyed before, here and below.
    pub fn destroy(&mut self, id: SpaceId, unmap: &mut dyn FnMut(&S, Pages)) -> S {
        while let Some(r) = self.index(self.space(id).first) {
            unmap(&self.space(id).it, self.records[r].pages);
            self.retire(r);
        }
        while let Some(r) = self.index(self.space(id).pool) {
            self.space_mut(id).pool = self.records[r].links[SPACE].next;
            self.records[r].links[SPACE].next = self.free;
            self.free = r as u32;
        }
        self.spaces[id.0 as usize]
            .take()
            .expect("an address space that exists")
            .it
    }

    #[must_use]
    pub fn get(&self, id: SpaceId) -> &S {
        &self.space(id).it
    }

    /// Whether the pool is empty, so that [`add`](Self::add) needs
    /// [`grow`](Self::grow) first.
    #[must_use]
    pub fn needs_record(&self, id: SpaceId) -> bool {
        self.space(id).pool == NONE
    }

    /// Put one more record in the pool. The process pays [`RECORD_COST`] for
    /// it. False without memory.
    pub fn grow(&mut self, id: SpaceId) -> bool {
        let r = match self.index(self.free) {
            Some(r) => {
                self.free = self.records[r].links[SPACE].next;
                r
            }
            None => {
                if self.records.len() >= NONE as usize || self.records.try_reserve(1).is_err() {
                    return false;
                }
                self.records.push(Record {
                    space: id.0,
                    pages: Pages { first: 0, count: 0 },
                    serial: 0,
                    links: [UNLINKED; 2],
                });
                self.records.len() - 1
            }
        };
        self.pool(r, id);
        true
    }

    /// Record that `pages`, none of which has a record, were mapped through
    /// the capability `serial`.
    ///
    /// # Panics
    ///
    /// If the pool is empty.
    pub fn add(&mut self, id: SpaceId, pages: Pages, serial: u64) {
        let r = self
            .index(self.space(id).pool)
            .expect("a record in the pool");
        self.space_mut(id).pool = self.records[r].links[SPACE].next;
        self.records[r] = Record {
            space: id.0,
            pages,
            serial,
            links: [UNLINKED; 2],
        };
        self.link(r, SPACE);
        self.link(r, SERIAL);
    }

    /// Whether to remove `pages` needs a record from the pool, because they
    /// are in the middle of a run, of which two will be left.
    #[must_use]
    pub fn splits(&self, id: SpaceId, pages: Pages) -> bool {
        self.of_space(id).any(|r| {
            let p = self.records[r].pages;
            p.first < pages.first && pages.end() < p.end()
        })
    }

    /// The caller unmaps `pages`, whatever is mapped there.
    ///
    /// # Panics
    ///
    /// If it [`splits`](Self::splits) a run and the pool is empty.
    pub fn remove(&mut self, id: SpaceId, pages: Pages) {
        let mut at = self.space(id).first;
        while let Some(r) = self.index(at) {
            at = self.records[r].links[SPACE].next;
            let run = self.records[r].pages;
            if !run.overlaps(pages) {
                continue;
            }
            let before = Pages {
                first: run.first,
                count: pages.first.saturating_sub(run.first),
            };
            let after = Pages {
                first: pages.end(),
                count: run.end().saturating_sub(pages.end()),
            };
            match (before.count > 0, after.count > 0) {
                (false, false) => self.retire(r),
                (true, false) => self.records[r].pages = before,
                (false, true) => self.records[r].pages = after,
                (true, true) => {
                    self.records[r].pages = before;
                    self.add(id, after, self.records[r].serial);
                }
            }
        }
    }

    /// The capability `serial` is gone. `unmap` is called with each run mapped
    /// through it.
    pub fn deleted(&mut self, serial: u64, unmap: &mut dyn FnMut(&S, Pages)) {
        let mut at = self.buckets[bucket(serial)];
        while let Some(r) = self.index(at) {
            at = self.records[r].links[SERIAL].next;
            if self.records[r].serial == serial {
                let record = &self.records[r];
                unmap(self.get(SpaceId(record.space)), record.pages);
                self.retire(r);
            }
        }
    }

    /// The runs mapped in an address space, in no order, and the capability
    /// each was mapped through.
    pub fn mapped(&self, id: SpaceId) -> impl Iterator<Item = (Pages, u64)> + '_ {
        self.of_space(id)
            .map(|r| (self.records[r].pages, self.records[r].serial))
    }

    fn space(&self, id: SpaceId) -> &Space<S> {
        self.spaces[id.0 as usize]
            .as_ref()
            .expect("an address space that exists")
    }

    fn space_mut(&mut self, id: SpaceId) -> &mut Space<S> {
        self.spaces[id.0 as usize]
            .as_mut()
            .expect("an address space that exists")
    }

    fn index(&self, r: u32) -> Option<usize> {
        (r != NONE).then_some(r as usize)
    }

    fn of_space(&self, id: SpaceId) -> impl Iterator<Item = usize> + '_ {
        core::iter::successors(self.index(self.space(id).first), |r| {
            self.index(self.records[*r].links[SPACE].next)
        })
    }

    /// The head of one of the lists record `r` belongs in.
    fn head(&mut self, r: usize, list: usize) -> &mut u32 {
        let record = &self.records[r];
        if list == SPACE {
            let id = SpaceId(record.space);
            &mut self.space_mut(id).first
        } else {
            &mut self.buckets[bucket(record.serial)]
        }
    }

    fn link(&mut self, r: usize, list: usize) {
        let next = core::mem::replace(self.head(r, list), r as u32);
        self.records[r].links[list] = Link { next, prev: NONE };
        if let Some(n) = self.index(next) {
            self.records[n].links[list].prev = r as u32;
        }
    }

    fn unlink(&mut self, r: usize, list: usize) {
        let Link { next, prev } = self.records[r].links[list];
        match self.index(prev) {
            Some(p) => self.records[p].links[list].next = next,
            None => *self.head(r, list) = next,
        }
        if let Some(n) = self.index(next) {
            self.records[n].links[list].prev = prev;
        }
    }

    /// Give a record that is in use back to its address space's pool.
    fn retire(&mut self, r: usize) {
        self.unlink(r, SPACE);
        self.unlink(r, SERIAL);
        self.pool(r, SpaceId(self.records[r].space));
    }

    fn pool(&mut self, r: usize, id: SpaceId) {
        let next = core::mem::replace(&mut self.space_mut(id).pool, r as u32);
        let record = &mut self.records[r];
        record.space = id.0;
        record.links = [Link { next, prev: NONE }, UNLINKED];
    }

    /// Check that every record is in the lists it belongs in, and in no other.
    ///
    /// # Panics
    ///
    /// If not.
    pub fn assert_invariants(&self) {
        let mut seen = 0;
        let mut in_use = 0;
        for (i, _) in self.spaces.iter().enumerate().filter(|(_, s)| s.is_some()) {
            let id = SpaceId(i as u32);
            let mut prev = NONE;
            for r in self.of_space(id) {
                let record = &self.records[r];
                assert_eq!(record.space, id.0);
                assert_eq!(record.links[SPACE].prev, prev);
                assert!(record.pages.count > 0);
                assert!(
                    self.of_space(id)
                        .all(|o| o == r || !self.records[o].pages.overlaps(record.pages))
                );
                prev = r as u32;
                in_use += 1;
            }
            seen += self.length(self.space(id).pool, SPACE);
        }
        let mut chained = 0;
        for (b, first) in self.buckets.iter().enumerate() {
            let mut at = *first;
            let mut prev = NONE;
            while let Some(r) = self.index(at) {
                assert_eq!(bucket(self.records[r].serial), b);
                assert_eq!(self.records[r].links[SERIAL].prev, prev);
                prev = at;
                at = self.records[r].links[SERIAL].next;
                chained += 1;
            }
        }
        assert_eq!(in_use, chained);
        assert_eq!(
            seen + in_use + self.length(self.free, SPACE),
            self.records.len()
        );
    }

    fn length(&self, first: u32, list: usize) -> usize {
        core::iter::successors(self.index(first), |r| {
            self.index(self.records[*r].links[list].next)
        })
        .count()
    }
}
