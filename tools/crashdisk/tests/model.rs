//! The crash model by itself: which images it allows, and which it does not.

use std::collections::BTreeSet;

use fzkml_crashdisk::{Cut, Event, Log, SECTOR, Tear};

fn write(sector: u64, bytes: &[u8]) -> Event {
    Event::Write {
        sector,
        data: bytes.iter().flat_map(|b| [*b; SECTOR]).collect(),
    }
}

/// A disk of four sectors, each named by its first byte.
fn log(events: &[Event]) -> Log {
    let mut log = Log::new([10, 11, 12, 13].iter().flat_map(|b| [*b; SECTOR]).collect());
    for e in events {
        assert!(log.push(e.clone()));
    }
    log
}

fn names(image: &[u8]) -> Vec<u8> {
    image
        .chunks(SECTOR)
        .map(|s| {
            assert!(s.iter().all(|b| *b == s[0]), "a torn sector");
            s[0]
        })
        .collect()
}

fn seen(log: &Log, after: usize) -> BTreeSet<Vec<u8>> {
    log.cuts(after, 500)
        .into_iter()
        .map(|cut| names(&log.crash(after, cut, Tear::Sectors)))
        .collect()
}

#[test]
fn every_allowed_image_appears_and_no_other() {
    // Sectors 0 and 1 in one write, then sector 1 again.
    let log = log(&[write(0, &[1, 2]), write(1, &[3])]);
    let all: BTreeSet<_> = [10, 1]
        .into_iter()
        .flat_map(|a| [11, 2, 3].map(|b| vec![a, b, 12, 13]))
        .collect();
    assert_eq!(seen(&log, 2), all);
    assert_eq!(seen(&log, 0), [vec![10, 11, 12, 13]].into());
    // Before the second write its bytes are nowhere.
    assert!(seen(&log, 1).iter().all(|i| i[1] != 3));
}

#[test]
fn a_flush_makes_earlier_writes_durable_and_no_later_ones() {
    let log = log(&[write(0, &[1]), Event::Flush, write(1, &[2])]);
    assert_eq!(seen(&log, 2), [vec![1, 11, 12, 13]].into());
    assert_eq!(
        seen(&log, 3),
        [vec![1, 11, 12, 13], vec![1, 2, 12, 13]].into()
    );
    assert_eq!(names(&log.contents()), [1, 2, 12, 13]);
}

#[test]
fn the_extreme_cuts() {
    let log = log(&[write(0, &[1]), write(1, &[2]), write(2, &[3])]);
    for (cut, image) in [
        (Cut::NothingKept, [10, 11, 12, 13]),
        (Cut::AllKept, [1, 2, 3, 13]),
        (Cut::OnlyLast, [10, 11, 3, 13]),
        (Cut::AllButFirst, [10, 2, 3, 13]),
    ] {
        assert_eq!(names(&log.crash(3, cut, Tear::Sectors)), image, "{cut:?}");
    }
}

#[test]
fn one_sector_may_tear_and_only_if_asked() {
    let log = log(&[write(0, &[1, 2])]);
    let mut torn = 0;
    for seed in 0..200 {
        let image = log.crash(1, Cut::Random(seed), Tear::Bytes);
        let mixed: Vec<_> = image
            .chunks(SECTOR)
            .filter(|s| s.iter().any(|b| *b != s[0]))
            .collect();
        assert!(mixed.len() <= 1);
        for s in mixed {
            // New bytes, then old ones.
            let at = s.iter().position(|b| *b != s[0]).unwrap();
            assert!(s[0] < 10 && s[at..].iter().all(|b| *b >= 10));
            torn += 1;
        }
        assert_eq!(
            image,
            log.crash(1, Cut::Random(seed), Tear::Bytes),
            "repeatable"
        );
    }
    assert!(torn > 50, "{torn}");
}

#[test]
fn writes_that_are_not_whole_sectors_inside_the_disk_are_refused() {
    let mut log = log(&[]);
    for (sector, len) in [
        (0, 0),
        (0, 511),
        (4, SECTOR),
        (3, 2 * SECTOR),
        (u64::MAX, SECTOR),
    ] {
        let data = vec![0; len];
        assert!(!log.push(Event::Write { sector, data }));
    }
    assert!(log.events().is_empty());
}
