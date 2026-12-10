//! 4-level page tables built in a pool of physical pages the caller owns.
//! The pool is a byte slice at a known physical address, so building the
//! tables is ordinary safe code; only loading CR3 is not.

pub(crate) const PRESENT: u64 = 1;
pub(crate) const WRITABLE: u64 = 1 << 1;
const HUGE: u64 = 1 << 7;
pub(crate) const NO_EXECUTE: u64 = 1 << 63;
const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;
const PAGE: u64 = 4096;
const LARGE: u64 = 2 << 20;

#[derive(Debug)]
pub(crate) struct Tables<'a> {
    pool: &'a mut [u8],
    pool_phys: u64,
    next: usize,
    pub(crate) root: u64,
}

impl<'a> Tables<'a> {
    /// Use `pool` (physical address `pool_phys`), skipping its first
    /// `skip_pages` pages, and allocate the root table.
    pub(crate) fn new(
        pool: &'a mut [u8],
        pool_phys: u64,
        skip_pages: usize,
    ) -> Result<Self, &'static str> {
        let mut t = Tables {
            pool,
            pool_phys,
            next: skip_pages,
            root: 0,
        };
        t.root = t.page()?;
        Ok(t)
    }

    fn page(&mut self) -> Result<u64, &'static str> {
        let at = self.next * PAGE as usize;
        let page = self
            .pool
            .get_mut(at..at + PAGE as usize)
            .ok_or("page-table pool exhausted")?;
        page.fill(0);
        self.next += 1;
        Ok(self.pool_phys + at as u64)
    }

    fn get(&self, table: u64, index: usize) -> u64 {
        let at = (table - self.pool_phys) as usize + index * 8;
        u64::from_le_bytes(self.pool[at..at + 8].try_into().unwrap_or([0; 8]))
    }

    fn set(&mut self, table: u64, index: usize, value: u64) {
        let at = (table - self.pool_phys) as usize + index * 8;
        self.pool[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    /// The table `index` of `table` points at, created if absent.
    fn next_table(&mut self, table: u64, index: usize) -> Result<u64, &'static str> {
        let e = self.get(table, index);
        if e & PRESENT != 0 {
            if e & HUGE != 0 {
                return Err("page tables: mapping conflicts with a large page");
            }
            return Ok(e & ADDR_MASK);
        }
        let t = self.page()?;
        self.set(table, index, t | PRESENT | WRITABLE);
        Ok(t)
    }

    fn index(virt: u64, level: u32) -> usize {
        ((virt >> (12 + 9 * level)) & 0x1FF) as usize
    }

    fn map_4k(&mut self, virt: u64, phys: u64, flags: u64) -> Result<(), &'static str> {
        let pdpt = self.next_table(self.root, Self::index(virt, 3))?;
        let pd = self.next_table(pdpt, Self::index(virt, 2))?;
        let pt = self.next_table(pd, Self::index(virt, 1))?;
        self.set(pt, Self::index(virt, 0), phys | flags | PRESENT);
        Ok(())
    }

    fn map_2m(&mut self, virt: u64, phys: u64, flags: u64) -> Result<(), &'static str> {
        let pdpt = self.next_table(self.root, Self::index(virt, 3))?;
        let pd = self.next_table(pdpt, Self::index(virt, 2))?;
        if self.get(pd, Self::index(virt, 1)) & PRESENT != 0 {
            return Err("page tables: 2 MiB slot already used");
        }
        self.set(pd, Self::index(virt, 1), phys | flags | PRESENT | HUGE);
        Ok(())
    }

    /// Map physical `start..end` (page-aligned) at `offset + phys`, with
    /// 2 MiB pages where a whole aligned block fits.
    pub(crate) fn map_range(
        &mut self,
        offset: u64,
        start: u64,
        end: u64,
        flags: u64,
    ) -> Result<(), &'static str> {
        let mut p = start;
        while p < end {
            let v = offset.wrapping_add(p);
            if p.is_multiple_of(LARGE) && v.is_multiple_of(LARGE) && end - p >= LARGE {
                self.map_2m(v, p, flags)?;
                p += LARGE;
            } else {
                self.map_4k(v, p, flags)?;
                p += PAGE;
            }
        }
        Ok(())
    }

    /// Map one 4 KiB page.
    pub(crate) fn map_page(
        &mut self,
        virt: u64,
        phys: u64,
        flags: u64,
    ) -> Result<(), &'static str> {
        self.map_4k(virt, phys, flags)
    }
}
