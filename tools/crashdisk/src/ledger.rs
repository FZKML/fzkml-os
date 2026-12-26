//! Checks a transactional store against power cuts, whatever its format
//! (KOS-410).
//!
//! A [`Store`] is run once on a disk that logs every write and flush
//! ([`record`]). Then the power is cut, in the model of [`Log`], after every
//! event and in many ways, and the store is opened again on each result
//! ([`examine`]). It is cut again while it recovers, and the request that was
//! in flight is repeated. ADR 0010, "Crash semantics", says what must hold;
//! [`Wrong`] lists the ways in which it can fail to.
//!
//! The store names its own fault points through [`Reach`]: the persistence
//! service (KOS-408) will report `K1` to `K6` there, and [`Report::points`]
//! then says how many images were cut exactly at each.
//!
//! Everything is computed from the log and seeds: the same run gives the same
//! report, and a [`Problem`] names the image that shows it.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;

use crate::{Cut, Event, Log, SECTOR, Tear};

/// The disk reported a failure. The request may or may not have happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskError;

/// What a store reads and writes: whole sectors.
pub trait Disk {
    fn sectors(&mut self) -> u64;
    fn read(&mut self, sector: u64, out: &mut [u8]) -> Result<(), DiskError>;
    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError>;
    fn flush(&mut self) -> Result<(), DiskError>;
}

/// An ordered list of records that becomes durable as a whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transaction {
    /// What makes a repetition recognisable.
    pub key: u64,
    pub records: Vec<Vec<u8>>,
}

/// Why a store did not commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitError {
    /// This key was committed with other records, or a newer writer exists.
    Refused,
    /// There is no room. Nothing has changed.
    Full,
    /// The disk failed. The store must commit nothing more until it is
    /// opened again.
    Disk,
}

/// Told when a commit has reached a named point.
pub type Reach<'a> = dyn FnMut(&'static str) + 'a;

/// A store under test.
pub trait Store {
    /// Make a transaction durable. `Ok` is the acknowledgement. Committing
    /// the same transaction again is `Ok` and changes nothing.
    fn commit(
        &mut self,
        disk: &mut dyn Disk,
        t: &Transaction,
        reach: &mut Reach<'_>,
    ) -> Result<(), CommitError>;

    /// Everything committed, oldest first, as a client would be told.
    fn committed(&self) -> Vec<Transaction>;
}

/// Open a store on a disk, as after a start or a power cut. It may write.
pub type Open<'a> = dyn Fn(&mut dyn Disk) -> Result<Box<dyn Store>, String> + 'a;

/// A disk in memory that logs what it is told.
#[derive(Clone, Debug)]
pub struct Recorder {
    log: Log,
    now: Vec<u8>,
    /// Flushes until one fails.
    fail_flush: Option<u32>,
}

impl Recorder {
    #[must_use]
    pub fn new(contents: Vec<u8>) -> Self {
        Self {
            log: Log::new(contents.clone()),
            now: contents,
            fail_flush: None,
        }
    }

    /// Let the flush after `good` more fail, once.
    pub fn fail_flush_after(&mut self, good: u32) {
        self.fail_flush = Some(good);
    }

    #[must_use]
    pub fn log(&self) -> &Log {
        &self.log
    }
}

impl Disk for Recorder {
    fn sectors(&mut self) -> u64 {
        (self.now.len() / SECTOR) as u64
    }

    fn read(&mut self, sector: u64, out: &mut [u8]) -> Result<(), DiskError> {
        let from = usize::try_from(sector)
            .ok()
            .and_then(|s| s.checked_mul(SECTOR))
            .ok_or(DiskError)?;
        let end = from.checked_add(out.len()).ok_or(DiskError)?;
        out.copy_from_slice(self.now.get(from..end).ok_or(DiskError)?);
        Ok(())
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
        let event = Event::Write {
            sector,
            data: data.to_vec(),
        };
        if !self.log.push(event) {
            return Err(DiskError);
        }
        self.now[sector as usize * SECTOR..][..data.len()].copy_from_slice(data);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        let fails = self.fail_flush == Some(0);
        self.fail_flush = self.fail_flush.and_then(|n| n.checked_sub(1));
        self.log.push(if fails {
            Event::FlushFailed
        } else {
            Event::Flush
        });
        if fails { Err(DiskError) } else { Ok(()) }
    }
}

/// What a store was asked and what it said, by the number of events the
/// disk had logged at that moment.
#[derive(Clone, Debug, Default)]
pub struct History {
    begun: Vec<(usize, Transaction)>,
    /// The key and what the store answered.
    answered: Vec<(usize, u64, Result<(), CommitError>)>,
    points: Vec<(usize, &'static str)>,
}

impl History {
    /// Commit each transaction in turn, and note what happens. `position`
    /// says how many events the disk has logged so far.
    pub fn run(
        &mut self,
        store: &mut dyn Store,
        disk: &mut dyn Disk,
        work: &[Transaction],
        position: &dyn Fn() -> usize,
    ) {
        for t in work {
            self.begun.push((position(), t.clone()));
            let points = &mut self.points;
            let answer = store.commit(disk, t, &mut |name| points.push((position(), name)));
            self.answered.push((position(), t.key, answer));
        }
    }

    /// Transactions the store refused, had no room for, or could not write.
    #[must_use]
    pub fn not_committed(&self) -> Vec<(u64, CommitError)> {
        self.answered
            .iter()
            .filter_map(|(_, key, a)| a.err().map(|e| (*key, e)))
            .collect()
    }

    fn acknowledged(&self, after: usize) -> impl Iterator<Item = u64> {
        self.answered
            .iter()
            .filter(move |(at, _, answer)| *at <= after && answer.is_ok())
            .map(|(_, key, _)| *key)
    }

    /// The names of the points reached when this many events were logged.
    fn points(&self, after: usize) -> Vec<&'static str> {
        let mut names: Vec<_> = self
            .points
            .iter()
            .filter(|(at, _)| *at == after)
            .map(|(_, name)| *name)
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// The last transaction that had begun, and may be in flight.
    fn current(&self, after: usize) -> Option<&Transaction> {
        let begun = self.begun.iter().take_while(|(at, _)| *at <= after);
        begun.last().map(|(_, t)| t)
    }
}

/// Counts writes and flushes on the way to the disk.
struct Counted<'a> {
    disk: &'a mut dyn Disk,
    events: &'a Cell<usize>,
}

impl Disk for Counted<'_> {
    fn sectors(&mut self) -> u64 {
        self.disk.sectors()
    }

    fn read(&mut self, sector: u64, out: &mut [u8]) -> Result<(), DiskError> {
        self.disk.read(sector, out)
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
        self.events.set(self.events.get() + 1);
        self.disk.write(sector, data)
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        self.events.set(self.events.get() + 1);
        self.disk.flush()
    }
}

/// Run `work` on a new store and return the log and the history. With
/// `fail_flush`, the flush after that many good ones fails once; the store
/// is still given the rest of the work, as clients would.
pub fn record(
    open: &Open<'_>,
    contents: Vec<u8>,
    work: &[Transaction],
    fail_flush: Option<u32>,
) -> Result<(Log, History), String> {
    let mut disk = Recorder::new(contents);
    let mut store = open(&mut disk)?;
    if let Some(good) = fail_flush {
        disk.fail_flush_after(good);
    }
    let mut history = History::default();
    let seen = Cell::new(disk.log.events().len());
    let mut counted = Counted {
        disk: &mut disk,
        events: &seen,
    };
    history.run(&mut *store, &mut counted, work, &|| seen.get());
    Ok((disk.log, history))
}

/// What a store got wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Wrong {
    /// It did not open on a state that a power cut can leave.
    RecoveryFailed,
    /// An acknowledged transaction is not there.
    Lost(u64),
    /// Only some of a transaction's records are there.
    Incomplete(u64),
    /// A transaction's records are not what was given.
    Corrupt(u64),
    /// A transaction is there more than once.
    Duplicate(u64),
    /// A transaction is there that nobody had asked for yet.
    Invented(u64),
    /// Transactions are not in the order in which they were made.
    Order(u64),
    /// Repeating the request in flight, or making a new one, failed.
    CannotContinue(u64),
    /// Other records were accepted for a key that is committed.
    Substituted(u64),
}

/// When the power went for the last time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// While the work was done.
    Running,
    /// While the store was opened after that: after this many of the events
    /// of its recovery.
    Recovering { after: usize, cut: Cut },
    /// Not again: the request in flight was repeated.
    Repeated,
}

/// One wrong result. `log.crash(after, cut, tear)` is the disk that shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub wrong: Wrong,
    pub after: usize,
    pub cut: Cut,
    pub tear: Tear,
    pub stage: Stage,
    /// The fault points at which the store was when the power went. Empty
    /// if it was between two.
    pub points: Vec<&'static str>,
}

/// What [`examine`] did and found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Disks left by a cut while the work was done.
    pub images: usize,
    /// Disks left by a second cut, during recovery.
    pub during_recovery: usize,
    /// Images cut exactly at each fault point: as if the machine had
    /// stopped there.
    pub points: BTreeMap<&'static str, usize>,
    pub problems: Vec<Problem>,
}

impl Report {
    /// Each kind of problem found, without the key.
    #[must_use]
    pub fn kinds(&self) -> Vec<&'static str> {
        let mut kinds: Vec<_> = self
            .problems
            .iter()
            .map(|p| match p.wrong {
                Wrong::RecoveryFailed => "recovery failed",
                Wrong::Lost(_) => "lost",
                Wrong::Incomplete(_) => "incomplete",
                Wrong::Corrupt(_) => "corrupt",
                Wrong::Duplicate(_) => "duplicate",
                Wrong::Invented(_) => "invented",
                Wrong::Order(_) => "order",
                Wrong::CannotContinue(_) => "cannot continue",
                Wrong::Substituted(_) => "substituted",
            })
            .collect();
        kinds.sort_unstable();
        kinds.dedup();
        kinds
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} crash images, {} more cut during recovery, {} wrong",
            self.images,
            self.during_recovery,
            self.problems.len()
        )?;
        for (point, images) in &self.points {
            let of = |p: &&Problem| p.points.contains(point);
            let wrong = self.problems.iter().filter(of).count();
            write!(f, "\n  at {point}: {images} images, {wrong} wrong")?;
        }
        if let Some(p) = self.problems.first() {
            write!(f, "\n  first: {p:?}")?;
        }
        Ok(())
    }
}

/// How much to try.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    /// Seeded cuts after each event, besides the four extreme ones.
    pub cuts: u64,
    /// The same during each recovery.
    pub recovery_cuts: u64,
}

/// Compare what a store reports with what was asked of it and what it had
/// acknowledged when the power went.
fn judge(history: &History, after: usize, found: &[Transaction]) -> Vec<Wrong> {
    let mut wrong = Vec::new();
    let mut last = None;
    for (i, t) in found.iter().enumerate() {
        if found[..i].iter().any(|earlier| earlier.key == t.key) {
            wrong.push(Wrong::Duplicate(t.key));
            continue;
        }
        let Some(position) = history
            .begun
            .iter()
            .position(|(at, b)| *at < after && b.key == t.key)
        else {
            wrong.push(Wrong::Invented(t.key));
            continue;
        };
        if last.is_some_and(|l| l > position) {
            wrong.push(Wrong::Order(t.key));
        }
        last = last.max(Some(position));
        let given = &history.begun[position].1.records;
        if t.records != *given {
            let partial =
                t.records.len() < given.len() && t.records.iter().all(|r| given.contains(r));
            wrong.push(if partial {
                Wrong::Incomplete(t.key)
            } else {
                Wrong::Corrupt(t.key)
            });
        }
    }
    for key in history.acknowledged(after) {
        if !found.iter().any(|t| t.key == key) {
            wrong.push(Wrong::Lost(key));
        }
    }
    wrong
}

/// Cut the power after every event of `log`, open the store on what is left,
/// and check it against `history`.
#[must_use]
pub fn examine(open: &Open<'_>, log: &Log, history: &History, budget: Budget) -> Report {
    let mut report = Report::default();
    for after in 0..=log.events().len() {
        let points = history.points(after);
        for cut in log.cuts(after, budget.cuts) {
            // Whole sectors for the extreme cuts and half of the others.
            let tear = match cut {
                Cut::Random(s) if s % 2 == 1 => Tear::Bytes,
                _ => Tear::Sectors,
            };
            report.images += 1;
            for point in &points {
                *report.points.entry(point).or_default() += 1;
            }
            let mut add = |stage, wrong| {
                report.problems.push(Problem {
                    wrong,
                    after,
                    cut,
                    tear,
                    stage,
                    points: points.clone(),
                });
            };

            let mut disk = Recorder::new(log.crash(after, cut, tear));
            let mut store = match open(&mut disk) {
                Ok(store) => store,
                Err(_) => {
                    add(Stage::Running, Wrong::RecoveryFailed);
                    continue;
                }
            };
            for w in judge(history, after, &store.committed()) {
                add(Stage::Running, w);
            }

            // The power goes again while the store recovers, or just after.
            let recovery = disk.log.clone();
            for second in 1..=recovery.events().len() {
                for again in recovery.cuts(second, budget.recovery_cuts) {
                    report.during_recovery += 1;
                    let stage = Stage::Recovering {
                        after: second,
                        cut: again,
                    };
                    let mut disk = Recorder::new(recovery.crash(second, again, Tear::Sectors));
                    match open(&mut disk) {
                        Ok(store) => judge(history, after, &store.committed())
                            .into_iter()
                            .for_each(|w| add(stage, w)),
                        Err(_) => add(stage, Wrong::RecoveryFailed),
                    }
                }
            }

            // The caller did not hear an answer, and asks again.
            if let Some(t) = history.current(after) {
                for w in repeat(open, &mut *store, &mut disk, t) {
                    add(Stage::Repeated, w);
                }
            }
        }
    }
    report
}

/// Commit `t` again, try to change it, commit a new transaction, and open
/// the store once more: each is there exactly once.
fn repeat(
    open: &Open<'_>,
    store: &mut dyn Store,
    disk: &mut Recorder,
    t: &Transaction,
) -> Vec<Wrong> {
    let new = Transaction {
        key: u64::MAX,
        records: vec![b"after the crash".to_vec()],
    };
    let mut expected = Vec::new();
    for t in [t, &new] {
        match store.commit(disk, t, &mut |_| {}) {
            Ok(()) => expected.push(t),
            // It was full before the crash too.
            Err(CommitError::Full) => {}
            Err(_) => return vec![Wrong::CannotContinue(t.key)],
        }
    }
    let mut wrong = Vec::new();
    if expected.contains(&t) {
        let mut other = t.clone();
        other.records.push(b"something else".to_vec());
        if store.commit(disk, &other, &mut |_| {}).is_ok() {
            wrong.push(Wrong::Substituted(t.key));
        }
    }
    let Ok(store) = open(disk) else {
        wrong.push(Wrong::RecoveryFailed);
        return wrong;
    };
    let found = store.committed();
    for t in expected {
        match found.iter().filter(|f| f.key == t.key).count() {
            0 => wrong.push(Wrong::Lost(t.key)),
            1 => {}
            _ => wrong.push(Wrong::Duplicate(t.key)),
        }
        if found.iter().any(|f| f.key == t.key && f != t) {
            wrong.push(Wrong::Corrupt(t.key));
        }
    }
    wrong
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transaction(key: u64, records: &[&[u8]]) -> Transaction {
        Transaction {
            key,
            records: records.iter().map(|r| r.to_vec()).collect(),
        }
    }

    /// Says what it was told to say.
    #[derive(Clone)]
    struct Fixed(Vec<Transaction>, Result<(), CommitError>);

    impl Store for Fixed {
        fn commit(
            &mut self,
            _: &mut dyn Disk,
            _: &Transaction,
            _: &mut Reach<'_>,
        ) -> Result<(), CommitError> {
            self.1
        }

        fn committed(&self) -> Vec<Transaction> {
            self.0.clone()
        }
    }

    /// 1 begins at event 0 and is acknowledged at 2; 2 begins at 2.
    fn history() -> History {
        History {
            begun: vec![
                (0, transaction(1, &[b"a", b"b"])),
                (2, transaction(2, &[b"c"])),
            ],
            answered: vec![(2, 1, Ok(())), (4, 2, Err(CommitError::Disk))],
            points: Vec::new(),
        }
    }

    #[test]
    fn each_verdict_at_its_exact_event() {
        let one = transaction(1, &[b"a", b"b"]);
        let two = transaction(2, &[b"c"]);
        let both = [one.clone(), two.clone()];
        let h = history();
        for (after, found, wrong) in [
            (0, &[][..], vec![]),
            // Nothing was written yet, so it cannot be there.
            (0, &both[..1], vec![Wrong::Invented(1)]),
            (1, &[], vec![]),
            (1, &both[..1], vec![]),
            // From this event on it is acknowledged.
            (2, &[], vec![Wrong::Lost(1)]),
            (2, &both, vec![Wrong::Invented(2)]),
            (3, &both, vec![]),
            // The answer was an error, so either is right.
            (4, &both, vec![]),
            (4, &both[..1], vec![]),
            (4, &[two, one.clone()], vec![Wrong::Order(1)]),
            (4, &[one.clone(), one], vec![Wrong::Duplicate(1)]),
            (4, &[transaction(1, &[b"b"])], vec![Wrong::Incomplete(1)]),
            (4, &[transaction(1, &[b"x"])], vec![Wrong::Corrupt(1)]),
            (4, &[transaction(1, &[b"b", b"a"])], vec![Wrong::Corrupt(1)]),
        ] {
            assert_eq!(judge(&h, after, found), wrong, "{after} {found:?}");
        }
        let current = |after| h.current(after).map(|t| t.key);
        assert_eq!([current(1), current(2)], [Some(1), Some(2)]);
    }

    #[test]
    fn each_verdict_on_repeating() {
        let t = transaction(1, &[b"a"]);
        let new = transaction(u64::MAX, &[b"after the crash"]);
        let changed = transaction(1, &[b"b"]);
        let try_one = |found: &[Transaction], answer, opens: bool| {
            let mut store = Fixed(found.to_vec(), answer);
            let again = store.clone();
            let open = move |_: &mut dyn Disk| match opens {
                true => Ok(Box::new(again.clone()) as Box<dyn Store>),
                false => Err(String::new()),
            };
            repeat(&open, &mut store, &mut Recorder::new(Vec::new()), &t)
        };
        let good = [t.clone(), new.clone()];
        // This store accepts anything, so each has a substitution as well.
        let other = Wrong::Substituted(1);
        assert_eq!(try_one(&good, Ok(()), true), [other]);
        assert_eq!(
            try_one(&good, Ok(()), false),
            [other, Wrong::RecoveryFailed]
        );
        assert_eq!(
            try_one(&[], Ok(()), true),
            [other, Wrong::Lost(1), Wrong::Lost(u64::MAX)]
        );
        assert_eq!(
            try_one(&[changed, new], Ok(()), true),
            [other, Wrong::Corrupt(1)]
        );
        assert_eq!(
            try_one(&good, Err(CommitError::Refused), true),
            [Wrong::CannotContinue(1)]
        );
        assert_eq!(try_one(&[], Err(CommitError::Full), true), []);
    }

    /// Opening writes one sector, and no later opening accepts it.
    #[test]
    fn a_cut_after_the_last_event_of_recovery_is_tried() {
        let open = |disk: &mut dyn Disk| {
            let mut sector = [0; SECTOR];
            disk.read(0, &mut sector).map_err(|_| String::new())?;
            if sector[0] != 0 {
                return Err("opened before".into());
            }
            disk.write(0, &[1; SECTOR]).map_err(|_| String::new())?;
            Ok(Box::new(Fixed(Vec::new(), Ok(()))) as Box<dyn Store>)
        };
        let budget = Budget {
            cuts: 0,
            recovery_cuts: 0,
        };
        let log = Log::new(vec![0; SECTOR]);
        let report = examine(&open, &log, &History::default(), budget);
        assert!(!report.problems.is_empty());
        for p in &report.problems {
            assert_eq!(p.wrong, Wrong::RecoveryFailed);
            assert!(matches!(p.stage, Stage::Recovering { after: 1, .. }));
        }
    }
}
