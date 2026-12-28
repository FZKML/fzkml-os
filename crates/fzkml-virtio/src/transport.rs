//! Finding a device's structures, and bringing it up (VirtIO 1.2, 3.1.1 and
//! 4.1).

use fzkml_pci::{Bar, ConfigSpace, Function, MAX_BARS, Space, capabilities};

use crate::queue::Queue;
use crate::{Error, Platform};

/// PCI vendor of every VirtIO device.
pub const VENDOR: u16 = 0x1AF4;

const CAPABILITY_VENDOR: u8 = 0x09;
const COMMON: u8 = 1;
const NOTIFY: u8 = 2;
const DEVICE: u8 = 4;

// The common configuration structure.
const DEVICE_FEATURE_SELECT: u32 = 0;
const DEVICE_FEATURE: u32 = 4;
const DRIVER_FEATURE_SELECT: u32 = 8;
const DRIVER_FEATURE: u32 = 12;
const CONFIG_VECTOR: u32 = 16;
const NUM_QUEUES: u32 = 18;
const STATUS: u32 = 20;
const GENERATION: u32 = 21;
const QUEUE_SELECT: u32 = 22;
const QUEUE_SIZE: u32 = 24;
const QUEUE_VECTOR: u32 = 26;
const QUEUE_ENABLE: u32 = 28;
const QUEUE_NOTIFY_OFF: u32 = 30;
const QUEUE_ADDRESSES: u32 = 32;
const COMMON_BYTES: u32 = 56;

const ACKNOWLEDGE: u32 = 1;
const DRIVER: u32 = 2;
const DRIVER_OK: u32 = 4;
const FEATURES_OK: u32 = 8;
const NEEDS_RESET: u32 = 64;
const FAILED: u32 = 128;

/// What a device answers for a vector it has no room for, and what tells it
/// not to interrupt.
const NO_VECTOR: u16 = 0xFFFF;

/// The device follows VirtIO 1.0 or later.
const VERSION_1: u64 = 1 << 32;

/// A structure inside one memory BAR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    bar: u8,
    offset: u32,
    length: u32,
}

/// Where a device keeps its structures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    common: Region,
    notify: Region,
    notify_multiplier: u32,
    device: Option<Region>,
}

impl Layout {
    /// Read the vendor capabilities. As the standard asks, the first usable
    /// one of each type counts, and types or BARs that are not known are
    /// skipped.
    pub fn find(
        space: &mut dyn ConfigSpace,
        f: &Function,
        bars: &[Option<Bar>; MAX_BARS],
    ) -> Result<Self, Error> {
        let (mut common, mut notify, mut device) = (None, None, None);
        capabilities(space, f, &mut |space, id, offset| {
            if id != CAPABILITY_VENDOR || offset > 0xF0 {
                return Ok(());
            }
            let mut word = |i: u16| space.read32(f.at, u16::from(offset) + i);
            let [_, _, bytes, kind] = word(0).to_le_bytes();
            let region = Region {
                bar: word(4).to_le_bytes()[0],
                offset: word(8),
                length: word(12),
            };
            let inside = bars
                .get(usize::from(region.bar))
                .copied()
                .flatten()
                .is_some_and(|b| {
                    b.space != Space::Io
                        && b.address != 0
                        && u64::from(region.offset) + u64::from(region.length) <= b.size
                });
            // Every register in a structure is aligned for its size.
            if bytes < 16 || !inside || !region.offset.is_multiple_of(4) {
                return Ok(());
            }
            match kind {
                COMMON if common.is_none() && region.length >= COMMON_BYTES => {
                    common = Some(region);
                }
                NOTIFY if notify.is_none() && bytes >= 20 && offset <= 0xEC => {
                    notify = Some((region, word(16)));
                }
                DEVICE if device.is_none() => device = Some(region),
                _ => {}
            }
            Ok(())
        })
        .map_err(Error::Pci)?;
        let (notify, notify_multiplier) = notify.ok_or(Error::Structure)?;
        Ok(Self {
            common: common.ok_or(Error::Structure)?,
            notify,
            notify_multiplier,
            device,
        })
    }

    fn get(&self, p: &mut dyn Platform, register: u32, bytes: u8) -> u32 {
        let at = u64::from(self.common.offset) + u64::from(register);
        p.read(self.common.bar, at, bytes)
    }

    fn set(&self, p: &mut dyn Platform, register: u32, bytes: u8, value: u32) {
        let at = u64::from(self.common.offset) + u64::from(register);
        p.write(self.common.bar, at, bytes, value);
    }

    fn add_status(&self, p: &mut dyn Platform, bits: u32) -> u32 {
        let status = self.get(p, STATUS, 1);
        self.set(p, STATUS, 1, status | bits);
        self.get(p, STATUS, 1)
    }

    /// Reset the device, and wait until it says that it has. After this it
    /// no longer touches the DMA buffer, and it can be started again: this is
    /// how a driver recovers a device it gave up. On an error the buffer is
    /// still the device's, and must not be used for anything else.
    pub fn reset(&self, p: &mut dyn Platform) -> Result<(), Error> {
        self.set(p, STATUS, 1, 0);
        let mut attempt = 0;
        while self.get(p, STATUS, 1) != 0 {
            if !p.wait(attempt) {
                return Err(Error::Reset);
            }
            attempt += 1;
        }
        Ok(())
    }

    /// Tell a device whose start failed to reset, without waiting for it.
    pub(crate) fn abandon(&self, p: &mut dyn Platform) {
        self.set(p, STATUS, 1, 0);
    }

    /// Reset the device and agree on features: those in `wanted` that it
    /// offers. A device that offers more is told nothing about it; one that
    /// insists on more refuses here.
    pub(crate) fn negotiate(&self, p: &mut dyn Platform, wanted: u64) -> Result<u64, Error> {
        self.reset(p)?;
        self.add_status(p, ACKNOWLEDGE);
        self.add_status(p, DRIVER);
        let mut offered = 0;
        for half in 0..2 {
            self.set(p, DEVICE_FEATURE_SELECT, 4, half);
            offered |= u64::from(self.get(p, DEVICE_FEATURE, 4)) << (32 * half);
        }
        if offered & VERSION_1 == 0 {
            self.add_status(p, FAILED);
            return Err(Error::Features);
        }
        let agreed = offered & (wanted | VERSION_1);
        for half in 0..2 {
            self.set(p, DRIVER_FEATURE_SELECT, 4, half);
            self.set(p, DRIVER_FEATURE, 4, (agreed >> (32 * half)) as u32);
        }
        if self.add_status(p, FEATURES_OK) & FEATURES_OK == 0 {
            self.add_status(p, FAILED);
            return Err(Error::Features);
        }
        Ok(agreed)
    }

    /// Hand queue `index` to the device, which answers with interrupt
    /// `vector` if there is one. Returns where to announce buffers.
    pub(crate) fn enable<const N: usize>(
        &self,
        p: &mut dyn Platform,
        index: u16,
        queue: &Queue<N>,
        vector: Option<u16>,
    ) -> Result<Doorbell, Error> {
        if u32::from(index) >= self.get(p, NUM_QUEUES, 2) {
            return Err(Error::Queue);
        }
        self.set(p, QUEUE_SELECT, 2, index.into());
        let largest = self.get(p, QUEUE_SIZE, 2);
        if (largest as usize) < N || self.get(p, QUEUE_ENABLE, 2) != 0 {
            return Err(Error::Queue);
        }
        self.set(p, QUEUE_SIZE, 2, N as u32);
        for (i, address) in queue.addresses(p).into_iter().enumerate() {
            let register = QUEUE_ADDRESSES + i as u32 * 8;
            self.set(p, register, 4, address as u32);
            self.set(p, register + 4, 4, (address >> 32) as u32);
        }
        self.vector(p, QUEUE_VECTOR, vector)?;
        let place = u64::from(self.get(p, QUEUE_NOTIFY_OFF, 2)) * u64::from(self.notify_multiplier);
        if place + 2 > u64::from(self.notify.length) || !place.is_multiple_of(2) {
            return Err(Error::Structure);
        }
        self.set(p, QUEUE_ENABLE, 2, 1);
        Ok(Doorbell {
            bar: self.notify.bar,
            offset: u64::from(self.notify.offset) + place,
            queue: index,
        })
    }

    /// Have the device interrupt with `vector` when its configuration
    /// changes, or never.
    pub(crate) fn on_change(&self, p: &mut dyn Platform, vector: Option<u16>) -> Result<(), Error> {
        self.vector(p, CONFIG_VECTOR, vector)
    }

    /// Set one vector register. The device shows there whether it took it.
    fn vector(&self, p: &mut dyn Platform, register: u32, v: Option<u16>) -> Result<(), Error> {
        self.set(p, register, 2, v.unwrap_or(NO_VECTOR).into());
        match v {
            Some(v) if v == NO_VECTOR || self.get(p, register, 2) != v.into() => {
                Err(Error::Interrupt)
            }
            _ => Ok(()),
        }
    }

    /// Everything is set up: the device may start.
    pub(crate) fn start(&self, p: &mut dyn Platform) -> Result<(), Error> {
        self.add_status(p, DRIVER_OK);
        if self.running(p) {
            Ok(())
        } else {
            Err(Error::Features)
        }
    }

    /// Whether the device is there and works. One that was removed reads as
    /// all ones, or as zero where nothing answers; both say no.
    pub(crate) fn running(&self, p: &mut dyn Platform) -> bool {
        self.get(p, STATUS, 1) & (DRIVER_OK | NEEDS_RESET | FAILED) == DRIVER_OK
    }

    /// Copy the start of the device's own configuration, all of one version.
    pub(crate) fn device_config(&self, p: &mut dyn Platform, out: &mut [u8]) -> Result<(), Error> {
        let region = self
            .device
            .filter(|r| r.length as usize >= out.len())
            .ok_or(Error::Structure)?;
        for _ in 0..8 {
            let before = self.get(p, GENERATION, 1);
            for (i, b) in out.iter_mut().enumerate() {
                *b = p.read(region.bar, u64::from(region.offset) + i as u64, 1) as u8;
            }
            if self.get(p, GENERATION, 1) == before {
                return Ok(());
            }
        }
        Err(Error::Configuration)
    }
}

/// Where to tell the device that a queue has new buffers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Doorbell {
    bar: u8,
    offset: u64,
    queue: u16,
}

impl Doorbell {
    pub(crate) fn ring(&self, p: &mut dyn Platform) {
        p.write(self.bar, self.offset, 2, self.queue.into());
    }
}
