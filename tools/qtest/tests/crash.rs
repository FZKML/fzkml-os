//! Power cuts under the block driver (KOS-404, KOS-410). Needs the pinned
//! QEMU, so the tests are ignored by default; tools/ci/os-qemu.sh runs them.
//!
//! **The commit protocol here is a stand-in,** written for this test, to show
//! that the harness accepts a correct one and catches broken ones. The storage
//! service does not exist yet (KOS-408), and nothing here is evidence about
//! it or about its fault points K1 to K6.

use fzkml_crashdisk::{Cut, SECTOR, Server, Tear};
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

/// Commit through QEMU and the driver, then cut the power after every write
/// and flush. Returns the images tried and what was wrong with some.
fn run(bug: Bug) -> (usize, Vec<String>) {
    let dir = std::env::temp_dir().join(format!("fzkml-crash-{}-{bug:?}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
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
    let mut disk = Block::start(&mut d, layout, None).unwrap();
    assert!(disk.info().write_cache);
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
