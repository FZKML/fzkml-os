//! The split queue (VirtIO 1.2, 2.7).
//!
//! What is in flight is recorded here, in the driver's own memory. The
//! device can write to the rings, so nothing read from them is believed
//! before it is checked against that record.

use crate::Platform;

const NEXT: u16 = 1;
const WRITABLE: u16 = 2;
/// Asks the device not to interrupt, for a driver that polls.
const NO_INTERRUPT: u16 = 1;
const FREE: u16 = u16::MAX;

/// One piece of the DMA buffer in a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub offset: usize,
    pub len: u32,
    /// The device writes to it. These come after the ones it reads.
    pub writable: bool,
}

/// The device broke the queue's rules; the queue must not be used again
/// before the device is reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

/// A finished request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Done {
    /// What [`Queue::submit`] returned for it.
    pub token: u16,
    /// Bytes the device says it wrote; at most what the request allowed.
    pub written: u32,
}

/// A queue of `N` descriptors, a power of two, at a fixed place in the DMA
/// buffer.
#[derive(Debug)]
pub struct Queue<const N: usize> {
    base: usize,
    /// Which request each descriptor belongs to: the token, or [`FREE`].
    owner: [u16; N],
    /// Bytes the device may write, for each token in flight.
    writable: [u32; N],
    in_flight: u16,
    available: u16,
    used: u16,
    broken: bool,
}

impl<const N: usize> Queue<N> {
    const AVAILABLE: usize = 16 * N;
    const USED: usize = (Self::AVAILABLE + 6 + 2 * N).next_multiple_of(4);
    /// Bytes of DMA memory it needs, aligned to 16.
    pub const BYTES: usize = (Self::USED + 6 + 8 * N).next_multiple_of(16);
    const VALID: () = assert!(N.is_power_of_two() && N <= 1024);

    /// Clear the queue's memory. `base` is a multiple of 16. The device must
    /// be reset, or not know this queue yet. `interrupts` says whether the
    /// device may interrupt when it finishes a request.
    pub fn new(p: &mut dyn Platform, base: usize, interrupts: bool) -> Self {
        const { Self::VALID }
        assert!(base.is_multiple_of(16) && base + Self::BYTES <= p.dma_len());
        for i in (0..Self::BYTES).step_by(16) {
            p.dma_write(base + i, &[0; 16]);
        }
        if !interrupts {
            p.dma_write(base + Self::AVAILABLE, &NO_INTERRUPT.to_le_bytes());
        }
        Self {
            base,
            owner: [FREE; N],
            writable: [0; N],
            in_flight: 0,
            available: 0,
            used: 0,
            broken: false,
        }
    }

    /// The descriptor table, the driver's ring and the device's ring.
    pub(crate) fn addresses(&self, p: &dyn Platform) -> [u64; 3] {
        [0, Self::AVAILABLE, Self::USED].map(|o| p.dma_address() + (self.base + o) as u64)
    }

    /// Requests the device has not answered.
    #[must_use]
    pub fn in_flight(&self) -> u16 {
        self.in_flight
    }

    /// The token the next [`Queue::submit`] returns, so that a caller can
    /// keep one buffer for each. `None` if the queue is full.
    #[must_use]
    pub fn next_token(&self) -> Option<u16> {
        let first = self.owner.iter().position(|o| *o == FREE)?;
        (!self.broken).then_some(first as u16)
    }

    /// Offer a request to the device; it still has to be told. `None` if
    /// there are not enough free descriptors, and nothing has changed then.
    ///
    /// The segments' memory belongs to the device until [`Queue::pop`]
    /// returns this token.
    pub fn submit(&mut self, p: &mut dyn Platform, segments: &[Segment]) -> Option<u16> {
        let free = self.owner.iter().filter(|o| **o == FREE).count();
        if self.broken || segments.is_empty() || segments.len() > free {
            return None;
        }
        assert!(segments.windows(2).all(|w| !w[0].writable || w[1].writable));
        let next_free = |owner: &[u16; N]| owner.iter().position(|o| *o == FREE);
        let first = next_free(&self.owner)?;
        let (token, mut index) = (first as u16, first);
        self.writable[first] = 0;
        for (i, s) in segments.iter().enumerate() {
            assert!(s.len > 0 && s.offset + s.len as usize <= p.dma_len());
            self.owner[index] = token;
            if s.writable {
                self.writable[first] = self.writable[first].saturating_add(s.len);
            }
            let next = if i + 1 < segments.len() {
                next_free(&self.owner)
            } else {
                None
            };
            let flags =
                if next.is_some() { NEXT } else { 0 } | if s.writable { WRITABLE } else { 0 };
            let mut d = [0; 16];
            d[..8].copy_from_slice(&(p.dma_address() + s.offset as u64).to_le_bytes());
            d[8..12].copy_from_slice(&s.len.to_le_bytes());
            d[12..14].copy_from_slice(&flags.to_le_bytes());
            d[14..].copy_from_slice(&(next.unwrap_or(0) as u16).to_le_bytes());
            p.dma_write(self.base + 16 * index, &d);
            index = next.unwrap_or(index);
        }
        let ring = self.base + Self::AVAILABLE;
        let slot = usize::from(self.available) % N;
        p.dma_write(ring + 4 + 2 * slot, &token.to_le_bytes());
        self.available = self.available.wrapping_add(1);
        self.in_flight += 1;
        p.dma_store(ring + 2, self.available);
        Some(token)
    }

    /// Take one finished request, if there is one.
    pub fn pop(&mut self, p: &mut dyn Platform) -> Result<Option<Done>, Broken> {
        if self.broken {
            return Err(Broken);
        }
        let ring = self.base + Self::USED;
        let finished = p.dma_load(ring + 2).wrapping_sub(self.used);
        if finished == 0 {
            return Ok(None);
        }
        let slot = usize::from(self.used) % N;
        let mut entry = [0; 8];
        p.dma_read(ring + 4 + 8 * slot, &mut entry);
        let [a, b, c, d, len @ ..] = entry;
        let (id, written) = (u32::from_le_bytes([a, b, c, d]), u32::from_le_bytes(len));
        let known = usize::try_from(id)
            .ok()
            .filter(|i| *i < N && self.owner[*i] == *i as u16);
        let (true, Some(first)) = (finished <= self.in_flight, known) else {
            self.broken = true;
            return Err(Broken);
        };
        if written > self.writable[first] {
            self.broken = true;
            return Err(Broken);
        }
        let token = first as u16;
        for owner in &mut self.owner {
            if *owner == token {
                *owner = FREE;
            }
        }
        self.used = self.used.wrapping_add(1);
        self.in_flight -= 1;
        Ok(Some(Done { token, written }))
    }
}
