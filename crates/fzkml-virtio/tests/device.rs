//! The block driver against a model device that follows the standard, and
//! against one that lies. tools/qtest runs it against QEMU's device.

use fzkml_virtio::block::{Block, BlockError};
use fzkml_virtio::fuzz::{Lie, Model, QUEUE_BYTES, find, run};
use fzkml_virtio::queue::{Broken, Queue, Segment};
use fzkml_virtio::{Error, Platform};

fn started(m: &mut Model) -> Result<Block, Error> {
    let layout = m.layout().unwrap();
    Block::start(m, layout, None)
}

#[test]
fn reads_writes_and_flushes() {
    let mut m = Model::default();
    let mut disk = started(&mut m).unwrap();
    assert_eq!((disk.info().block_size, disk.info().blocks), (512, 16));
    assert!(disk.info().write_cache && !disk.info().read_only);
    disk.write(&mut m, 3, &[7; 1024]).unwrap();
    assert_eq!(m.disk[1536..2560], [7; 1024]);
    let mut back = [0; 2048];
    disk.read(&mut m, 2, &mut back).unwrap();
    assert_eq!(back, m.disk[1024..3072]);
    disk.flush(&mut m).unwrap();
    assert_eq!(m.requests, 3);
    // An empty request asks the device for nothing.
    disk.write(&mut m, 0, &[]).unwrap();
    disk.read(&mut m, 16, &mut []).unwrap();
    assert_eq!(m.requests, 3);
    disk.stop(&mut m).unwrap();
}

#[test]
fn an_answer_that_makes_no_sense_ends_the_use_of_the_device() {
    let mut lies = vec![
        Lie::Silent { after: 1 },
        Lie::Skipped { after: 1 },
        // More than was asked for, and less.
        Lie::UsedLen {
            after: 1,
            value: 514,
        },
        Lie::UsedLen {
            after: 1,
            value: 512,
        },
        Lie::UsedLen { after: 1, value: 0 },
        Lie::UsedLen {
            after: 1,
            value: u32::MAX,
        },
        // A status no device writes, and the one the driver put there.
        Lie::Status { after: 1, value: 3 },
        Lie::Status {
            after: 1,
            value: 0xFF,
        },
        // The index stays, goes back, and runs ahead.
        Lie::UsedIndex { after: 1, value: 1 },
        Lie::UsedIndex { after: 1, value: 0 },
        Lie::UsedIndex { after: 1, value: 3 },
        Lie::UsedIndex {
            after: 1,
            value: 0x8000,
        },
    ];
    // A descriptor inside a request, one that is free, and ones that do not
    // exist: 0x1_0000 is 0 when cut to 16 bits.
    lies.extend(
        [1, 2, 3, 4, 0xFFFF, 0x1_0000, u32::MAX].map(|value| Lie::UsedId { after: 1, value }),
    );
    for lie in lies {
        let mut m = Model::with(lie);
        let mut disk = started(&mut m).unwrap();
        disk.write(&mut m, 0, &[1; 512]).unwrap();
        let mut back = [0x5A; 512];
        assert_eq!(
            disk.read(&mut m, 0, &mut back),
            Err(BlockError::Gone),
            "{lie:?}"
        );
        assert_eq!(back, [0x5A; 512], "{lie:?}: nothing was handed out");
        let sent = m.requests;
        assert_eq!(disk.write(&mut m, 0, &[1; 512]), Err(BlockError::Gone));
        assert_eq!(disk.flush(&mut m), Err(BlockError::Gone));
        assert_eq!(disk.read(&mut m, 0, &mut []), Err(BlockError::Gone));
        assert_eq!(m.requests, sent, "{lie:?}: it is not asked again");
    }
}

#[test]
fn an_error_the_device_reports_does_not_end_its_use() {
    for value in [1, 2] {
        let mut m = Model::with(Lie::Status { after: 0, value });
        let mut disk = started(&mut m).unwrap();
        assert_eq!(disk.flush(&mut m), Err(BlockError::Device));
        disk.flush(&mut m).unwrap();
    }
}

#[test]
fn a_device_that_vanishes_at_any_moment() {
    for reads in [u32::MAX, 0] {
        for after in 0..=255 {
            let mut m = Model::with(Lie::Removed { after, reads });
            let layout = m.layout().unwrap();
            let Ok(mut disk) = Block::start(&mut m, layout, None) else {
                continue;
            };
            let result: Vec<_> = (0..300)
                .map(|_| {
                    m.steps = 0;
                    let result = disk.flush(&mut m);
                    assert!(m.steps < 8, "noticed at once, not when the time is up");
                    result
                })
                .collect();
            let first = result.iter().position(Result::is_err).unwrap();
            assert!(result[first..].iter().all(|r| *r == Err(BlockError::Gone)));
        }
    }
}

#[test]
fn a_device_that_cannot_be_used_does_not_start() {
    let register = |offset, after, value| Lie::Register {
        offset,
        after,
        value,
    };
    for (lie, error) in [
        // Reset never ends: here, for as long as it is asked once.
        (register(0x12, 0, 0), Error::Queue),
        (register(0x18, 0, 2), Error::Queue),
        (register(0x1C, 0, 1), Error::Queue),
        (register(0x1E, 0, 0x40), Error::Structure),
        // The features are not taken: the fourth status after the reset.
        (register(0x14, 6, 3), Error::Features),
        // Block sizes of 0, and of 768.
        (register(0x200 + 21, 0, 0), Error::Configuration),
        (register(0x200 + 21, 0, 3), Error::Configuration),
        // A size in bytes that does not fit 64 bits.
        (register(0x200 + 7, 0, 0xFF), Error::Configuration),
    ] {
        assert_eq!(
            started(&mut Model::with(lie)).unwrap_err(),
            error,
            "{lie:?}"
        );
    }
    let mut old = Model::default();
    old.features &= !(1 << 32);
    assert_eq!(started(&mut old).unwrap_err(), Error::Features);
    // A volatile cache that cannot be flushed.
    let mut m = Model::default();
    m.features &= !(1 << 9);
    assert_eq!(started(&mut m).unwrap_err(), Error::Configuration);
    // No cache and no flush request: every write is through.
    m.config[32] = 0;
    let mut disk = started(&mut m).unwrap();
    assert!(!disk.info().write_cache);
    disk.flush(&mut m).unwrap();
    assert_eq!(m.requests, 0);
}

#[test]
fn a_configuration_that_changes_is_read_again() {
    let mut m = Model::with(Lie::Register {
        offset: 0x15,
        after: 1,
        value: 9,
    });
    assert_eq!(started(&mut m).unwrap().info().blocks, 16);
    let mut honest = Model::default();
    started(&mut honest).unwrap();
    // 33 bytes and the version before and after them.
    assert_eq!(m.steps, honest.steps + 35);
}

#[test]
fn the_largest_request_the_device_takes() {
    let mut m = Model::default();
    m.features |= 1 << 1;
    m.config[8..12].copy_from_slice(&1100u32.to_le_bytes());
    let mut disk = started(&mut m).unwrap();
    assert_eq!(disk.info().max_transfer, 1024);
    disk.write(&mut m, 0, &[1; 1024]).unwrap();
    assert_eq!(disk.write(&mut m, 0, &[1; 1536]), Err(BlockError::Range));
    m.config[8..12].copy_from_slice(&511u32.to_le_bytes());
    assert_eq!(started(&mut m).unwrap_err(), Error::Queue);
}

#[test]
fn structures_that_are_not_valid_are_skipped() {
    let good = find(&[]).unwrap();
    for changes in [
        // Common structure: type unknown, too short, in a BAR that does not
        // exist, in one the device lacks, past the end, not aligned.
        &[(0x43, 9)][..],
        &[(0x4C, 0x37)],
        &[(0x44, 6)],
        &[(0x44, 0)],
        &[(0x49, 0x40)],
        &[(0x4B, 0xFF)],
        &[(0x48, 2)],
        // Notifications: the capability too short for its last field.
        &[(0x52, 16)],
        // The list itself.
        &[(0x41, 0x40)],
    ] {
        assert!(find(changes).is_err(), "{changes:?}");
    }
    // A second common structure does not replace the first: the result is
    // the same as with a type nobody knows in its place.
    assert_eq!(find(&[(0x67, 1)]), find(&[(0x67, 9)]));
    assert_ne!(find(&[(0x67, 1)]), Ok(good));
}

#[test]
fn the_queue_gives_out_only_free_descriptors() {
    let mut m = Model::default();
    let mut q = Queue::<4>::new(&mut m, 0, false);
    let part = |n: usize, writable| Segment {
        offset: QUEUE_BYTES + 16 * n,
        len: 16,
        writable,
    };
    let a = q.submit(&mut m, &[part(0, false), part(1, true)]).unwrap();
    let b = q.submit(&mut m, &[part(2, true)]).unwrap();
    assert_ne!(a, b);
    assert_eq!(
        q.submit(&mut m, &[part(3, false), part(4, true)]),
        None,
        "one is left"
    );
    assert_eq!(q.in_flight(), 2);
    assert_eq!(q.pop(&mut m), Ok(None));
    // The device answers the second one first, twice.
    let used = (16 * 4 + 6 + 2 * 4usize).next_multiple_of(4);
    for slot in 0..2 {
        m.dma_write(used + 4 + 8 * slot, &u32::from(b).to_le_bytes());
        m.dma_write(used + 8 + 8 * slot, &16u32.to_le_bytes());
    }
    m.dma_store(used + 2, 2);
    let done = q.pop(&mut m).unwrap().unwrap();
    assert_eq!((done.token, done.written), (b, 16));
    assert_eq!(q.pop(&mut m), Err(Broken));
    assert_eq!(q.submit(&mut m, &[part(2, true)]), None, "broken for good");
}

#[test]
fn fuzz_seeds() {
    for seed in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus")).unwrap() {
        run(&std::fs::read(seed.unwrap().path()).unwrap());
    }
    // Every kind of lie, at every early moment.
    for kind in 0..10u8 {
        for after in 0..64 {
            for value in [0, 1, 3, 0xFF] {
                let mut data = vec![
                    kind, after, value, after, value, value, value, value, 0, 0, 0, 0,
                ];
                for i in 0..30u8 {
                    data.extend([i, i % 11, i % 6]);
                }
                run(&data);
            }
        }
    }
}

#[test]
fn requests_outside_the_disk_are_not_sent() {
    let mut m = Model::default();
    let mut disk = started(&mut m).unwrap();
    for (first, bytes) in [
        (16, 512),
        (15, 1024),
        (u64::MAX, 512),
        (0, 511),
        (0, 5 * 512),
    ] {
        assert_eq!(
            disk.write(&mut m, first, &vec![0; bytes]),
            Err(BlockError::Range)
        );
        assert_eq!(
            disk.read(&mut m, first, &mut vec![0; bytes]),
            Err(BlockError::Range)
        );
    }
    assert_eq!(m.requests, 0);
}

#[test]
fn a_length_above_what_the_request_allowed_breaks_the_queue() {
    for (written, ok) in [(16, true), (17, false)] {
        let mut m = Model::default();
        let mut q = Queue::<4>::new(&mut m, 0, false);
        let segment = Segment {
            offset: QUEUE_BYTES,
            len: 16,
            writable: true,
        };
        let token = q.submit(&mut m, &[segment]).unwrap();
        let used = (16 * 4 + 6 + 2 * 4usize).next_multiple_of(4);
        m.dma_write(used + 4, &u32::from(token).to_le_bytes());
        m.dma_write(used + 8, &u32::to_le_bytes(written));
        m.dma_store(used + 2, 1);
        assert_eq!(q.pop(&mut m).is_ok(), ok);
    }
}

#[test]
fn a_write_the_device_only_claims_to_have_done_fails() {
    let mut m = Model::with(Lie::Skipped { after: 1 });
    let mut disk = started(&mut m).unwrap();
    disk.write(&mut m, 0, &[1; 512]).unwrap();
    assert_eq!(disk.write(&mut m, 0, &[2; 512]), Err(BlockError::Gone));
}

#[test]
fn a_device_pulled_during_a_request_is_noticed_at_once() {
    let mut m = Model::with(Lie::Pulled { after: 1 });
    let mut disk = started(&mut m).unwrap();
    disk.flush(&mut m).unwrap();
    m.steps = 0;
    assert_eq!(disk.flush(&mut m), Err(BlockError::Gone));
    assert!(m.steps < 8, "{} steps", m.steps);
}

#[test]
fn a_device_that_was_given_up_can_be_started_again() {
    for lie in [
        Lie::Silent { after: 1 },
        Lie::Skipped { after: 1 },
        Lie::UsedId { after: 1, value: 3 },
        Lie::UsedIndex { after: 1, value: 9 },
        Lie::Status { after: 1, value: 7 },
    ] {
        let mut m = Model::with(lie);
        let layout = m.layout().unwrap();
        let mut disk = started(&mut m).unwrap();
        disk.write(&mut m, 0, &[1; 512]).unwrap();
        assert_eq!(disk.write(&mut m, 1, &[2; 512]), Err(BlockError::Gone));
        disk.stop(&mut m).unwrap();
        // It behaves from now on.
        m.lie = None;
        let mut disk = Block::start(&mut m, layout, None).unwrap();
        disk.write(&mut m, 1, &[3; 512]).unwrap();
        let mut back = [0; 1024];
        disk.read(&mut m, 0, &mut back).unwrap();
        assert_eq!((back[0], back[512]), (1, 3), "{lie:?}");
    }
}

#[test]
fn a_device_that_does_not_reset_is_reported() {
    let mut m = Model::default();
    let disk = started(&mut m).unwrap();
    m.lie = Some(Lie::Removed {
        after: 0,
        reads: u32::MAX,
    });
    assert_eq!(disk.stop(&mut m), Err(Error::Reset));
    assert_eq!(started(&mut m).unwrap_err(), Error::Reset);
}

#[test]
fn interrupts_only_when_a_vector_was_given() {
    let mut m = Model::default();
    let layout = m.layout().unwrap();
    let mut disk = Block::start(&mut m, layout, Some(0)).unwrap();
    for _ in 0..3 {
        disk.flush(&mut m).unwrap();
    }
    assert_eq!(m.interrupts, 3);
    disk.stop(&mut m).unwrap();
    let mut disk = Block::start(&mut m, layout, None).unwrap();
    disk.flush(&mut m).unwrap();
    assert_eq!(m.interrupts, 3);
    // A vector the device has no room for, and the value for none.
    for vector in [1, 0xFFFF] {
        assert_eq!(
            Block::start(&mut m, layout, Some(vector)).unwrap_err(),
            Error::Interrupt
        );
    }
}

#[test]
fn a_queue_that_is_polled_asks_for_no_interrupts() {
    let mut m = Model::default();
    for (interrupts, flags) in [(false, [1, 0]), (true, [0, 0])] {
        Queue::<4>::new(&mut m, 0, interrupts);
        let mut now = [9; 2];
        m.dma_read(16 * 4, &mut now);
        assert_eq!(now, flags);
    }
}

#[test]
fn the_queue_indices_wrap_around() {
    // Both ring indices are 16 bits: go past them twice.
    let mut m = Model::default();
    let mut disk = started(&mut m).unwrap();
    for i in 0..140_000u32 {
        if i % 1000 == 0 {
            let block = [(i / 1000) as u8; 512];
            disk.write(&mut m, 5, &block).unwrap();
            let mut back = [0; 512];
            disk.read(&mut m, 5, &mut back).unwrap();
            assert_eq!(back, block);
        } else {
            disk.flush(&mut m).unwrap();
        }
    }
}
