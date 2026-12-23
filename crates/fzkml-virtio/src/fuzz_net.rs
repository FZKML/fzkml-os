//! A model network card that can lie, shared by the cargo-fuzz target `net`
//! and `tests/net.rs`. See [`crate::fuzz`] for the block device's.

use crate::net::{
    BUFFERS, DMA_BYTES, LARGEST_FRAME, Network, NetworkError, SMALLEST_FRAME, Vectors,
};
use crate::{Error, Platform};

const DMA_ADDRESS: u64 = 0x7_0000_0000;
const N: u64 = BUFFERS as u64;
const HEADER: usize = 12;

/// Changes to what the card writes when it delivers or finishes one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lie {
    pub id: Option<u32>,
    pub written: Option<u32>,
    /// Added to the ring's index.
    pub index: u16,
    /// The first two bytes of the frame's header: flags and segmentation.
    pub header: [u8; 2],
}

#[derive(Clone, Copy, Debug, Default)]
struct Side {
    rings: [u64; 3],
    enabled: bool,
    /// The driver's index when it last rang the doorbell. A card need not
    /// look at the ring before that.
    told: u16,
    taken: u16,
    used: u16,
    vector: u16,
}

/// The model card and the driver's DMA buffer. It does nothing by itself:
/// a test moves its frames.
#[derive(Debug)]
pub struct Card {
    pub features: u64,
    /// MAC address, then the link status.
    pub config: [u8; 8],
    /// Every register reads as this.
    pub gone: Option<u32>,
    /// Vanish at this step.
    pub gone_at: Option<u32>,
    pub steps: u32,
    /// Interrupts raised: frames received, frames sent, link changes.
    pub interrupts: [u32; 3],
    /// Entries in the card's MSI-X table.
    pub vectors: u16,
    link_vector: u16,
    lied: bool,
    dma: [u8; DMA_BYTES],
    sides: [Side; 2],
    selected: usize,
    half: [u32; 2],
    status: u32,
}

impl Default for Card {
    fn default() -> Self {
        Self {
            features: 1 << 32 | crate::net::FEATURES | 1 << 15 | 1 << 17 | 1 << 0,
            config: [0x52, 0x54, 0, 1, 2, 3, 1, 0],
            gone: None,
            gone_at: None,
            steps: 0,
            interrupts: [0; 3],
            vectors: 3,
            link_vector: 0xFFFF,
            lied: false,
            dma: [0xA5; DMA_BYTES],
            sides: [Side::default(); 2],
            selected: 0,
            half: [0; 2],
            status: 0,
        }
    }
}

impl Card {
    /// Bring the driver up on this card.
    pub fn start(&mut self, vectors: Option<Vectors>) -> Result<Network, Error> {
        // The block model's capabilities: both devices look alike there.
        let layout = crate::fuzz::find(&[])?;
        Network::start(self, layout, vectors)
    }

    /// What a vector register holds after `value` was written to it.
    fn entry(&self, value: u32) -> u16 {
        if value < self.vectors.into() {
            value as u16
        } else {
            0xFFFF
        }
    }

    fn at(address: u64, len: usize) -> usize {
        let offset = usize::try_from(address.checked_sub(DMA_ADDRESS).expect("below the buffer"))
            .expect("in the buffer");
        assert!(offset + len <= DMA_BYTES, "past the buffer");
        offset
    }

    fn word(&self, address: u64) -> u16 {
        let o = Self::at(address, 2);
        u16::from_le_bytes([self.dma[o], self.dma[o + 1]])
    }

    /// Take the next buffer of a queue: its token, place and length.
    fn take(&mut self, side: usize) -> Option<(u16, usize, usize)> {
        let s = self.sides[side];
        let waiting = s.told.wrapping_sub(s.taken);
        assert!(
            waiting <= BUFFERS as u16 || self.lied,
            "more buffers than descriptors"
        );
        if self.gone.is_some() || waiting == 0 {
            return None;
        }
        let token = self.word(s.rings[1] + 4 + 2 * (u64::from(s.taken) % N));
        self.sides[side].taken = s.taken.wrapping_add(1);
        let o = Self::at(s.rings[0] + 16 * u64::from(token), 16);
        let d: [u8; 16] = self.dma[o..o + 16].try_into().expect("16 bytes");
        let address = u64::from_le_bytes(d[..8].try_into().expect("8 bytes"));
        let len = u32::from_le_bytes(d[8..12].try_into().expect("4 bytes")) as usize;
        assert_eq!(
            d[12],
            if side == 0 { 2 } else { 0 },
            "one buffer, one direction"
        );
        Some((token, Self::at(address, len), len))
    }

    fn give_back(&mut self, side: usize, token: u16, written: u32, lie: Lie) {
        self.lied |= lie != Lie::default();
        let s = &mut self.sides[side];
        let slot = u64::from(s.used) % N;
        s.used = s.used.wrapping_add(1);
        let (ring, index) = (s.rings[2], s.used.wrapping_add(lie.index));
        let o = Self::at(ring + 4 + 8 * slot, 8);
        self.dma[o..o + 4].copy_from_slice(&lie.id.unwrap_or(token.into()).to_le_bytes());
        self.dma[o + 4..o + 8].copy_from_slice(&lie.written.unwrap_or(written).to_le_bytes());
        let o = Self::at(ring + 2, 2);
        self.dma[o..o + 2].copy_from_slice(&index.to_le_bytes());
        let s = self.sides[side];
        if self.word(s.rings[1]) & 1 == 0 && s.vector != 0xFFFF {
            self.interrupts[side] += 1;
        }
    }

    /// The cable is plugged in or pulled.
    pub fn link(&mut self, up: bool) {
        self.config[6] = up.into();
        if self.link_vector != 0xFFFF {
            self.interrupts[2] += 1;
        }
    }

    /// A frame arrives. `false` if the driver gave no buffer for it.
    pub fn deliver(&mut self, frame: &[u8], lie: Lie) -> bool {
        let Some((token, place, len)) = self.take(0) else {
            return false;
        };
        assert_eq!(len, HEADER + LARGEST_FRAME);
        self.dma[place..place + HEADER].fill(0);
        self.dma[place..place + 2].copy_from_slice(&lie.header);
        self.dma[place + HEADER..place + HEADER + frame.len()].copy_from_slice(frame);
        self.give_back(0, token, (HEADER + frame.len()) as u32, lie);
        true
    }

    /// Put the oldest frame the driver sent on the wire: copy it to `out`,
    /// and finish it.
    pub fn transmit(&mut self, out: &mut [u8; LARGEST_FRAME], lie: Lie) -> Option<usize> {
        let (token, place, len) = self.take(1)?;
        assert!(self.dma[place..place + HEADER].iter().all(|b| *b == 0));
        let len = len - HEADER;
        out[..len].copy_from_slice(&self.dma[place + HEADER..place + HEADER + len]);
        self.give_back(1, token, 0, lie);
        Some(len)
    }
}

impl Platform for Card {
    fn read(&mut self, bar: u8, offset: u64, bytes: u8) -> u32 {
        self.steps += 1;
        assert!(bar == 4 && offset.is_multiple_of(bytes.into()));
        if self.gone_at == Some(self.steps) {
            self.gone = Some(u32::MAX);
        }
        if let Some(reads) = self.gone {
            return if bytes == 4 {
                reads
            } else {
                reads & ((1 << (8 * bytes)) - 1)
            };
        }
        match offset {
            0x04 => (self.features >> (32 * self.half[0])) as u32,
            0x10 => self.link_vector.into(),
            0x12 => 2,
            0x14 => self.status,
            0x15 => 0,
            0x18 => 256,
            0x1A => self.sides[self.selected].vector.into(),
            0x1C => self.sides[self.selected].enabled.into(),
            0x1E => self.selected as u32,
            0x200..0x208 if bytes == 1 => self.config[offset as usize - 0x200].into(),
            _ => panic!("a read of register {offset:#x}"),
        }
    }

    fn write(&mut self, bar: u8, offset: u64, bytes: u8, value: u32) {
        self.steps += 1;
        assert!(bar == 4 && offset.is_multiple_of(bytes.into()));
        if self.gone.is_some() {
            return;
        }
        match offset {
            0x00 => self.half[0] = value,
            0x08 => self.half[1] = value,
            0x0C => assert_eq!(
                value & !((crate::net::FEATURES | 1 << 32) >> (32 * self.half[1])) as u32,
                0,
                "a feature the driver does not know"
            ),
            0x14 => {
                self.status = value;
                if value == 0 {
                    self.sides = [Side::default(); 2];
                    self.link_vector = 0xFFFF;
                }
            }
            0x10 => self.link_vector = self.entry(value),
            0x1A => {
                let side = self.sides[self.selected];
                assert!(!side.enabled, "a vector is set before the queue");
                self.sides[self.selected].vector = self.entry(value);
            }
            0x16 => self.selected = value as usize,
            0x18 => assert_eq!(value, BUFFERS as u32),
            0x1C => self.sides[self.selected].enabled = true,
            0x20..0x38 => {
                let ring = &mut self.sides[self.selected].rings[(offset as usize - 0x20) / 8];
                let shift = offset % 8 * 8;
                *ring = *ring & !(0xFFFF_FFFF << shift) | u64::from(value) << shift;
            }
            // The multiplier is 4 and each queue has its own number.
            0x100 | 0x104 => {
                assert!(self.sides[value as usize].enabled && self.status & 4 != 0);
                assert_eq!(u64::from(value), (offset - 0x100) / 4);
                let index = self.sides[value as usize].rings[1] + 2;
                self.sides[value as usize].told = self.word(index);
            }
            _ => panic!("a write to register {offset:#x}"),
        }
    }

    fn dma_address(&self) -> u64 {
        DMA_ADDRESS
    }

    fn dma_len(&self) -> usize {
        DMA_BYTES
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
        attempt < 10
    }
}

/// A frame of `len` bytes that names its number.
fn frame(n: u32, len: usize) -> [u8; LARGEST_FRAME] {
    let mut f = [0; LARGEST_FRAME];
    for (i, b) in f[..len].iter_mut().enumerate() {
        *b = n.to_le_bytes()[i % 4] ^ i as u8;
    }
    f
}

/// Let `data` choose what the driver and the card do, four bytes a step, and
/// check that frames stay whole and in order until the card lies.
pub fn run(data: &[u8]) {
    let mut card = Card::default();
    let mut network = card.start(None).expect("an honest card starts");
    // Numbers of the next frame to send, to see on the wire, to deliver and
    // to receive.
    let [mut sent, mut wired, mut delivered, mut received] = [0u32; 4];
    let mut lied = false;
    let mut gone = false;
    let mut buffer = [0; LARGEST_FRAME];
    for step in data.as_chunks::<4>().0.iter().take(512) {
        let [action, a, b, c] = *step;
        let len = |n: u32| SMALLEST_FRAME + n as usize * 97 % (LARGEST_FRAME - SMALLEST_FRAME + 1);
        let lie = match action >> 4 {
            1 => Lie {
                id: Some(u32::from_le_bytes([a, b, c, 0])),
                ..Lie::default()
            },
            2 => Lie {
                written: Some(u32::from_le_bytes([a, b, 0, c])),
                ..Lie::default()
            },
            3 => Lie {
                index: u16::from_le_bytes([a, b]),
                ..Lie::default()
            },
            4 => Lie {
                header: [a, b],
                ..Lie::default()
            },
            _ => Lie::default(),
        };
        card.steps = 0;
        let result = match action & 7 {
            0 | 1 => {
                let n = len(sent);
                let result = network.send(&mut card, &frame(sent, n)[..n]);
                if result.is_ok() {
                    sent += 1;
                }
                if !lied && result.is_err() {
                    assert_eq!(result, Err(NetworkError::WouldBlock));
                    assert_eq!(sent - wired, BUFFERS as u32, "full, and not before");
                }
                result
            }
            2 | 3 => {
                let result = network.receive(&mut card, &mut buffer);
                if !lied {
                    let n = len(received);
                    match result {
                        Ok(Some(got)) => {
                            assert!(got == n && buffer[..n] == frame(received, n)[..n]);
                            received += 1;
                        }
                        _ => assert!(result == Ok(None) && received == delivered),
                    }
                }
                result.map(|_| ())
            }
            4 => {
                if let Some(got) = card.transmit(&mut buffer, lie) {
                    // The driver's own buffers are never what a lie changes.
                    let n = len(wired);
                    assert!(lied || got == n && buffer[..n] == frame(wired, n)[..n]);
                    wired += 1;
                    // The header of a sent frame is not read back.
                    lied |= Lie {
                        header: [0; 2],
                        ..lie
                    } != Lie::default();
                }
                continue;
            }
            5 | 6 => {
                let n = len(delivered);
                if card.deliver(&frame(delivered, n)[..n], lie) {
                    delivered += 1;
                    lied |= lie != Lie::default();
                } else {
                    assert!(lied || gone || delivered - received == BUFFERS as u32);
                }
                continue;
            }
            _ if a == 0xFF => {
                card.gone = Some(if b & 1 == 0 { u32::MAX } else { 0 });
                lied = true;
                continue;
            }
            _ => network.link_up(&mut card).map(|up| assert!(up || lied)),
        };
        // At most one pass over the status and the configuration.
        assert!(card.steps < 32, "a call ends");
        assert!(!gone || result == Err(NetworkError::Gone));
        gone |= result == Err(NetworkError::Gone);
        assert!(lied || !gone, "an honest card is not given up");
    }
    assert_eq!(card.interrupts, [0; 3], "it was asked for none");

    // A card that is still there can be started again, and is honest then.
    if gone && card.gone.is_none() {
        let mut network = card.start(None).expect("it was reset");
        let f = frame(7, 100);
        assert!(network.send(&mut card, &f[..100]).is_ok());
        assert_eq!(card.transmit(&mut buffer, Lie::default()), Some(100));
        assert!(buffer[..100] == f[..100]);
        assert!(card.deliver(&f[..100], Lie::default()));
        assert_eq!(network.receive(&mut card, &mut buffer), Ok(Some(100)));
        assert!(buffer[..100] == f[..100]);
    }
}
