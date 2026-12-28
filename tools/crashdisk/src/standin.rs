//! A small transactional log, written only to test [`crate::ledger`], with
//! faults that can be switched on. **It is not the persistence service**
//! (KOS-408), and passing with it says nothing about that service.
//!
//! Two header sectors hold the writer epoch; the newest valid one counts.
//! After them come frames, each from a sector boundary: magic, length,
//! epoch, checksum, then the transaction. A commit is one frame and one
//! flush.

use crate::SECTOR;
use crate::ledger::{CommitError, Disk, DiskError, Reach, Store, Transaction};

/// A mistake to make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bug {
    None,
    /// Acknowledge before the flush.
    EarlyAcknowledgement,
    /// The checksum does not cover the transaction.
    NoChecksum,
    /// Each record is a frame of its own.
    FramePerRecord,
    /// A repeated request is written again.
    WritesRepeats,
    /// A torn tail is taken for damage.
    RefusesTornTail,
    /// Recovery erases the log before it writes it again.
    ErasesFirst,
    /// After a failed flush, carry on.
    IgnoresFailedFlush,
    /// The same key with other records is acknowledged.
    AcceptsSubstitution,
    /// Without room, start again from the front.
    OverwritesWhenFull,
    /// An older writer may still write.
    NoFence,
    /// Recovery reports the newest transaction first.
    Reversed,
    /// Recovery reports a transaction that was never made.
    Invents,
}

const MAGIC: u32 = 0x4654_534B;
const FIRST: u64 = 2;
const HEAD: usize = 24;

fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01B3)
    })
}

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

fn encode(t: &Transaction) -> Vec<u8> {
    let mut out = t.key.to_le_bytes().to_vec();
    out.extend((t.records.len() as u32).to_le_bytes());
    for r in &t.records {
        out.extend((r.len() as u32).to_le_bytes());
        out.extend(r);
    }
    out
}

fn decode(bytes: &[u8]) -> Option<Transaction> {
    let number = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let key = u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?);
    let (mut at, mut records) = (12, Vec::new());
    for _ in 0..number(8)? {
        let len = number(at)? as usize;
        records.push(bytes.get(at + 4..(at + 4).checked_add(len)?)?.to_vec());
        at += 4 + len;
    }
    Some(Transaction { key, records })
}

/// The stand-in store.
#[derive(Debug)]
pub struct Log {
    bug: Bug,
    epoch: u64,
    /// The next free sector.
    end: u64,
    found: Vec<Transaction>,
    failed: bool,
}

impl Log {
    /// Open the store, and take over from any earlier writer.
    pub fn open(disk: &mut dyn Disk, bug: Bug) -> Result<Self, String> {
        let error = |_: DiskError| "the disk failed".to_owned();
        let epoch = Self::newest_epoch(disk).map_err(error)? + 1;
        let mut header = vec![0; SECTOR];
        header[..8].copy_from_slice(&epoch.to_le_bytes());
        let sum = hash(&header[..8]).to_le_bytes();
        header[8..16].copy_from_slice(&sum);
        disk.write(epoch % 2, &header).map_err(error)?;
        disk.flush().map_err(error)?;

        let mut log = Self {
            bug,
            epoch,
            end: FIRST,
            found: Vec::new(),
            failed: false,
        };
        while let Some((t, sectors)) = log.frame(disk, log.end).map_err(error)? {
            log.end += sectors;
            match log.found.last_mut() {
                Some(last) if bug == Bug::FramePerRecord && last.key == t.key => {
                    last.records.extend(t.records);
                }
                _ => log.found.push(t),
            }
        }
        if bug == Bug::RefusesTornTail && log.end < disk.sectors() {
            let mut next = [0; SECTOR];
            disk.read(log.end, &mut next).map_err(error)?;
            if next != [0; SECTOR] {
                return Err("damage in the log".to_owned());
            }
        }
        if bug == Bug::ErasesFirst && log.end > FIRST {
            let all = log.found.clone();
            let zeros = vec![0; (log.end - FIRST) as usize * SECTOR];
            disk.write(FIRST, &zeros).map_err(error)?;
            disk.flush().map_err(error)?;
            log.end = FIRST;
            for t in all {
                log.write(disk, &t).map_err(|e| format!("{e:?}"))?;
            }
            disk.flush().map_err(error)?;
        }
        Ok(log)
    }

    fn newest_epoch(disk: &mut dyn Disk) -> Result<u64, DiskError> {
        let mut newest = 0;
        for sector in 0..FIRST {
            let mut h = [0; SECTOR];
            disk.read(sector, &mut h)?;
            if word(&h, 8) == hash(&h[..8]) {
                newest = newest.max(word(&h, 0));
            }
        }
        Ok(newest)
    }

    fn frame(&self, disk: &mut dyn Disk, at: u64) -> Result<Option<(Transaction, u64)>, DiskError> {
        if at >= disk.sectors() {
            return Ok(None);
        }
        let mut first = [0; SECTOR];
        disk.read(at, &mut first)?;
        let len = u32::from_le_bytes(first[4..8].try_into().expect("4 bytes")) as usize;
        let sectors = (HEAD + len).div_ceil(SECTOR) as u64;
        if first[..4] != MAGIC.to_le_bytes() || sectors > disk.sectors() - at {
            return Ok(None);
        }
        let mut all = vec![0; sectors as usize * SECTOR];
        disk.read(at, &mut all)?;
        let body = &all[HEAD..HEAD + len];
        let covered = if self.bug == Bug::NoChecksum {
            &[][..]
        } else {
            body
        };
        let right = word(&all, 16) == hash(&[&all[..16], covered].concat());
        Ok(if right {
            decode(body).map(|t| (t, sectors))
        } else {
            None
        })
    }

    fn write(&mut self, disk: &mut dyn Disk, t: &Transaction) -> Result<(), CommitError> {
        let body = encode(t);
        let mut frame = MAGIC.to_le_bytes().to_vec();
        frame.extend((body.len() as u32).to_le_bytes());
        frame.extend(self.epoch.to_le_bytes());
        let covered = if self.bug == Bug::NoChecksum {
            &[][..]
        } else {
            &body
        };
        frame.extend(hash(&[&frame[..], covered].concat()).to_le_bytes());
        frame.extend(&body);
        frame.resize(frame.len().next_multiple_of(SECTOR), 0);
        let sectors = (frame.len() / SECTOR) as u64;
        if sectors > disk.sectors() - self.end {
            if self.bug != Bug::OverwritesWhenFull {
                return Err(CommitError::Full);
            }
            self.end = FIRST;
        }
        disk.write(self.end, &frame)
            .map_err(|_| CommitError::Disk)?;
        self.end += sectors;
        Ok(())
    }
}

impl Store for Log {
    fn commit(
        &mut self,
        disk: &mut dyn Disk,
        t: &Transaction,
        reach: &mut Reach<'_>,
    ) -> Result<(), CommitError> {
        if self.failed && self.bug != Bug::IgnoresFailedFlush {
            return Err(CommitError::Disk);
        }
        let newest = Self::newest_epoch(disk).map_err(|_| CommitError::Disk)?;
        if newest != self.epoch && self.bug != Bug::NoFence {
            return Err(CommitError::Refused);
        }
        if let Some(old) = self.found.iter().find(|f| f.key == t.key) {
            match self.bug {
                Bug::WritesRepeats => {}
                Bug::AcceptsSubstitution => return Ok(()),
                _ if old == t => return Ok(()),
                _ => return Err(CommitError::Refused),
            }
        }
        reach("begin");
        if self.bug == Bug::FramePerRecord {
            for r in &t.records {
                let part = Transaction {
                    key: t.key,
                    records: vec![r.clone()],
                };
                self.write(disk, &part)?;
            }
        } else {
            self.write(disk, t)?;
        }
        reach("written");
        if self.bug != Bug::EarlyAcknowledgement && disk.flush().is_err() {
            self.failed = true;
            return Err(CommitError::Disk);
        }
        reach("durable");
        self.found.push(t.clone());
        Ok(())
    }

    fn committed(&self) -> Vec<Transaction> {
        let mut found = self.found.clone();
        match self.bug {
            Bug::Reversed => found.reverse(),
            Bug::Invents => found.push(Transaction {
                key: 0xBAD,
                records: Vec::new(),
            }),
            _ => {}
        }
        found
    }
}
