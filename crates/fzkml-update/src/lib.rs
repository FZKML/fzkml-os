//! Which of two system images boots, and how that changes, so that a power cut at
//! any moment leaves a machine that boots an authorised image (KOS-703, after ADR
//! 0014, which is proposed and not accepted). **Nothing uses this yet:** neither
//! the loaders nor a service.
//!
//! The library decides and does no input or output. Its caller keeps to this:
//!
//! - There are two copies of the [`BootState`], a sector each. [`newest`] tells
//!   which one counts, and the next state goes over **the other one**. A write that
//!   is cut short then costs nothing but itself.
//! - After each state, and before anything that relies on it, the disk is flushed.
//!
//! | Step of an update | By | What a power cut leaves |
//! |---|---|---|
//! | 1. [`BootState::begin`], write, flush: the slot is empty | System | The old image boots |
//! | 2. Write the image, flush, read it back and check it | System | The old image boots |
//! | 3. [`BootState::staged`], write, flush: on trial | System | Either image boots |
//! | 4. [`BootState::boot`], write, flush: one attempt less | Loader | Either image boots |
//! | 5. [`BootState::confirm`], write, flush | New system, once it works | Either image boots, the new one while attempts are left |
//!
//! **What the state is trusted for: nothing that decides about authority.** It is
//! not signed, and whoever can write to the disk can write it. So the loader checks
//! the signature of the image it is about to start, every time, and gets only the
//! order from here. The floor against downgrades is as good as the disk is safe from
//! such a person, and no better: an old disk put back brings the old floor back.
#![no_std]
#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};

/// Bytes of a stored state: a sector.
pub const SECTOR: usize = 512;
/// How often a new image is tried before it is given up.
pub const ATTEMPTS: u8 = 3;

const MAGIC: [u8; 8] = *b"FZBOOT01";
/// Bytes the checksum covers.
const COVERED: usize = SECTOR - 32;

/// One of the two places for an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// The first.
    A,
    /// The second.
    B,
}

impl Slot {
    /// The one that is not this one.
    #[must_use]
    pub fn other(self) -> Slot {
        match self {
            Slot::A => Slot::B,
            Slot::B => Slot::A,
        }
    }
}

/// An image, as its signed manifest describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image {
    /// Its version. Later ones are greater.
    pub version: u64,
    /// The oldest version that may boot once this one is confirmed. A release that
    /// closes a hole raises it; others leave it, so that the version before stays
    /// a way back.
    pub floor: u64,
    /// SHA-256 of the signed manifest, and so of all it names.
    pub manifest: [u8; 32],
}

/// What is known across boots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootState {
    /// Goes up with every state that is stored.
    sequence: u64,
    /// The image that is known to work.
    active: Slot,
    /// Attempts left for the other one, if it is on trial.
    trial: Option<u8>,
    /// Slot A's and slot B's.
    images: [Option<Image>; 2],
    /// No older version boots or is installed.
    floor: u64,
}

/// Why an update does not start, or a step of it is out of turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Older than the floor.
    Downgrade,
    /// The image wants a floor above its own version, so it could never boot.
    Floor,
    /// The other image is on trial. It has to be confirmed or given up first.
    OnTrial,
    /// The slot is not empty, or nothing is on trial.
    OutOfTurn,
}

/// What the loader does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boot {
    /// Store the state if there is one, flush, and start this slot's image. If
    /// storing fails, take [`Boot::Start`]'s `fallback`.
    Start {
        /// What to start.
        slot: Slot,
        /// The state from now on.
        store: Option<BootState>,
        /// Start this one if the state cannot be stored: without the count, an
        /// image on trial could fail for ever.
        fallback: Option<Slot>,
    },
    /// There is no image that may start. The machine needs a recovery medium.
    Recover,
}

impl BootState {
    /// The state of a new installation: one image, in slot A.
    #[must_use]
    pub fn installed(image: Image) -> BootState {
        BootState {
            sequence: 1,
            active: Slot::A,
            trial: None,
            images: [Some(image), None],
            floor: image.floor,
        }
    }

    /// The image in `slot`.
    #[must_use]
    pub fn image(&self, slot: Slot) -> Option<Image> {
        self.images[slot as usize]
    }

    /// The slot that is known to work.
    #[must_use]
    pub fn active(&self) -> Slot {
        self.active
    }

    /// The slot on trial.
    #[must_use]
    pub fn on_trial(&self) -> Option<Slot> {
        self.trial.map(|_| self.active.other())
    }

    /// The oldest version that may boot.
    #[must_use]
    pub fn floor(&self) -> u64 {
        self.floor
    }

    /// Step 1. `image` is what a manifest with a good signature says. Returns the
    /// state to store, in which the slot to write to is empty, and that slot.
    pub fn begin(&self, image: &Image) -> Result<(BootState, Slot), Refused> {
        if self.trial.is_some() {
            return Err(Refused::OnTrial);
        }
        if image.version < self.floor {
            return Err(Refused::Downgrade);
        }
        if image.floor > image.version {
            return Err(Refused::Floor);
        }
        let slot = self.active.other();
        let mut next = self.next();
        next.images[slot as usize] = None;
        Ok((next, slot))
    }

    /// Step 3. `image` is in the slot [`BootState::begin`] gave, whole and on the
    /// medium: it was flushed, read back and checked. Returns the state to store.
    pub fn staged(&self, image: Image) -> Result<BootState, Refused> {
        // The slot has to be empty since `begin`, which checked the same image, but
        // this is the step that counts.
        let (mut next, slot) = self.begin(&image)?;
        if self.images[slot as usize].is_some() {
            return Err(Refused::OutOfTurn);
        }
        next.images[slot as usize] = Some(image);
        next.trial = Some(ATTEMPTS);
        Ok(next)
    }

    /// Step 5. The image on trial is the one that runs, and it works. Returns the
    /// state to store. From then on the old one is only a way back, and not even
    /// that if it is below the new floor.
    pub fn confirm(&self) -> Result<BootState, Refused> {
        let slot = self.on_trial().ok_or(Refused::OutOfTurn)?;
        let image = self.image(slot).ok_or(Refused::OutOfTurn)?;
        let mut next = self.next();
        next.active = slot;
        next.trial = None;
        next.floor = self.floor.max(image.floor);
        Ok(next)
    }

    /// Step 4, for the loader. `good` checks an image as if this state did not
    /// exist: that the manifest in the slot has a good signature, is the one named
    /// here, and that the slot holds what it names.
    pub fn boot(&self, mut good: impl FnMut(Slot, &Image) -> bool) -> Boot {
        let mut may = |s: &BootState, slot: Slot| {
            s.image(slot)
                .is_some_and(|i| i.version >= s.floor && good(slot, &i))
        };
        let mut state = *self;
        let mut changed = false;
        if let Some(left) = self.trial {
            let slot = self.active.other();
            if left > 0 && may(self, slot) {
                let mut next = self.next();
                next.trial = Some(left - 1);
                let active = Some(self.active).filter(|&a| may(self, a));
                return Boot::Start {
                    slot,
                    store: Some(next),
                    fallback: active,
                };
            }
            // Given up. It is no way back either.
            state = self.next();
            state.trial = None;
            state.images[slot as usize] = None;
            changed = true;
        }
        let slot = if may(&state, state.active) {
            state.active
        } else if may(&state, state.active.other()) {
            if !changed {
                state = self.next();
                changed = true;
            }
            state.active = state.active.other();
            state.active
        } else {
            return Boot::Recover;
        };
        Boot::Start {
            slot,
            store: changed.then_some(state),
            // This one starts, stored or not: it has started before.
            fallback: Some(slot),
        }
    }

    fn next(&self) -> BootState {
        BootState {
            // 2^64 boots do not happen.
            sequence: self.sequence.saturating_add(1),
            ..*self
        }
    }

    /// The sector to store.
    #[must_use]
    pub fn encode(&self) -> [u8; SECTOR] {
        let mut out = [0; SECTOR];
        out[..8].copy_from_slice(&MAGIC);
        out[8..16].copy_from_slice(&self.sequence.to_le_bytes());
        out[16..24].copy_from_slice(&self.floor.to_le_bytes());
        out[24] = self.active as u8;
        // 0 is no trial.
        out[25] = self.trial.map_or(0, |n| n + 1);
        for (image, at) in self.images.iter().zip([32, 96]) {
            if let Some(i) = image {
                out[at] = 1;
                out[at + 8..at + 16].copy_from_slice(&i.version.to_le_bytes());
                out[at + 16..at + 24].copy_from_slice(&i.floor.to_le_bytes());
                out[at + 24..at + 56].copy_from_slice(&i.manifest);
            }
        }
        let sum = Sha256::digest(&out[..COVERED]);
        out[COVERED..].copy_from_slice(&sum);
        out
    }

    /// The state in a sector. `None` if it was not written whole, or is anything
    /// but what [`BootState::encode`] writes.
    #[must_use]
    pub fn decode(sector: &[u8; SECTOR]) -> Option<BootState> {
        let long = |at: usize| {
            let mut b = [0; 8];
            b.copy_from_slice(&sector[at..at + 8]);
            u64::from_le_bytes(b)
        };
        let image = |at: usize| {
            let mut manifest = [0; 32];
            manifest.copy_from_slice(&sector[at + 24..at + 56]);
            (sector[at] == 1).then(|| Image {
                version: long(at + 8),
                floor: long(at + 16),
                manifest,
            })
        };
        let state = BootState {
            sequence: long(8),
            floor: long(16),
            active: if sector[24] == 0 { Slot::A } else { Slot::B },
            trial: sector[25].checked_sub(1).filter(|&n| n <= ATTEMPTS),
            images: [image(32), image(96)],
        };
        // Whatever else was in there would not come back.
        (state.encode() == *sector).then_some(state)
    }
}

/// One of the two copies of the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copy {
    /// The first.
    First,
    /// The second.
    Second,
}

/// The state that counts, and the copy to write the next one over. `None` if
/// neither copy is whole.
#[must_use]
pub fn newest(first: &[u8; SECTOR], second: &[u8; SECTOR]) -> Option<(BootState, Copy)> {
    let (a, b) = (BootState::decode(first), BootState::decode(second));
    match (a, b) {
        (Some(a), Some(b)) if b.sequence > a.sequence => Some((b, Copy::First)),
        (Some(a), _) => Some((a, Copy::Second)),
        (None, Some(b)) => Some((b, Copy::First)),
        (None, None) => None,
    }
}
