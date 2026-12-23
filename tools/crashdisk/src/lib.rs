//! A disk that shows what a power cut could leave behind (KOS-410).
//!
//! [`Server`] is a disk QEMU can use, over NBD. It keeps every write and flush
//! in a [`Log`]. From the log, [`Log::crash`] builds what the disk could hold
//! if the power had gone at any point, without running the guest again.
//!
//! **The model.** A flush makes every earlier write durable. A write since the
//! last flush may be there or not, for each of its sectors separately, and in
//! any order. If a sector was written more than once, any of the versions may
//! be there. With [`Tear::Bytes`], one sector may also be part new, part old.
//!
//! **What it is not.** Real disks can do worse: lie about flushes, or lose
//! data that was durable. Passing here is evidence about the software under
//! this model. Only power-cut tests on the real disk say anything about that
//! disk (KOS-411).

mod nbd;

pub use nbd::Server;

/// Bytes in a sector: what the model treats as one unit.
pub const SECTOR: usize = 512;

/// What a disk was told to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Whole sectors from this sector on.
    Write {
        sector: u64,
        data: Vec<u8>,
    },
    Flush,
}

/// Whether a single sector is always written completely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tear {
    /// A sector is old or new, never a mix. What most disks promise.
    Sectors,
    /// Also, one sector may start with new bytes and end with old ones.
    Bytes,
}

/// How a crash image is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    /// Every write since the last flush is lost.
    NothingKept,
    /// Every write is there.
    AllKept,
    /// Only the last write is there.
    OnlyLast,
    /// Every write but the first since the last flush.
    AllButFirst,
    /// Each sector is chosen from this seed.
    Random(u64),
}

/// The disk's first contents and everything that happened since.
#[derive(Clone, Debug)]
pub struct Log {
    base: Vec<u8>,
    events: Vec<Event>,
}

impl Log {
    /// A disk with these contents: a whole number of sectors.
    #[must_use]
    pub fn new(base: Vec<u8>) -> Self {
        assert!(base.len().is_multiple_of(SECTOR));
        Self {
            base,
            events: Vec::new(),
        }
    }

    #[must_use]
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Bytes on the disk.
    #[must_use]
    pub fn size(&self) -> usize {
        self.base.len()
    }

    /// Add an event. `false`, and nothing added, if it is not whole sectors
    /// inside the disk.
    pub fn push(&mut self, event: Event) -> bool {
        if let Event::Write { sector, data } = &event {
            let end = usize::try_from(*sector)
                .ok()
                .and_then(|s| s.checked_mul(SECTOR))
                .and_then(|s| s.checked_add(data.len()));
            if data.is_empty()
                || !data.len().is_multiple_of(SECTOR)
                || end.is_none_or(|e| e > self.size())
            {
                return false;
            }
        }
        self.events.push(event);
        true
    }

    /// What the disk holds after every event, with no crash.
    #[must_use]
    pub fn contents(&self) -> Vec<u8> {
        self.crash(self.events.len(), Cut::AllKept, Tear::Sectors)
    }

    /// Cuts worth trying after the first `after` events: the four extreme
    /// ones and `random` seeded ones. If nothing is pending there is one
    /// possible image, so there is one cut.
    #[must_use]
    pub fn cuts(&self, after: usize, random: u64) -> Vec<Cut> {
        if self.pending(after).is_empty() {
            return vec![Cut::AllKept];
        }
        [
            Cut::NothingKept,
            Cut::AllKept,
            Cut::OnlyLast,
            Cut::AllButFirst,
        ]
        .into_iter()
        .chain((0..random).map(Cut::Random))
        .collect()
    }

    /// The writes that the last flush before `after` does not cover.
    fn pending(&self, after: usize) -> &[Event] {
        let done = &self.events[..after];
        let flushed = done
            .iter()
            .rposition(|e| *e == Event::Flush)
            .map_or(0, |i| i + 1);
        &done[flushed..]
    }

    /// What the disk could hold if the power went after the first `after`
    /// events. The same arguments always give the same image.
    #[must_use]
    pub fn crash(&self, after: usize, cut: Cut, tear: Tear) -> Vec<u8> {
        let mut disk = self.base.clone();
        let pending = self.pending(after);
        for event in &self.events[..after - pending.len()] {
            if let Event::Write { sector, data } = event {
                disk[*sector as usize * SECTOR..][..data.len()].copy_from_slice(data);
            }
        }
        // Every version of every sector written since, oldest first.
        let mut versions = std::collections::BTreeMap::<usize, Vec<(usize, &[u8])>>::new();
        for (i, event) in pending.iter().enumerate() {
            if let Event::Write { sector, data } = event {
                for (s, bytes) in data.chunks(SECTOR).enumerate() {
                    versions
                        .entry(*sector as usize + s)
                        .or_default()
                        .push((i, bytes));
                }
            }
        }
        // The position is part of the seed, so that each boundary gets its
        // own choices.
        let mut random = Random::new(match cut {
            Cut::Random(seed) => seed ^ (after as u64) << 32,
            _ => 0,
        });
        let torn = match (cut, tear) {
            (Cut::Random(_), Tear::Bytes) if !versions.is_empty() => {
                Some(random.below(versions.len()))
            }
            _ => None,
        };
        for (n, (sector, written)) in versions.iter().enumerate() {
            let last = pending.len() - 1;
            let kept = match cut {
                Cut::NothingKept => None,
                Cut::AllKept => written.last(),
                Cut::OnlyLast => written.last().filter(|(i, _)| *i == last),
                Cut::AllButFirst => written.last().filter(|(i, _)| *i != 0),
                Cut::Random(_) => match random.below(written.len() + 1) {
                    0 => None,
                    v => written.get(v - 1),
                },
            };
            let place = &mut disk[sector * SECTOR..][..SECTOR];
            if let Some((_, bytes)) = kept {
                place.copy_from_slice(bytes);
            }
            if torn == Some(n) {
                let (_, bytes) = written[random.below(written.len())];
                let new = random.below(SECTOR + 1);
                place[..new].copy_from_slice(&bytes[..new]);
            }
        }
        disk
    }
}

/// SplitMix64: small, and the same everywhere.
#[derive(Debug)]
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ z >> 31) % n as u64) as usize
    }
}
