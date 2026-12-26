//! `fzkml-virtio`'s block driver against QEMU's virtio-blk (KOS-404). Needs
//! the pinned QEMU, so the tests are ignored by default; tools/ci/os-qemu.sh
//! runs them. The host reads the image file itself to check what was written.

use std::path::{Path, PathBuf};

use fzkml_qtest::{Driver, Machine};
use fzkml_virtio::Platform;
use fzkml_virtio::block::{Block, BlockError, DATA, DEVICE_IDS};
use fzkml_virtio::transport::VENDOR;

const SIZE: usize = 4 << 20;

/// A file in the temporary folder, removed at the end.
struct Image(PathBuf);

impl Image {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("fzkml-{}-{name}.img", std::process::id()));
        std::fs::write(&path, pattern(7, SIZE)).unwrap();
        Self(path)
    }

    fn bytes(&self) -> Vec<u8> {
        std::fs::read(&self.0).unwrap()
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Bytes that differ from block to block, from a fixed seed.
fn pattern(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

fn driver(drive: &str, device: &str) -> Driver {
    let device = format!("virtio-blk-pci,id=disk,drive=d0,bus=rp1,{device}");
    let machine = Machine::start(&[
        "-device",
        "pcie-root-port,id=rp1,chassis=1,addr=0x2.0",
        "-drive",
        &format!("if=none,id=d0,{drive}"),
        "-device",
        &device,
    ])
    .expect("QEMU starts");
    Driver::new(machine, VENDOR, &DEVICE_IDS, DATA + 128 * 1024)
}

fn raw(path: &Path) -> String {
    format!("format=raw,file={}", path.display())
}

fn start(d: &mut Driver) -> Block {
    let layout = d.virtio().unwrap();
    Block::start(d, layout, None).unwrap()
}

#[test]
#[ignore = "needs QEMU"]
fn written_and_flushed_data_is_identical_on_the_host() {
    let image = Image::new("write");
    let mut expected = image.bytes();
    let mut d = driver(&raw(&image.0), "disable-legacy=on");
    let mut disk = start(&mut d);
    let info = disk.info();
    println!("{info:?}");
    assert_eq!((info.block_size, info.blocks), (512, (SIZE / 512) as u64));
    assert!(!info.read_only && info.write_cache);
    assert_eq!(info.max_transfer, 128 * 1024);

    // First, last, one block, the largest request, and one overwritten.
    let end = info.blocks;
    for (i, (first, bytes)) in [
        (0, 512),
        (end - 1, 512),
        (3, 4096),
        (1000, 128 * 1024),
        (1001, 1024),
        (end - 256, 128 * 1024),
    ]
    .into_iter()
    .enumerate()
    {
        let data = pattern(100 + i as u64, bytes);
        disk.write(&mut d, first, &data).unwrap();
        let at = first as usize * 512;
        expected[at..at + bytes].copy_from_slice(&data);
        let mut back = vec![0; bytes];
        disk.read(&mut d, first, &mut back).unwrap();
        assert!(back == data, "request {i} reads back");
    }
    disk.flush(&mut d).unwrap();
    // QEMU still runs: what the host reads now came through the flush.
    assert!(image.bytes() == expected, "the whole image is as expected");
    // The rest of the disk reads as the host wrote it.
    let mut back = vec![0; 128 * 1024];
    disk.read(&mut d, 5000, &mut back).unwrap();
    assert!(back == expected[5000 * 512..5000 * 512 + back.len()]);
    disk.stop(&mut d).unwrap();
}

#[test]
#[ignore = "needs QEMU"]
fn many_requests_wrap_the_rings() {
    let image = Image::new("many");
    let mut d = driver(&raw(&image.0), "disable-legacy=on");
    let mut disk = start(&mut d);
    let mut expected = image.bytes();
    for i in 0..300u64 {
        let data = pattern(i, 512);
        let first = i * 17 % disk.info().blocks;
        disk.write(&mut d, first, &data).unwrap();
        expected[first as usize * 512..][..512].copy_from_slice(&data);
        if i % 50 == 49 {
            disk.flush(&mut d).unwrap();
            assert!(image.bytes() == expected, "after write {i}");
        }
    }
}

#[test]
#[ignore = "needs QEMU"]
fn devices_describe_themselves() {
    let image = Image::new("info");
    // 4 KiB blocks and no volatile cache; and a device that also speaks the
    // old protocol.
    let mut d = driver(
        &format!("{},cache=writethrough", raw(&image.0)),
        "logical_block_size=4096,physical_block_size=4096",
    );
    let mut disk = start(&mut d);
    let info = disk.info();
    assert_eq!((info.block_size, info.blocks), (4096, (SIZE / 4096) as u64));
    assert!(!info.write_cache);
    let data = pattern(1, 8192);
    disk.write(&mut d, 2, &data).unwrap();
    disk.flush(&mut d).unwrap();
    assert!(image.bytes()[2 * 4096..4 * 4096] == data);
    assert_eq!(disk.write(&mut d, 0, &data[..512]), Err(BlockError::Range));
    // QEMU locks the image while it runs.
    drop(d);

    let mut d = driver(
        &format!("{},readonly=on", raw(&image.0)),
        "disable-legacy=on",
    );
    let mut disk = start(&mut d);
    assert!(disk.info().read_only);
    assert_eq!(disk.write(&mut d, 0, &[0; 512]), Err(BlockError::ReadOnly));
    let mut back = [0; 512];
    disk.read(&mut d, 0, &mut back).unwrap();
    assert!(back == image.bytes()[..512]);
}

#[test]
#[ignore = "needs QEMU"]
fn requests_outside_the_disk_are_not_sent() {
    let image = Image::new("range");
    let before = image.bytes();
    let mut d = driver(&raw(&image.0), "disable-legacy=on");
    let mut disk = start(&mut d);
    let end = disk.info().blocks;
    for (first, bytes) in [
        (end, 512),
        (end - 1, 1024),
        (u64::MAX, 512),
        (0, 511),
        (0, 128 * 1024 + 512),
    ] {
        assert_eq!(
            disk.write(&mut d, first, &vec![1; bytes]),
            Err(BlockError::Range)
        );
        assert_eq!(
            disk.read(&mut d, first, &mut vec![0; bytes]),
            Err(BlockError::Range)
        );
    }
    disk.flush(&mut d).unwrap();
    assert!(image.bytes() == before);
}

#[test]
#[ignore = "needs QEMU"]
fn a_failed_write_or_flush_is_reported() {
    let image = Image::new("errors");
    let rules = std::env::temp_dir().join(format!("fzkml-{}-rules", std::process::id()));
    // Sector 40 cannot be written; the first flush fails.
    std::fs::write(
        &rules,
        "[inject-error]\nevent = \"none\"\niotype = \"write\"\nsector = \"40\"\nerrno = \"5\"\n\n\
         [inject-error]\nevent = \"none\"\niotype = \"flush\"\nerrno = \"5\"\nonce = \"on\"\n",
    )
    .unwrap();
    let drive = format!(
        "format=raw,werror=report,rerror=report,file=blkdebug:{}:{}",
        rules.display(),
        image.0.display()
    );
    let mut d = driver(&drive, "disable-legacy=on");
    let mut disk = start(&mut d);
    let data = pattern(3, 512);
    assert_eq!(disk.write(&mut d, 40, &data), Err(BlockError::Device));
    // The device still works after an error it reported itself.
    disk.write(&mut d, 41, &data).unwrap();
    assert_eq!(disk.flush(&mut d), Err(BlockError::Device));
    disk.flush(&mut d).unwrap();
    let _ = std::fs::remove_file(&rules);
    assert!(image.bytes()[41 * 512..42 * 512] == data);
}

#[test]
#[ignore = "needs QEMU"]
fn a_removed_device_gives_an_error_and_not_a_hang() {
    let image = Image::new("removed");
    let mut d = driver(&raw(&image.0), "disable-legacy=on");
    let mut disk = start(&mut d);
    disk.write(&mut d, 0, &pattern(9, 512)).unwrap();
    d.unplug("disk");
    let begun = std::time::Instant::now();
    let mut back = [0x5A; 512];
    assert_eq!(disk.read(&mut d, 0, &mut back), Err(BlockError::Gone));
    assert_eq!(back, [0x5A; 512], "nothing was handed out");
    assert_eq!(disk.write(&mut d, 0, &back), Err(BlockError::Gone));
    assert_eq!(disk.flush(&mut d), Err(BlockError::Gone));
    println!("three errors in {:?}", begun.elapsed());
}

/// A disk that takes a second for each request after the first: a request
/// that is pending in the device, not one it never saw.
fn slow(image: &Image) -> (Driver, Block) {
    let mut d = driver(
        &format!("{},throttling.iops-total=1", raw(&image.0)),
        "disable-legacy=on",
    );
    let mut disk = start(&mut d);
    disk.write(&mut d, 0, &pattern(1, 512)).unwrap();
    disk.write(&mut d, 0, &pattern(1, 512)).unwrap();
    assert!(d.last_wait > 100, "it is slow: {} waits", d.last_wait);
    (d, disk)
}

#[test]
#[ignore = "needs QEMU"]
fn a_request_that_takes_too_long_times_out() {
    let image = Image::new("slow");
    let (mut d, mut disk) = slow(&image);
    d.patience = 50;
    assert_eq!(disk.write(&mut d, 1, &[1; 512]), Err(BlockError::Gone));
    assert_eq!(d.last_wait, 50);
    // The late answer is not taken for the answer to a new request.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(disk.flush(&mut d), Err(BlockError::Gone));
    // After a reset the device works again.
    disk.stop(&mut d).unwrap();
    d.patience = 5000;
    let mut disk = start(&mut d);
    disk.flush(&mut d).unwrap();
}

#[test]
#[ignore = "needs QEMU"]
fn a_device_removed_during_a_request_ends_it() {
    let image = Image::new("during");
    let (mut d, mut disk) = slow(&image);
    d.unplug_during_wait = Some((3, "disk"));
    let data = pattern(2, 512);
    let result = disk.write(&mut d, 1, &data);
    assert!(
        d.unplug_during_wait.is_none(),
        "it was removed in the middle"
    );
    assert!(d.last_wait < 10, "after {} waits", d.last_wait);
    // QEMU finishes what is pending before it lets a device go. Either
    // answer is right, but success has to be true.
    println!("write in flight at removal: {result:?}");
    match result {
        Ok(()) => assert!(image.bytes()[512..1024] == data),
        Err(e) => assert_eq!(e, BlockError::Gone),
    }
    assert_eq!(disk.flush(&mut d), Err(BlockError::Gone));
}

#[test]
#[ignore = "needs QEMU"]
fn a_device_whose_bus_mastering_goes_off_is_given_up() {
    let image = Image::new("quiet");
    let mut d = driver(&raw(&image.0), "disable-legacy=on");
    let mut disk = start(&mut d);
    let before = image.bytes();
    fzkml_pci::quiesce(&mut d.machine, &d.function).unwrap();
    assert_eq!(disk.write(&mut d, 0, &[1; 512]), Err(BlockError::Gone));
    assert!(image.bytes() == before);
}

#[test]
#[ignore = "needs QEMU"]
fn every_request_interrupts_and_a_polled_device_does_not() {
    let image = Image::new("interrupts");
    let mut d = driver(&raw(&image.0), "disable-legacy=on");
    d.interrupts(1);
    let layout = d.virtio().unwrap();
    let mut disk = Block::start(&mut d, layout, Some(0)).unwrap();
    for i in 0..50u64 {
        disk.write(&mut d, i, &pattern(i, 512)).unwrap();
        // The answer can be seen before the interrupt was waited for.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while d.woken == 0 && !d.fired(0) {
            assert!(std::time::Instant::now() < deadline, "no interrupt");
        }
        d.woken = 0;
    }
    disk.flush(&mut d).unwrap();
    disk.stop(&mut d).unwrap();
    d.fired(0);
    d.woken = 0;

    let mut disk = Block::start(&mut d, layout, None).unwrap();
    for i in 0..50 {
        disk.write(&mut d, i, &pattern(i, 512)).unwrap();
    }
    disk.flush(&mut d).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(d.woken == 0 && !d.fired(0));
    for i in 0..50 {
        assert_eq!(image.bytes()[i * 512..][..512], pattern(i as u64, 512));
    }
}

#[test]
#[ignore = "needs QEMU"]
fn a_driver_that_died_is_replaced_after_a_function_reset() {
    // ADR 0009, "Crash and restart": the driver is gone with a read in
    // flight, the function is reset, its buffer is cleared, and a new driver
    // starts on it.
    let image = Image::new("crashed");
    let (mut d, mut disk) = slow(&image);
    d.patience = 3;
    let mut out = [0; 512];
    assert_eq!(disk.read(&mut d, 2, &mut out), Err(BlockError::Gone));

    let function = d.function;
    fzkml_pci::reset(&mut d.machine, &function, &mut |ms| {
        std::thread::sleep(std::time::Duration::from_millis(ms.into()));
    })
    .unwrap();
    assert!(!fzkml_pci::bus_master(&mut d.machine, function.at));
    let cleared = vec![0x3C; DATA + 1024];
    d.dma_write(0, &cleared);
    // Longer than the read would have taken.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let mut now = vec![0; cleared.len()];
    d.dma_read(0, &mut now);
    assert!(now == cleared, "the old request still reached the buffer");

    fzkml_pci::allow_bus_master(&mut d.machine, function.at).unwrap();
    d.patience = 5000;
    let mut disk = start(&mut d);
    disk.read(&mut d, 2, &mut out).unwrap();
    assert!(out[..] == image.bytes()[1024..1536]);
}
