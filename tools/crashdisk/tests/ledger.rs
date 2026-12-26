//! The checker for transactional stores: it accepts a correct stand-in, and
//! names what is wrong with each broken one. Nothing here is evidence about
//! the persistence service (KOS-408), which does not exist yet.

use fzkml_crashdisk::ledger::{
    Budget, CommitError, Disk, Recorder, Report, Stage, Store, Transaction, examine, record,
};
use fzkml_crashdisk::standin::{Bug, Log};
use fzkml_crashdisk::{Cut, SECTOR, Tear};

const BUDGET: Budget = Budget {
    cuts: 24,
    recovery_cuts: 2,
};

/// Transactions of one to three records, from a few bytes to three sectors.
fn work() -> Vec<Transaction> {
    (1..=6u64)
        .map(|key| Transaction {
            key,
            records: (0..=key % 3)
                .map(|r| {
                    let len = [20, 700, 1500][((key + r) % 3) as usize];
                    (0..len).map(|i| (key * 31 + r * 7 + i) as u8).collect()
                })
                .collect(),
        })
        .collect()
}

fn try_all(bug: Bug, sectors: usize, fail_flush: Option<u32>) -> (Report, Vec<(u64, CommitError)>) {
    let open = |disk: &mut dyn Disk| Log::open(disk, bug).map(|s| Box::new(s) as Box<dyn Store>);
    let (log, history) = record(&open, vec![0; sectors * SECTOR], &work(), fail_flush).unwrap();
    let report = examine(&open, &log, &history, BUDGET);
    (report, history.not_committed())
}

#[test]
fn a_correct_store_passes_every_cut() {
    let (report, refused) = try_all(Bug::None, 64, None);
    println!("{report}");
    assert!(refused.is_empty());
    assert_eq!(report.problems, []);
    assert!(report.images > 150 && report.during_recovery > 500);
    // Every fault point the store names was cut after.
    assert_eq!(
        report.points.keys().copied().collect::<Vec<_>>(),
        ["begin", "durable", "written"]
    );
    // At "written" nothing is flushed, so there are many possible disks; at
    // the other two there is one for each of the six transactions.
    assert_eq!(
        report.points.values().copied().collect::<Vec<_>>(),
        [6, 6, 6 * (4 + BUDGET.cuts as usize)]
    );
}

#[test]
fn the_same_run_gives_the_same_report() {
    assert_eq!(
        try_all(Bug::NoChecksum, 64, None).0,
        try_all(Bug::NoChecksum, 64, None).0
    );
}

#[test]
fn each_fault_is_found_and_named() {
    for (bug, kind) in [
        (Bug::EarlyAcknowledgement, "lost"),
        (Bug::NoChecksum, "corrupt"),
        (Bug::FramePerRecord, "incomplete"),
        (Bug::WritesRepeats, "duplicate"),
        (Bug::RefusesTornTail, "recovery failed"),
        (Bug::ErasesFirst, "lost"),
        (Bug::AcceptsSubstitution, "substituted"),
        (Bug::Reversed, "order"),
        (Bug::Invents, "invented"),
    ] {
        let (report, _) = try_all(bug, 64, None);
        println!("{bug:?}: {:?}\n{report}", report.kinds());
        assert!(report.kinds().contains(&kind), "{bug:?}");
        if bug == Bug::ErasesFirst {
            // Only a second cut, during recovery, shows this one.
            assert!(
                report
                    .problems
                    .iter()
                    .all(|p| matches!(p.stage, Stage::Recovering { .. }))
            );
        }
    }
}

#[test]
fn a_problem_can_be_made_again_from_what_it_says() {
    let bug = Bug::EarlyAcknowledgement;
    let open = |disk: &mut dyn Disk| Log::open(disk, bug).map(|s| Box::new(s) as Box<dyn Store>);
    let (log, history) = record(&open, vec![0; 64 * SECTOR], &work(), None).unwrap();
    let report = examine(&open, &log, &history, BUDGET);
    let p = &report.problems[0];
    let store = open(&mut Recorder::new(log.crash(p.after, p.cut, p.tear))).unwrap();
    assert_eq!(p.stage, Stage::Running);
    assert!(store.committed().is_empty(), "{p:?}");
}

#[test]
fn a_failed_flush_ends_writing_until_the_store_is_opened_again() {
    for good in 0..6 {
        let (report, refused) = try_all(Bug::None, 64, Some(good));
        assert_eq!(report.problems, [], "flush {good}");
        // The one that failed, and all after it.
        let keys: Vec<_> = (u64::from(good) + 1..=6)
            .map(|k| (k, CommitError::Disk))
            .collect();
        assert_eq!(refused, keys);
    }
    let (report, _) = try_all(Bug::IgnoresFailedFlush, 64, Some(2));
    println!("{report}");
    assert!(report.kinds().contains(&"lost"));
}

#[test]
fn a_full_disk_loses_nothing() {
    let (report, refused) = try_all(Bug::None, 12, None);
    println!("{report}");
    assert!(refused.iter().any(|(_, e)| *e == CommitError::Full));
    assert_eq!(report.problems, []);
    let (report, _) = try_all(Bug::OverwritesWhenFull, 12, None);
    assert!(report.kinds().contains(&"lost"));
}

#[test]
fn an_older_writer_is_fenced() {
    let work = work();
    let mut results = Vec::new();
    for bug in [Bug::None, Bug::NoFence] {
        let mut disk = Recorder::new(vec![0; 64 * SECTOR]);
        let mut old = Log::open(&mut disk, bug).unwrap();
        old.commit(&mut disk, &work[0], &mut |_| {}).unwrap();
        let mut new = Log::open(&mut disk, bug).unwrap();
        assert_eq!(new.committed(), work[..1]);
        let late = old.commit(&mut disk, &work[1], &mut |_| {});
        new.commit(&mut disk, &work[2], &mut |_| {}).unwrap();
        let after = Log::open(&mut disk, bug).unwrap().committed();
        results.push((late, after == [work[0].clone(), work[2].clone()]));
    }
    // Without the fence, the older writer is told that its transaction is
    // durable, and the newer one overwrites it.
    assert_eq!(results, [(Err(CommitError::Refused), true), (Ok(()), true)]);
}

#[test]
fn writes_before_a_failed_flush_stay_in_doubt() {
    let mut disk = Recorder::new(vec![0; 2 * SECTOR]);
    disk.write(0, &[1; SECTOR]).unwrap();
    disk.fail_flush_after(0);
    assert!(disk.flush().is_err());
    disk.write(1, &[2; SECTOR]).unwrap();
    disk.flush().unwrap();
    let seen = |d: &Recorder| {
        let log = d.log();
        let after = log.events().len();
        let mut all: Vec<_> = log
            .cuts(after, 40)
            .into_iter()
            .map(|c| {
                let image = log.crash(after, c, Tear::Sectors);
                (image[0], image[SECTOR])
            })
            .collect();
        all.sort_unstable();
        all.dedup();
        all
    };
    // The later flush covers only what was written after the failed one.
    assert_eq!(seen(&disk), [(0, 2), (1, 2)]);
    // Writing it again and flushing ends the doubt.
    disk.write(0, &[3; SECTOR]).unwrap();
    disk.flush().unwrap();
    assert_eq!(seen(&disk), [(3, 2)]);
    assert_eq!(
        disk.log().cuts(disk.log().events().len(), 40),
        [Cut::AllKept]
    );
}
