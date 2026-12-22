//! Physical frame allocator: ADR 0006, "Physical frame allocator".
//!
//! [ADR 0006](../../../docs/adr/0006-memory.md) is the specification. This
//! crate holds the part of KOS-203 that does not touch hardware:
//!
//! - [`RegionList`] turns a BootInfo memory map (ADR 0003) into the sorted,
//!   disjoint, page-aligned list of free physical ranges the allocator is
//!   built from: `Usable` entries only, minus memory below 1 MiB, minus
//!   whatever else the kernel excludes, clipped at 64 TiB;
//! - [`FrameAllocator`] is a binary buddy allocator over those ranges, with
//!   orders `0..=`[`MAX_ORDER`], blocks aligned to their size in physical
//!   address, eager merging, checked frees, and [`Stats`].
//!
//! The crate never reads or writes the memory it manages. It deals in
//! physical addresses only. Its state is a set of bitmaps in a `&mut [u64]`
//! that the caller provides ([`FrameAllocator::storage_words`] says how
//! big), so it needs no `alloc` and no `unsafe` code, and the same code runs
//! in the kernel and in host tests.
//!
//! The crate is `no_std` and builds for `x86_64-unknown-none` and the host.
#![no_std]
#![warn(missing_docs)]

mod buddy;
mod region;

pub use buddy::{AddError, AllocError, BuildError, FrameAllocator, FreeBlocks, FreeError, Stats};
pub use region::{Region, RegionError, RegionList};

/// Frame size: 4 KiB (ADR 0003).
pub const PAGE_SIZE: u64 = fzkml_boot_info::PAGE_SIZE;

/// Largest block order. A block of order `k` is `2^k` frames, so the
/// largest block is 4 MiB (ADR 0006, open question M1).
pub const MAX_ORDER: u8 = 10;

/// Number of orders, `0..=MAX_ORDER`.
pub const ORDERS: usize = MAX_ORDER as usize + 1;

/// Physical memory at or above this address (64 TiB) is not managed: the
/// kernel's physmap stops here (ADR 0006, "Virtual layout").
pub const PHYS_LIMIT: u64 = 1 << 46;

/// Physical memory below this address (1 MiB) is never handed out: it is
/// kept for the application-processor trampoline, and it keeps physical
/// address 0 out of the allocator (ADR 0006).
pub const LOW_MEMORY_END: u64 = 0x10_0000;

/// Bytes in a block of `order`.
pub const fn block_bytes(order: u8) -> u64 {
    PAGE_SIZE << order
}
