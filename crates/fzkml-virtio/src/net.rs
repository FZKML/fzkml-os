//! The network device (VirtIO 1.2, 5.1): whole Ethernet frames, with a fixed
//! number of buffers in each direction.
//!
//! Nothing is promised about delivery. What is promised is that a frame is
//! never dropped here without the caller knowing: a full queue is
//! [`NetworkError::WouldBlock`].

use crate::queue::{Queue, Segment};
use crate::transport::{Doorbell, Layout};
use crate::{Error, Platform};

/// PCI device IDs: the modern one, and the one a device that also speaks the
/// old protocol has.
pub const DEVICE_IDS: [u16; 2] = [0x1041, 0x1000];

const MAC: u64 = 1 << 5;
const STATUS: u64 = 1 << 16;
/// The features this driver uses. No offloads and no merged buffers: every
/// frame is in one buffer, as it was on the wire.
pub const FEATURES: u64 = MAC | STATUS;

/// Frames in flight in each direction.
pub const BUFFERS: usize = 16;
/// The largest frame: 1,500 bytes and the Ethernet header, no checksum.
pub const LARGEST_FRAME: usize = 1514;
/// The smallest that has an Ethernet header.
pub const SMALLEST_FRAME: usize = 14;

/// The header before each frame in a buffer.
const HEADER: usize = 12;
const BUFFER: usize = (HEADER + LARGEST_FRAME).next_multiple_of(16);
type Ring = Queue<BUFFERS>;
const TRANSMIT_RING: usize = Ring::BYTES;
const RECEIVE_BUFFERS: usize = 2 * Ring::BYTES;
const TRANSMIT_BUFFERS: usize = RECEIVE_BUFFERS + BUFFERS * BUFFER;
/// DMA memory the driver needs.
pub const DMA_BYTES: usize = TRANSMIT_BUFFERS + BUFFERS * BUFFER;

/// Why a frame was not sent or received. ADR 0009's `NetworkError`, less
/// what only a client can see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkError {
    /// A frame that is too long or too short, or a receive buffer smaller
    /// than [`LARGEST_FRAME`]. Nothing was sent or taken.
    Range,
    /// Every transmit buffer is in use. The frame was not taken; try again.
    WouldBlock,
    /// The device is gone or broke the protocol. It is not used again, and
    /// until it is reset it may still write to the DMA buffer.
    Gone,
}

/// Entries of the MSI-X table, already set up, for the three things the card
/// can interrupt for. They may be the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vectors {
    /// A frame arrived.
    pub receive: u16,
    /// A frame was sent: after [`NetworkError::WouldBlock`], try again.
    pub transmit: u16,
    /// The link went up or down: ask [`Network::link_up`].
    pub link: u16,
}

/// A running network device.
#[derive(Debug)]
pub struct Network {
    layout: Layout,
    receive: (Ring, Doorbell),
    transmit: (Ring, Doorbell),
    mac: [u8; 6],
    /// The device reports whether its link is up.
    reports_link: bool,
    gone: bool,
}

impl Network {
    /// Bring the device up and give it every receive buffer. Bus mastering
    /// must be on already. Uses [`DMA_BYTES`] of the DMA buffer. Without
    /// `vectors` the card never interrupts, and is polled.
    ///
    /// This also restarts a device that was given up. After an error the
    /// device has been told to reset; only [`Layout::reset`] says whether it
    /// did, and so whether the DMA buffer is free.
    pub fn start(
        p: &mut dyn Platform,
        layout: Layout,
        vectors: Option<Vectors>,
    ) -> Result<Self, Error> {
        let started = Self::bring_up(p, layout, vectors);
        if started.is_err() {
            layout.abandon(p);
        }
        started
    }

    fn bring_up(
        p: &mut dyn Platform,
        layout: Layout,
        vectors: Option<Vectors>,
    ) -> Result<Self, Error> {
        if p.dma_len() < DMA_BYTES {
            return Err(Error::Queue);
        }
        let agreed = layout.negotiate(p, FEATURES)?;
        let mut mac = [0; 6];
        if agreed & MAC == 0 {
            return Err(Error::Features);
        }
        layout.device_config(p, &mut mac)?;
        // The low bit of the first byte marks a group, never one card.
        if mac[0] & 1 != 0 || mac == [0; 6] {
            return Err(Error::Configuration);
        }
        let receive = Ring::new(p, 0, vectors.is_some());
        let transmit = Ring::new(p, TRANSMIT_RING, vectors.is_some());
        let doorbells = (
            layout.enable(p, 0, &receive, vectors.map(|v| v.receive))?,
            layout.enable(p, 1, &transmit, vectors.map(|v| v.transmit))?,
        );
        layout.on_change(p, vectors.map(|v| v.link))?;
        layout.start(p)?;
        let mut network = Self {
            layout,
            receive: (receive, doorbells.0),
            transmit: (transmit, doorbells.1),
            mac,
            reports_link: agreed & STATUS != 0,
            gone: false,
        };
        while network.offer(p) {}
        network.receive.1.ring(p);
        Ok(network)
    }

    #[must_use]
    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Whether the link is up. A device that cannot say always has one.
    pub fn link_up(&mut self, p: &mut dyn Platform) -> Result<bool, NetworkError> {
        self.check(p)?;
        if !self.reports_link {
            return Ok(true);
        }
        let mut raw = [0; 8];
        if self.layout.device_config(p, &mut raw).is_err() {
            return Err(self.fail());
        }
        // A device removed during the read answered with anything.
        self.check(p)?;
        Ok(raw[6] & 1 != 0)
    }

    /// Hand a frame to the device. Success means that the device has it, not
    /// that anyone receives it.
    pub fn send(&mut self, p: &mut dyn Platform, frame: &[u8]) -> Result<(), NetworkError> {
        if !(SMALLEST_FRAME..=LARGEST_FRAME).contains(&frame.len()) {
            return Err(NetworkError::Range);
        }
        self.check(p)?;
        // Take back the buffers of frames that are done.
        loop {
            match self.transmit.0.pop(p) {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => return Err(self.fail()),
            }
        }
        let Some(token) = self.transmit.0.next_token() else {
            return Err(NetworkError::WouldBlock);
        };
        let offset = TRANSMIT_BUFFERS + usize::from(token) * BUFFER;
        p.dma_write(offset, &[0; HEADER]);
        p.dma_write(offset + HEADER, frame);
        let segment = Segment {
            offset,
            len: (HEADER + frame.len()) as u32,
            writable: false,
        };
        if self.transmit.0.submit(p, &[segment]) != Some(token) {
            return Err(self.fail());
        }
        self.transmit.1.ring(p);
        Ok(())
    }

    /// Take the oldest frame that has arrived, if there is one, and give its
    /// buffer back to the device. Returns the frame's length.
    pub fn receive(
        &mut self,
        p: &mut dyn Platform,
        out: &mut [u8],
    ) -> Result<Option<usize>, NetworkError> {
        if out.len() < LARGEST_FRAME {
            return Err(NetworkError::Range);
        }
        self.check(p)?;
        let done = match self.receive.0.pop(p) {
            Ok(Some(done)) => done,
            Ok(None) => return Ok(None),
            Err(_) => return Err(self.fail()),
        };
        let offset = RECEIVE_BUFFERS + usize::from(done.token) * BUFFER;
        let mut header = [0; HEADER];
        p.dma_read(offset, &mut header);
        // The queue has checked the upper bound. Flags and segmentation were
        // not agreed on, so a frame with them is not a whole frame.
        let Some(len) = (done.written as usize)
            .checked_sub(HEADER)
            .filter(|len| *len > 0 && header[..2] == [0, 0])
        else {
            return Err(self.fail());
        };
        p.dma_read(offset + HEADER, &mut out[..len]);
        if !self.offer(p) {
            return Err(self.fail());
        }
        self.receive.1.ring(p);
        Ok(Some(len))
    }

    /// Reset the device. On success it no longer touches the DMA buffer.
    pub fn stop(self, p: &mut dyn Platform) -> Result<(), Error> {
        self.layout.reset(p)
    }

    /// Give the device one more receive buffer, if one is free.
    fn offer(&mut self, p: &mut dyn Platform) -> bool {
        let Some(token) = self.receive.0.next_token() else {
            return false;
        };
        let segment = Segment {
            offset: RECEIVE_BUFFERS + usize::from(token) * BUFFER,
            len: (HEADER + LARGEST_FRAME) as u32,
            writable: true,
        };
        self.receive.0.submit(p, &[segment]) == Some(token)
    }

    fn check(&mut self, p: &mut dyn Platform) -> Result<(), NetworkError> {
        if self.gone || !self.layout.running(p) {
            return Err(self.fail());
        }
        Ok(())
    }

    fn fail(&mut self) -> NetworkError {
        self.gone = true;
        NetworkError::Gone
    }
}
