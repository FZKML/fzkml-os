//! The heap's books: a buddy allocator over numbered blocks.
//!
//! It decides which blocks to hand out and never touches the memory, so it has
//! no unsafe code and a service that writes out of bounds cannot corrupt it
//! from inside the heap. `heap.rs` turns block numbers into pointers.
//!
//! A piece of order `k` is `2^k` blocks at a multiple of `2^k`. Allocating and
//! freeing take at most [`ORDERS`] steps. All-zero books are valid and empty,
//! so a heap costs nothing in the image file.

/// Bytes in a block, the smallest allocation.
pub const BLOCK: usize = 64;
/// Orders 0 to 23: at most 2^24 - 1 blocks, just under 1 GiB.
pub const ORDERS: usize = 24;
/// Most blocks a heap can have.
pub const MAX_BLOCKS: usize = (1 << ORDERS) - 1;

const LINK: u32 = MAX_BLOCKS as u32;
const FREE: u32 = 1 << 5;
const USED: u32 = 1 << 6;

/// What is known of one block. Only a piece's first block says anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    /// Low 24 bits: the next free piece of this order, plus one. High 8: the
    /// order, and [`FREE`] or [`USED`].
    next: u32,
    /// The previous one, plus one.
    prev: u32,
}

impl Node {
    /// Nothing.
    pub const EMPTY: Node = Node { next: 0, prev: 0 };

    fn tag(self) -> u32 {
        self.next >> 24
    }
}

/// The allocator's state, apart from its table of a [`Node`] per block.
#[derive(Clone, Debug)]
pub struct Buddy {
    ready: bool,
    /// The first free piece of each order, plus one.
    heads: [u32; ORDERS],
    used: usize,
    peak: usize,
}

/// A piece that was not handed out, or not with this size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadFree;

impl Buddy {
    /// Books for a heap that was never used.
    #[must_use]
    pub const fn new() -> Buddy {
        Buddy {
            ready: false,
            heads: [0; ORDERS],
            used: 0,
            peak: 0,
        }
    }

    /// The order of the pieces for `size` bytes aligned to `align`, if there
    /// can be any.
    #[must_use]
    pub fn order(size: usize, align: usize) -> Option<usize> {
        let blocks = size.max(align).div_ceil(BLOCK).max(1);
        let order = blocks.checked_next_power_of_two()?.trailing_zeros() as usize;
        (order < ORDERS).then_some(order)
    }

    /// Blocks in use, and the most there have been.
    #[must_use]
    pub fn usage(&self) -> (usize, usize) {
        (self.used, self.peak)
    }

    /// The first block of a free piece of `order`, now in use. `table` is the
    /// same one in every call.
    pub fn alloc(&mut self, table: &mut [Node], order: usize) -> Option<usize> {
        self.prepare(table);
        let from = (order..ORDERS).find(|&k| self.heads[k] != 0)?;
        let block = self.heads[from] as usize - 1;
        self.unlink(table, block, from);
        for k in (order..from).rev() {
            self.link(table, block + (1 << k), k);
        }
        table[block].next = (USED | order as u32) << 24;
        self.used += 1 << order;
        self.peak = self.peak.max(self.used);
        Some(block)
    }

    /// Take back what [`alloc`](Self::alloc) returned for `order`.
    pub fn free(&mut self, table: &mut [Node], block: usize, order: usize) -> Result<(), BadFree> {
        if !self.ready || table.get(block).ok_or(BadFree)?.tag() != USED | order as u32 {
            return Err(BadFree);
        }
        table[block] = Node::EMPTY;
        self.used -= 1 << order;
        let (mut block, mut order) = (block, order);
        while order + 1 < ORDERS {
            let other = block ^ (1 << order);
            if table.get(other).map(|n| n.tag()) != Some(FREE | order as u32) {
                break;
            }
            self.unlink(table, other, order);
            block &= other;
            order += 1;
        }
        self.link(table, block, order);
        Ok(())
    }

    /// On first use, make the whole table free: the largest aligned pieces
    /// that fit, from the start.
    fn prepare(&mut self, table: &mut [Node]) {
        if self.ready {
            return;
        }
        self.ready = true;
        let blocks = table.len().min(MAX_BLOCKS);
        let mut at = 0;
        while at < blocks {
            let fits = (blocks - at).ilog2();
            let order = fits.min(at.trailing_zeros()) as usize;
            self.link(table, at, order);
            at += 1 << order;
        }
    }

    fn link(&mut self, table: &mut [Node], block: usize, order: usize) {
        let first = self.heads[order];
        table[block] = Node {
            next: (FREE | order as u32) << 24 | first,
            prev: 0,
        };
        if first != 0 {
            table[first as usize - 1].prev = block as u32 + 1;
        }
        self.heads[order] = block as u32 + 1;
    }

    fn unlink(&mut self, table: &mut [Node], block: usize, order: usize) {
        let node = core::mem::replace(&mut table[block], Node::EMPTY);
        let next = node.next & LINK;
        if node.prev == 0 {
            self.heads[order] = next;
        } else {
            let before = &mut table[node.prev as usize - 1];
            before.next = before.next & !LINK | next;
        }
        if next != 0 {
            table[next as usize - 1].prev = node.prev;
        }
    }
}

impl Default for Buddy {
    fn default() -> Self {
        Self::new()
    }
}
