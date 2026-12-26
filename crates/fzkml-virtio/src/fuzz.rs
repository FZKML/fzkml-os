//! A model block device that can lie, shared by the cargo-fuzz target and
//! `tests/device.rs`.
//!
//! The model follows the standard until a [`Lie`] changes one of its answers.
//! It checks the driver too: an access outside the structures or the DMA
//! buffer, a request at the wrong place or a use of the device after it was
//! given up is a panic.

use crate::block::{Block, BlockError, DATA};
use crate::queue::Queue;
use crate::transport::Layout;
use crate::{Error, Platform};
use fzkml_pci::{Address, Bar, ConfigSpace, Function, MAX_BARS, Space};

const DISK: usize = 16 * 512;
const DMA: usize = DATA + 4 * 512;
const DMA_ADDRESS: u64 = 0x7_0000_0000;
const QUEUE_ENTRIES: u64 = 4;
/// Where the model keeps its structures in BAR 4.
const COMMON: u64 = 0;
const NOTIFY: u64 = 0x100;
const CONFIG: u64 = 0x200;

/// One wrong answer. `after` counts the answers of that kind to give
/// correctly first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lie {
    /// Replace what one register read returns. Offsets are in BAR 4.
    Register { offset: u16, after: u8, value: u32 },
    /// Replace the used ring's index after a request.
    UsedIndex { after: u8, value: u16 },
    /// Replace the finished request's ID.
    UsedId { after: u8, value: u32 },
    /// Replace the bytes it says it wrote.
    UsedLen { after: u8, value: u32 },
    /// Replace the request's status.
    Status { after: u8, value: u8 },
    /// Say that the request is finished without having done anything.
    Skipped { after: u8 },
    /// Do not answer this request or any later one.
    Silent { after: u8 },
    /// Vanish when told about this request.
    Pulled { after: u8 },
    /// Vanish: every register reads as this from now on.
    Removed { after: u8, reads: u32 },
}

/// The model device, its disk and the driver's DMA buffer.
#[derive(Debug)]
pub struct Model {
    pub disk: [u8; DISK],
    pub features: u64,
    /// The device's own configuration structure.
    pub config: [u8; 60],
    pub lie: Option<Lie>,
    /// Requests that reached the device.
    pub requests: u32,
    /// Every access to a register or wait, to bound the work.
    pub steps: u32,
    /// Interrupts the device raised.
    pub interrupts: u32,
    /// Entries in its MSI-X table.
    pub vectors: u16,
    vector: u16,
    dma: [u8; DMA],
    seen: u8,
    gone: Option<u32>,
    status: u32,
    selected: [u32; 2],
    accepted: u64,
    size: u32,
    enabled: bool,
    rings: [u64; 3],
    used: u16,
    taken: u16,
}

impl Default for Model {
    fn default() -> Self {
        let mut config = [0; 60];
        config[..8].copy_from_slice(&(DISK as u64 / 512).to_le_bytes());
        config[20..24].copy_from_slice(&512u32.to_le_bytes());
        config[32] = 1;
        let mut disk = [0; DISK];
        for (i, b) in disk.iter_mut().enumerate() {
            *b = (i / 512 * 31 + i) as u8;
        }
        Self {
            disk,
            // Version 1, and some features the driver must leave alone.
            features: crate::block::FEATURES & !(1 << 5 | 1 << 1)
                | 1 << 32
                | 1 << 28
                | 1 << 12
                | 1 << 34,
            config,
            lie: None,
            requests: 0,
            steps: 0,
            interrupts: 0,
            vectors: 1,
            vector: 0xFFFF,
            dma: [0xA5; DMA],
            seen: 0,
            gone: None,
            status: 0,
            selected: [0; 2],
            accepted: 0,
            size: 256,
            enabled: false,
            rings: [0; 3],
            used: 0,
            taken: 0,
        }
    }
}

impl Model {
    /// A device that tells this lie.
    #[must_use]
    pub fn with(lie: Lie) -> Self {
        Self {
            lie: Some(lie),
            ..Self::default()
        }
    }

    /// The layout a driver would find in this device's capabilities.
    pub fn layout(&self) -> Result<Layout, Error> {
        let (f, bars) = place();
        Layout::find(&mut Capabilities(CAPABILITIES), &f, &bars)
    }

    /// Whether the current lie is due, counting one answer of its kind.
    fn due(&mut self, after: u8) -> bool {
        self.seen = self.seen.saturating_add(1);
        self.seen == after.saturating_add(1)
    }

    /// Something of the DMA buffer, by device address.
    fn at(&self, address: u64, len: usize) -> usize {
        let offset = usize::try_from(address.checked_sub(DMA_ADDRESS).expect("below the buffer"))
            .expect("in the buffer");
        assert!(offset + len <= DMA, "past the buffer");
        offset
    }

    fn word(&self, address: u64) -> u16 {
        let o = self.at(address, 2);
        u16::from_le_bytes([self.dma[o], self.dma[o + 1]])
    }

    fn serve(&mut self) {
        let [table, available, used] = self.rings;
        while self.word(available + 2) != self.taken {
            if let Some(Lie::Silent { after }) = self.lie
                && self.requests >= after.into()
            {
                return;
            }
            let slot = u64::from(self.taken) % QUEUE_ENTRIES;
            let head = self.word(available + 4 + 2 * slot);
            self.taken = self.taken.wrapping_add(1);
            self.requests += 1;

            let (mut next, mut parts, mut n) = (Some(head), [(0, 0, false); 3], 0);
            while let Some(i) = next {
                assert!(u64::from(i) < QUEUE_ENTRIES && n < 3);
                let o = self.at(table + 16 * u64::from(i), 16);
                let d: [u8; 16] = self.dma[o..o + 16].try_into().expect("16 bytes");
                let address = u64::from_le_bytes(d[..8].try_into().expect("8 bytes"));
                let len = u32::from_le_bytes(d[8..12].try_into().expect("4 bytes")) as usize;
                parts[n] = (self.at(address, len), len, d[12] & 2 != 0);
                n += 1;
                next = (d[12] & 1 != 0).then(|| u16::from_le_bytes([d[14], d[15]]));
            }
            let (header, header_len, w) = parts[0];
            assert!(header_len == 16 && !w && n >= 2);
            let kind = self.dma[header];
            let sector: [u8; 8] = self.dma[header + 8..header + 16]
                .try_into()
                .expect("8 bytes");
            let from = u64::from_le_bytes(sector) as usize * 512;
            let mut written = 1;
            let skip = matches!(self.lie, Some(Lie::Skipped { after }) if self.requests == u32::from(after) + 1);
            match kind {
                _ if skip => {}
                0 | 1 => {
                    let (data, len, writable) = parts[1];
                    assert!(n == 3 && writable == (kind == 0) && from + len <= DISK);
                    if kind == 0 {
                        self.dma[data..data + len].copy_from_slice(&self.disk[from..from + len]);
                        written += len as u32;
                    } else {
                        self.disk[from..from + len].copy_from_slice(&self.dma[data..data + len]);
                    }
                }
                4 => assert!(n == 2 && from == 0),
                k => panic!("request type {k}"),
            }
            let (status, status_len, writable) = parts[n - 1];
            assert!(status_len == 1 && writable);
            if !skip {
                self.dma[status] = 0;
            }

            let slot = u64::from(self.used) % QUEUE_ENTRIES;
            self.used = self.used.wrapping_add(1);
            let (mut id, mut index) = (u32::from(head), self.used);
            let lie = self.lie;
            match lie {
                Some(Lie::UsedId { after, value }) if self.due(after) => id = value,
                Some(Lie::UsedLen { after, value }) if self.due(after) => written = value,
                Some(Lie::UsedIndex { after, value }) if self.due(after) => index = value,
                Some(Lie::Status { after, value }) if self.due(after) => self.dma[status] = value,
                _ => {}
            }
            let o = self.at(used + 4 + 8 * slot, 8);
            self.dma[o..o + 4].copy_from_slice(&id.to_le_bytes());
            self.dma[o + 4..o + 8].copy_from_slice(&written.to_le_bytes());
            let o = self.at(used + 2, 2);
            self.dma[o..o + 2].copy_from_slice(&index.to_le_bytes());
            if self.word(available) & 1 == 0 && self.vector != 0xFFFF {
                self.interrupts += 1;
            }
        }
    }
}

impl Platform for Model {
    fn read(&mut self, bar: u8, offset: u64, bytes: u8) -> u32 {
        self.steps += 1;
        assert!(bar == 4 && offset.is_multiple_of(bytes.into()));
        if let Some(Lie::Removed { after, reads }) = self.lie
            && self.due(after)
        {
            self.gone = Some(reads);
        }
        let mask = if bytes == 4 {
            u32::MAX
        } else {
            (1 << (8 * bytes)) - 1
        };
        if let Some(reads) = self.gone {
            return reads & mask;
        }
        let half = |v: u64, select: u32| {
            if select < 2 {
                (v >> (32 * select)) as u32
            } else {
                0
            }
        };
        let mut value = match offset {
            0x04 => half(self.features, self.selected[0]),
            0x12 => 1,
            0x14 => self.status,
            0x15 => 0,
            0x18 => self.size,
            0x1A => self.vector.into(),
            0x1C => self.enabled.into(),
            0x1E => 0,
            CONFIG.. if bytes == 1 && offset < CONFIG + 60 => {
                self.config[(offset - CONFIG) as usize].into()
            }
            _ => panic!("a read of register {offset:#x}"),
        };
        if let Some(Lie::Register {
            offset: o,
            after,
            value: v,
        }) = self.lie
            && u64::from(o) == offset
            && self.due(after)
        {
            value = v & mask;
        }
        value
    }

    fn write(&mut self, bar: u8, offset: u64, bytes: u8, value: u32) {
        self.steps += 1;
        assert!(bar == 4 && offset.is_multiple_of(bytes.into()));
        if self.gone.is_some() {
            return;
        }
        match offset - COMMON {
            0x00 => self.selected[0] = value,
            0x08 => self.selected[1] = value,
            0x0C => {
                let shift = 32 * self.selected[1];
                self.accepted = self.accepted & !(0xFFFF_FFFF << shift) | u64::from(value) << shift;
            }
            0x14 if value == 0 => {
                self.status = 0;
                self.enabled = false;
                (self.used, self.taken, self.accepted) = (0, 0, 0);
                (self.size, self.vector) = (256, 0xFFFF);
            }
            0x14 => {
                self.status = value;
                if self.accepted & !self.features != 0 || self.accepted >> 32 & 1 == 0 {
                    self.status &= !8;
                }
            }
            0x16 => assert_eq!(value, 0),
            0x18 => self.size = value,
            0x1A => {
                assert!(!self.enabled, "a vector is set before the queue");
                self.vector = if value < self.vectors.into() {
                    value as u16
                } else {
                    0xFFFF
                };
            }
            0x1C => {
                assert_eq!((value, self.size), (1, QUEUE_ENTRIES as u32));
                self.enabled = true;
            }
            o @ 0x20..0x38 => {
                let (i, high) = ((o - 0x20) as usize / 8, o % 8 == 4);
                let old = self.rings[i];
                self.rings[i] = if high {
                    old & 0xFFFF_FFFF | u64::from(value) << 32
                } else {
                    old & !0xFFFF_FFFF | u64::from(value)
                };
            }
            NOTIFY => {
                assert!(self.enabled && value == 0 && self.status & 4 != 0);
                if let Some(Lie::Pulled { after }) = self.lie
                    && self.due(after)
                {
                    self.gone = Some(u32::MAX);
                    return;
                }
                self.serve();
            }
            // Another queue's doorbell: where the device said this one is. The
            // driver cannot know better, and gets no answer.
            0x102..CONFIG => {}
            _ => panic!("a write to register {offset:#x}"),
        }
    }

    fn dma_address(&self) -> u64 {
        DMA_ADDRESS
    }

    fn dma_len(&self) -> usize {
        DMA
    }

    fn dma_read(&mut self, offset: usize, out: &mut [u8]) {
        out.copy_from_slice(&self.dma[offset..offset + out.len()]);
    }

    fn dma_write(&mut self, offset: usize, bytes: &[u8]) {
        self.dma[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    fn dma_load(&mut self, offset: usize) -> u16 {
        u16::from_le_bytes([self.dma[offset], self.dma[offset + 1]])
    }

    fn dma_store(&mut self, offset: usize, value: u16) {
        self.dma_write(offset, &value.to_le_bytes());
    }

    fn wait(&mut self, attempt: u32) -> bool {
        self.steps += 1;
        attempt < 10
    }
}

/// Configuration space of one function, read only.
struct Capabilities([u8; 256]);

impl ConfigSpace for Capabilities {
    fn read32(&mut self, _: Address, offset: u16) -> u32 {
        let o = usize::from(offset);
        self.0
            .get(o..o + 4)
            .map_or(u32::MAX, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn write32(&mut self, _: Address, _: u16, _: u32) {
        panic!("finding the structures only reads");
    }
}

/// Three vendor capabilities, laid out as QEMU does.
const CAPABILITIES: [u8; 256] = {
    let mut c = [0; 256];
    c[6] = 0x10;
    c[0x34] = 0x40;
    let entries = [
        (0x40, 0x50, 16, 1, COMMON, 0x38),
        (0x50, 0x64, 20, 2, NOTIFY, 0x100),
        (0x64, 0, 16, 4, CONFIG, 0x3C),
    ];
    let mut i = 0;
    while i < entries.len() {
        let (at, next, bytes, kind, offset, length) = entries[i];
        c[at] = 0x09;
        c[at + 1] = next;
        c[at + 2] = bytes;
        c[at + 3] = kind;
        c[at + 4] = 4;
        c[at + 8] = offset as u8;
        c[at + 9] = (offset >> 8) as u8;
        c[at + 12] = length as u8;
        c[at + 13] = (length >> 8) as u8;
        i += 1;
    }
    c[0x60] = 4;
    c
};

fn place() -> (Function, [Option<Bar>; MAX_BARS]) {
    let f = Function {
        at: Address {
            bus: 0,
            device: 1,
            function: 0,
        },
        vendor: crate::transport::VENDOR,
        device: crate::block::DEVICE_IDS[0],
        class: 0x01_0000,
        revision: 1,
        bridge: None,
        bar_registers: 6,
    };
    let mut bars = [None; MAX_BARS];
    bars[4] = Some(Bar {
        index: 4,
        space: Space::Memory {
            wide: true,
            prefetchable: true,
        },
        address: 0xC000_0000,
        size: 0x4000,
    });
    (f, bars)
}

/// The capabilities as they are, or with some bytes changed.
pub fn find(changes: &[(u8, u8)]) -> Result<Layout, Error> {
    let mut c = CAPABILITIES;
    for (at, value) in changes {
        c[usize::from(*at)] = *value;
    }
    let (f, bars) = place();
    Layout::find(&mut Capabilities(c), &f, &bars)
}

/// Decode a lie, a configuration and some requests from `data`, run them, and
/// check what must hold whatever the device does.
pub fn run(data: &[u8]) {
    let (head, rest) = data.split_at(data.len().min(12));
    let mut h = [0; 12];
    h[..head.len()].copy_from_slice(head);
    let value = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
    let after = h[1] % 64;
    let mut m = Model {
        lie: match h[0] % 10 {
            0 => None,
            1 => Some(Lie::Register {
                // One of the registers the driver reads.
                offset: match h[2] % 8 {
                    _ if h[2] == 0xFA => 0x1A,
                    0 => 0x04,
                    1 => 0x12,
                    2 => 0x14,
                    3 => 0x15,
                    4 => 0x18,
                    5 => 0x1C,
                    6 => 0x1E,
                    _ => CONFIG as u16 + u16::from(h[3] % 60),
                },
                after,
                value,
            }),
            2 => Some(Lie::UsedIndex {
                after,
                value: value as u16,
            }),
            3 => Some(Lie::UsedId { after, value }),
            4 => Some(Lie::UsedLen { after, value }),
            5 => Some(Lie::Status { after, value: h[4] }),
            6 => Some(Lie::Silent { after }),
            8 => Some(Lie::Skipped { after }),
            9 => Some(Lie::Pulled { after }),
            _ => Some(Lie::Removed {
                after: h[1],
                reads: if h[2] & 1 == 0 { u32::MAX } else { 0 },
            }),
        },
        ..Model::default()
    };
    // Up to four bytes of the capabilities changed.
    let mut changes = [(0, CAPABILITIES[0]); 2];
    for (c, b) in changes.iter_mut().zip(h[8..].as_chunks::<2>().0) {
        if b[0] >= 0x40 {
            *c = (b[0], b[1]);
        }
    }
    let _ = find(&changes);

    let layout = m.layout().expect("the model's own layout is valid");
    let vector = (h[3] & 0x80 != 0).then_some(0);
    let Ok(mut disk) = Block::start(&mut m, layout, vector) else {
        assert!(m.gone.is_some() || m.status == 0, "it was told to reset");
        return;
    };
    let info = disk.info();
    assert!(info.block_size.is_power_of_two() && info.max_transfer as usize <= DMA - DATA);
    let mut gone = false;
    let mut buffer = [0; DMA];
    for r in rest.as_chunks::<3>().0.iter().take(64) {
        let (first, len) = (u64::from(r[1]), usize::from(r[2] % 6) * 512);
        let sent = m.requests;
        m.steps = 0;
        let result = match r[0] % 3 {
            // The model's own disk ends at 16 sectors. A device that lies
            // about its size gets requests past that; not this model.
            _ if (first + 5) * u64::from(info.block_size) > DISK as u64 => continue,
            0 => {
                buffer.fill(0x5A);
                let result = disk.read(&mut m, first, &mut buffer[..len]);
                let from = (first * u64::from(info.block_size)) as usize;
                match result {
                    Ok(()) => assert!(buffer[..len] == m.disk[from..from + len]),
                    Err(_) => assert!(buffer.iter().all(|b| *b == 0x5A)),
                }
                result
            }
            1 => disk.write(&mut m, first, &[r[0]; DMA][..len]),
            _ => disk.flush(&mut m),
        };
        assert!(m.steps < 64, "a request ends");
        match result {
            Err(BlockError::Range | BlockError::ReadOnly) => assert_eq!(m.requests, sent),
            Err(BlockError::Gone) => gone = true,
            _ => assert!(!gone, "a device that was given up is used again"),
        }
        if gone && m.requests != sent {
            // Only the request that failed may have reached it.
            assert_eq!(m.requests, sent + 1);
        }
    }
    assert!(vector.is_some() || m.interrupts == 0);

    // A device that was given up may be reset and started again. What a new
    // driver reads then is on the disk, whatever went on before.
    if gone && layout.reset(&mut m).is_ok() {
        m.steps = 0;
        if let Ok(mut disk) = Block::start(&mut m, layout, vector)
            && disk.read(&mut m, 0, &mut buffer[..512]).is_ok()
        {
            assert!(buffer[..512] == m.disk[..512]);
        }
        assert!(m.steps < 256);
    }
}

/// Bytes a queue of four needs, for the tests.
pub const QUEUE_BYTES: usize = Queue::<4>::BYTES;
