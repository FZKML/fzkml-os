//! The block device (VirtIO 1.2, 5.2), one request at a time (ADR 0009, D5).

use crate::queue::{Queue, Segment};
use crate::transport::{Doorbell, Layout};
use crate::{Error, Platform};

/// PCI device IDs: the modern one, and the one a device that also speaks the
/// old protocol has.
pub const DEVICE_IDS: [u16; 2] = [0x1042, 0x1001];

const SIZE_MAX: u64 = 1 << 1;
const READ_ONLY: u64 = 1 << 5;
const BLOCK_SIZE: u64 = 1 << 6;
const FLUSH: u64 = 1 << 9;
const CACHE_MODE: u64 = 1 << 11;
/// The features this driver uses. Everything else stays off.
pub const FEATURES: u64 = SIZE_MAX | READ_ONLY | BLOCK_SIZE | FLUSH | CACHE_MODE;

const SECTOR: u64 = 512;
const READ: u32 = 0;
const WRITE: u32 = 1;
const FLUSH_CACHE: u32 = 4;

/// A read or a write needs three: header, data and status.
const DESCRIPTORS: usize = 4;
type Requests = Queue<DESCRIPTORS>;
const HEADER: usize = Requests::BYTES;
const STATUS: usize = HEADER + 16;
/// Where the data starts in the DMA buffer; the bytes before it are the
/// driver's own.
pub const DATA: usize = 512;
const _: () = assert!(STATUS < DATA);

/// What the device reports about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    /// Bytes in a block: a power of two, 512 to 65,536.
    pub block_size: u32,
    pub blocks: u64,
    pub read_only: bool,
    /// The device says that a finished write may still be in a volatile
    /// cache until a flush.
    pub write_cache: bool,
    /// The most bytes in one request.
    pub max_transfer: u32,
}

/// Why a request failed. ADR 0009's `BlockError`, less what only a client
/// can see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockError {
    /// Not whole blocks, too long, or past the end. Nothing was sent.
    Range,
    /// A write to a read-only device. Nothing was sent.
    ReadOnly,
    /// The device reported a failure. The blocks of a failed write may hold
    /// old or new data; after a failed flush, every write since the last
    /// good one is in doubt.
    Device,
    /// The device is gone, did not answer in time, or broke the protocol. It
    /// is not used again. A request that was in flight may or may not have
    /// happened, and until the device is reset it may still write to the DMA
    /// buffer.
    Gone,
}

/// A running block device.
#[derive(Debug)]
pub struct Block {
    layout: Layout,
    doorbell: Doorbell,
    queue: Requests,
    info: Info,
    /// The device takes flush requests.
    flush: bool,
    gone: bool,
}

impl Block {
    /// Bring the device up. Bus mastering must be on already. The platform's
    /// whole DMA buffer is used: [`DATA`] bytes, then data.
    ///
    /// With a `vector`, an entry of the MSI-X table that is already set up,
    /// the device interrupts after each request and [`Platform::wait`] may
    /// wait for that. Without one it is polled.
    ///
    /// This also restarts a device that was given up. After an error the
    /// device has been told to reset; only [`Layout::reset`] says whether it
    /// did, and so whether the DMA buffer is free.
    pub fn start(p: &mut dyn Platform, layout: Layout, vector: Option<u16>) -> Result<Self, Error> {
        let started = Self::bring_up(p, layout, vector);
        if started.is_err() {
            layout.abandon(p);
        }
        started
    }

    fn bring_up(p: &mut dyn Platform, layout: Layout, vector: Option<u16>) -> Result<Self, Error> {
        let agreed = layout.negotiate(p, FEATURES)?;
        let has = |feature| agreed & feature != 0;
        let info = info(p, &layout, agreed)?;
        if info.write_cache && !has(FLUSH) {
            // Nothing could ever be made durable.
            return Err(Error::Configuration);
        }
        let queue = Requests::new(p, 0, vector.is_some());
        let doorbell = layout.enable(p, 0, &queue, vector)?;
        layout.start(p)?;
        Ok(Self {
            layout,
            doorbell,
            queue,
            info,
            flush: has(FLUSH),
            gone: false,
        })
    }

    #[must_use]
    pub fn info(&self) -> Info {
        self.info
    }

    /// Read whole blocks from block `first` on. `out` is only written on
    /// success.
    pub fn read(
        &mut self,
        p: &mut dyn Platform,
        first: u64,
        out: &mut [u8],
    ) -> Result<(), BlockError> {
        let sector = self.check(first, out.len())?;
        if self.gone {
            return Err(BlockError::Gone);
        }
        if out.is_empty() {
            return Ok(());
        }
        let written = self.request(p, READ, sector, out.len() as u32)?;
        // The device must say that it filled the buffer and the status:
        // otherwise what is in it is not what is on the disk.
        if written as usize != out.len() + 1 {
            return Err(self.fail());
        }
        p.dma_read(DATA, out);
        Ok(())
    }

    /// Write whole blocks from block `first` on. **Success is not
    /// durability:** only a later [`Block::flush`] is.
    pub fn write(
        &mut self,
        p: &mut dyn Platform,
        first: u64,
        bytes: &[u8],
    ) -> Result<(), BlockError> {
        if self.info.read_only {
            return Err(BlockError::ReadOnly);
        }
        let sector = self.check(first, bytes.len())?;
        if self.gone {
            return Err(BlockError::Gone);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        p.dma_write(DATA, bytes);
        self.request(p, WRITE, sector, bytes.len() as u32)
            .map(|_| ())
    }

    /// Make every write that finished before this durable, as far as the
    /// device's word goes. A device with no volatile cache and no flush
    /// request has nothing to do.
    pub fn flush(&mut self, p: &mut dyn Platform) -> Result<(), BlockError> {
        if !self.flush {
            return if self.gone || !self.layout.running(p) {
                Err(self.fail())
            } else {
                Ok(())
            };
        }
        self.request(p, FLUSH_CACHE, 0, 0).map(|_| ())
    }

    /// Reset the device. On success it no longer touches the DMA buffer.
    pub fn stop(self, p: &mut dyn Platform) -> Result<(), Error> {
        self.layout.reset(p)
    }

    fn check(&self, first: u64, bytes: usize) -> Result<u64, BlockError> {
        let size = u64::from(self.info.block_size);
        let blocks = bytes as u64 / size;
        let ok = (bytes as u64).is_multiple_of(size)
            && bytes <= self.info.max_transfer as usize
            && first
                .checked_add(blocks)
                .is_some_and(|end| end <= self.info.blocks);
        if ok {
            Ok(first * (size / SECTOR))
        } else {
            Err(BlockError::Range)
        }
    }

    fn fail(&mut self) -> BlockError {
        self.gone = true;
        BlockError::Gone
    }

    /// Send one request and wait for it. Returns the bytes the device says
    /// it wrote, the status byte included.
    fn request(
        &mut self,
        p: &mut dyn Platform,
        kind: u32,
        sector: u64,
        bytes: u32,
    ) -> Result<u32, BlockError> {
        if self.gone || !self.layout.running(p) {
            return Err(self.fail());
        }
        let mut header = [0; 17];
        header[..4].copy_from_slice(&kind.to_le_bytes());
        header[8..16].copy_from_slice(&sector.to_le_bytes());
        // The status starts as a value no device writes.
        header[16] = 0xFF;
        p.dma_write(HEADER, &header);
        let part = |offset, len, writable| Segment {
            offset,
            len,
            writable,
        };
        let all = [
            part(HEADER, 16, false),
            part(DATA, bytes, kind == READ),
            part(STATUS, 1, true),
        ];
        let sent = if bytes == 0 {
            self.queue.submit(p, &[all[0], all[2]])
        } else {
            self.queue.submit(p, &all)
        };
        let Some(token) = sent else {
            return Err(self.fail());
        };
        self.doorbell.ring(p);
        let mut attempt = 0;
        let done = loop {
            match self.queue.pop(p) {
                Ok(Some(done)) if done.token == token => break done,
                Ok(None) => {}
                _ => return Err(self.fail()),
            }
            if !self.layout.running(p) || !p.wait(attempt) {
                return Err(self.fail());
            }
            attempt += 1;
        };
        let mut status = [0];
        p.dma_read(STATUS, &mut status);
        match status[0] {
            0 => Ok(done.written),
            // An I/O error, or a request it does not support.
            1 | 2 => Err(BlockError::Device),
            _ => Err(self.fail()),
        }
    }
}

fn info(p: &mut dyn Platform, layout: &Layout, agreed: u64) -> Result<Info, Error> {
    let has = |feature| agreed & feature != 0;
    // The structure may end before a field whose feature is not there.
    let mut raw = [0; 33];
    let bytes = if has(CACHE_MODE) {
        33
    } else if has(BLOCK_SIZE) {
        24
    } else if has(SIZE_MAX) {
        12
    } else {
        8
    };
    layout.device_config(p, &mut raw[..bytes])?;
    let word = |i: usize| u32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
    let sectors = u64::from(word(0)) | u64::from(word(4)) << 32;
    let block_size = if has(BLOCK_SIZE) { word(20) } else { 512 };
    if !block_size.is_power_of_two() || !(512..=65_536).contains(&block_size) {
        return Err(Error::Configuration);
    }
    let room = u32::try_from(p.dma_len().saturating_sub(DATA)).unwrap_or(u32::MAX - 1);
    let largest = if has(SIZE_MAX) {
        word(8).min(room)
    } else {
        room
    };
    let max_transfer = largest / block_size * block_size;
    if max_transfer == 0 {
        return Err(Error::Queue);
    }
    // Sectors that do not fill a block cannot be reached, and the end must
    // be a byte offset that fits.
    let blocks = sectors / (u64::from(block_size) / SECTOR);
    if sectors > u64::MAX / SECTOR {
        return Err(Error::Configuration);
    }
    Ok(Info {
        block_size,
        blocks,
        read_only: has(READ_ONLY),
        write_cache: if has(CACHE_MODE) {
            raw[32] != 0
        } else {
            has(FLUSH)
        },
        max_transfer,
    })
}
