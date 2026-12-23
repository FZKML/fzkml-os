//! Power cuts under the block driver (KOS-404, KOS-410). Needs the pinned
//! QEMU, so the tests are ignored by default; tools/ci/os-qemu.sh runs them.
//!
//! **The commit protocol here is a stand-in,** written for this test, to show
//! that the harness accepts a correct one and catches broken ones. The storage
//! service does not exist yet (KOS-408), and nothing here is evidence about
//! it or about its fault points K1 to K6.

use std::path::Path;

use fzkml_crashdisk::ledger::{Budget, Disk, DiskError, History, Store, Transaction, examine};
use fzkml_crashdisk::{Cut, SECTOR, Server, Tear, standin};
use fzkml_qtest::{Driver, Machine};
use fzkml_virtio::block::{Block, DATA, DEVICE_IDS};
use fzkml_virtio::transport::VENDOR;

/// Sectors in a slot: a header, then the record.
const SLOT: u64 = 9;
const RECORD: usize = 8 * SECTOR;
const COMMITS: u64 = 12;
const RANDOM_CUTS: u64 = 40;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Bug {
    None,
    /// The record is not flushed before the header that names it.
    HeaderBeforeRecord,
    /// The commit is acknowledged before the last flush.
    EarlyAcknowledgement,
    /// The new record overwrites the only good one.
    OneSlot,
}

fn record(n: u64) -> Vec<u8> {
    (0..RECORD).map(|i| (n * 7 + i as u64 / 3) as u8).collect()
}

fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01B3)
    })
}

/// The header: the commit's number and a checksum over it. It does not cover
/// the record, so that the order of the writes is what protects that.
fn header(n: u64) -> Vec<u8> {
    let mut h = vec![0; SECTOR];
    h[..8].copy_from_slice(&n.to_le_bytes());
    h[8..16].copy_from_slice(&hash(&n.to_le_bytes()).to_le_bytes());
    h
}

fn commit(d: &mut Driver, disk: &mut Block, n: u64, bug: Bug) {
    let slot = if bug == Bug::OneSlot { 0 } else { n % 2 * SLOT };
    disk.write(d, slot + 1, &record(n)).unwrap();
    if bug != Bug::HeaderBeforeRecord {
        disk.flush(d).unwrap();
    }
    disk.write(d, slot, &header(n)).unwrap();
    if bug != Bug::EarlyAcknowledgement {
        disk.flush(d).unwrap();
    }
}

/// The newest commit on a disk, and whether its record is whole.
fn recover(image: &[u8]) -> Option<(u64, bool)> {
    (0..2)
        .filter_map(|slot| {
            let at = (slot * SLOT) as usize * SECTOR;
            let word = |i: usize| u64::from_le_bytes(image[at + i..at + i + 8].try_into().unwrap());
            let n = word(0);
            (n > 0 && word(8) == hash(&n.to_le_bytes()))
                .then(|| (n, image[at + SECTOR..][..RECORD] == record(n)))
        })
        .max()
}

/// A disk server in `dir`, and a machine whose driver has started on it.
fn start(dir: &Path) -> (Server, Driver, Block) {
    let server = Server::start(&dir.join("disk"), vec![0; 64 * SECTOR]).unwrap();
    let drive = format!(
        "if=none,id=d0,format=raw,file=nbd:unix:{}",
        dir.join("disk").display()
    );
    let machine = Machine::start(&[
        "-drive",
        &drive,
        "-device",
        "virtio-blk-pci,drive=d0,disable-legacy=on",
    ])
    .expect("QEMU starts");
    let mut d = Driver::new(machine, VENDOR, &DEVICE_IDS, DATA + RECORD);
    let layout = d.virtio().unwrap();
    let disk = Block::start(&mut d, layout, None).unwrap();
    assert!(disk.info().write_cache);
    (server, d, disk)
}

/// Commit through QEMU and the driver, then cut the power after every write
/// and flush. Returns the images tried and what was wrong with some.
fn run(bug: Bug) -> (usize, Vec<String>) {
    let dir = std::env::temp_dir().join(format!("fzkml-crash-{}-{bug:?}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (server, mut d, mut disk) = start(&dir);
    // Where in the log each commit began and was acknowledged.
    let (mut begun, mut acknowledged) = (Vec::new(), Vec::new());
    for n in 1..=COMMITS {
        begun.push(server.position());
        commit(&mut d, &mut disk, n, bug);
        acknowledged.push(server.position());
    }
    let log = server.log();
    let _ = std::fs::remove_dir_all(&dir);

    let (mut images, mut wrong) = (0, Vec::new());
    for after in 0..=log.events().len() {
        let least = acknowledged.iter().filter(|a| **a <= after).count() as u64;
        let most = begun.iter().filter(|b| **b < after).count() as u64;
        for cut in log.cuts(after, RANDOM_CUTS) {
            // The header fits one sector, and is protected by a checksum
            // against tearing inside it.
            let tear = if matches!(cut, Cut::Random(s) if s % 2 == 1) {
                Tear::Bytes
            } else {
                Tear::Sectors
            };
            images += 1;
            let (n, whole) = recover(&log.crash(after, cut, tear)).unwrap_or((0, true));
            if n < least || n > most || !whole {
                wrong.push(format!(
                    "after event {after}, {cut:?}, {tear:?}: commit {n}, whole {whole}, expected {least} to {most}"
                ));
            }
        }
    }
    (images, wrong)
}

#[test]
#[ignore = "needs QEMU"]
fn a_correct_commit_protocol_survives_every_cut() {
    let (images, wrong) = run(Bug::None);
    println!(
        "{COMMITS} commits, {images} crash images, {} wrong",
        wrong.len()
    );
    assert!(images > 1000);
    assert!(wrong.is_empty(), "{}", wrong[0]);
}

#[test]
#[ignore = "needs QEMU"]
fn broken_commit_protocols_are_caught() {
    for bug in [
        Bug::HeaderBeforeRecord,
        Bug::EarlyAcknowledgement,
        Bug::OneSlot,
    ] {
        let (images, wrong) = run(bug);
        println!(
            "{bug:?}: {} of {images} crash images wrong; first {}",
            wrong.len(),
            wrong.first().map_or("none", |w| w)
        );
        assert!(!wrong.is_empty(), "{bug:?} was not caught");
    }
}

/// The disk of a virtual machine, through the VirtIO driver.
struct Virtual(Driver, Block);

impl Disk for Virtual {
    fn sectors(&mut self) -> u64 {
        self.1.info().blocks
    }

    fn read(&mut self, sector: u64, out: &mut [u8]) -> Result<(), DiskError> {
        self.1.read(&mut self.0, sector, out).map_err(|_| DiskError)
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
        self.1
            .write(&mut self.0, sector, data)
            .map_err(|_| DiskError)
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        self.1.flush(&mut self.0).map_err(|_| DiskError)
    }
}

/// The ledger checker on a log that came through the driver and QEMU. The
/// store is `standin`, not the persistence service: that one takes its place
/// here when it exists (KOS-408).
#[test]
#[ignore = "needs QEMU"]
fn a_store_behind_the_driver_and_qemu_is_judged_the_same() {
    use standin::{Bug, Log};
    let work: Vec<_> = (1..=6u64)
        .map(|key| Transaction {
            key,
            records: vec![record(key)[..900].to_vec(), vec![key as u8; 40]],
        })
        .collect();
    for (bug, kind) in [
        (Bug::None, None),
        (Bug::EarlyAcknowledgement, Some("lost")),
        (Bug::FramePerRecord, Some("incomplete")),
        (Bug::WritesRepeats, Some("duplicate")),
        (Bug::NoChecksum, Some("corrupt")),
        (Bug::RefusesTornTail, Some("recovery failed")),
    ] {
        let dir = std::env::temp_dir().join(format!("fzkml-ledger-{}-{bug:?}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (server, d, block) = start(&dir);
        let mut disk = Virtual(d, block);
        let mut store = Log::open(&mut disk, bug).unwrap();
        let mut history = History::default();
        history.run(&mut store, &mut disk, &work, &|| server.position());
        assert!(history.not_committed().is_empty());

        let open =
            |disk: &mut dyn Disk| Log::open(disk, bug).map(|s| Box::new(s) as Box<dyn Store>);
        let budget = Budget {
            cuts: 24,
            recovery_cuts: 2,
        };
        let report = examine(&open, &server.log(), &history, budget);
        println!("{bug:?}: {report}");
        match kind {
            None => assert_eq!(report.problems, []),
            Some(kind) => assert!(report.kinds().contains(&kind), "{bug:?}"),
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
