//! `fzkml-virtio`'s network driver against QEMU's virtio-net (KOS-502). Needs
//! the pinned QEMU, so the tests are ignored by default; tools/ci/os-qemu.sh
//! runs them.
//!
//! The other end of the wire is a socket of the test itself: QEMU sends each
//! frame as one datagram and takes each datagram as one frame.

use std::io::ErrorKind;
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fzkml_qtest::{Driver, Machine};
use fzkml_virtio::Platform;
use fzkml_virtio::net::{
    BUFFERS, DEVICE_IDS, DMA_BYTES, LARGEST_FRAME, Network, NetworkError, Vectors,
};
use fzkml_virtio::transport::VENDOR;
use serde_json::json;

const MAC: [u8; 6] = [0x52, 0x54, 0, 0x12, 0x34, 0x56];

struct Wire {
    socket: UnixDatagram,
    dir: PathBuf,
}

impl Wire {
    fn send(&self, frame: &[u8]) -> std::io::Result<()> {
        self.socket
            .send_to(frame, self.dir.join("qemu"))
            .map(|n| assert_eq!(n, frame.len()))
    }

    fn receive(&self) -> Option<Vec<u8>> {
        let mut buffer = vec![0; 4096];
        match self.socket.recv(&mut buffer) {
            Ok(n) => {
                buffer.truncate(n);
                Some(buffer)
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => None,
            Err(e) => panic!("{e}"),
        }
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn connected(name: &str) -> (Driver, Network, Wire) {
    let dir = std::env::temp_dir().join(format!("fzkml-net-{}-{name}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let socket = UnixDatagram::bind(dir.join("test")).unwrap();
    socket.set_nonblocking(true).unwrap();
    let path = |name| dir.join(name).display().to_string();
    let netdev = format!(
        "dgram,id=n0,local.type=unix,local.path={},remote.type=unix,remote.path={}",
        path("qemu"),
        path("test")
    );
    let machine = Machine::start(&[
        "-device",
        "pcie-root-port,id=rp1,chassis=1,addr=0x2.0",
        "-netdev",
        &netdev,
        "-device",
        "virtio-net-pci,id=net,netdev=n0,bus=rp1,mac=52:54:00:12:34:56,romfile=,disable-legacy=on",
    ])
    .expect("QEMU starts");
    let mut d = Driver::new(machine, VENDOR, &DEVICE_IDS, DMA_BYTES);
    let layout = d.virtio().unwrap();
    let network = Network::start(&mut d, layout, None).unwrap();
    (d, network, Wire { socket, dir })
}

/// A frame to `to` with `len` bytes, different for each `n`.
fn frame(to: [u8; 6], n: u32, len: usize) -> Vec<u8> {
    let mut f = to.to_vec();
    f.extend([0x02, 0, 0, 0, 0, 1, 0x88, 0xB5]);
    f.extend(n.to_le_bytes());
    let mut x = n.wrapping_mul(0x9E37_79B9) | 1;
    while f.len() < len {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        f.push(x as u8);
    }
    f.truncate(len);
    f
}

/// Ask until there is an answer, for at most ten seconds.
fn until<T>(mut ask: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(answer) = ask() {
            return answer;
        }
        assert!(Instant::now() < deadline, "nothing came");
        std::thread::sleep(Duration::from_millis(1));
    }
}

const LENGTHS: [usize; 6] = [60, 61, 64, 1000, LARGEST_FRAME - 1, LARGEST_FRAME];

#[test]
#[ignore = "needs QEMU"]
fn frames_are_byte_exact_in_both_directions() {
    let (mut d, mut network, wire) = connected("exact");
    assert_eq!(network.mac(), MAC);
    let mut out = [0; LARGEST_FRAME];
    // Three times around both rings.
    let count = 3 * BUFFERS as u32 + 5;
    for n in 0..count {
        let sent = frame([0xFF; 6], n, LENGTHS[n as usize % LENGTHS.len()]);
        network.send(&mut d, &sent).unwrap();
        assert!(until(|| wire.receive()) == sent, "frame {n} out");

        let sent = frame(MAC, 1000 + n, LENGTHS[n as usize % LENGTHS.len()]);
        wire.send(&sent).unwrap();
        let len = until(|| network.receive(&mut d, &mut out).unwrap());
        assert!(out[..len] == sent, "frame {n} in");
    }
    println!("{count} frames each way, {LENGTHS:?} bytes");
    assert_eq!(network.receive(&mut d, &mut out), Ok(None));
    assert_eq!(wire.receive(), None);
    network.stop(&mut d).unwrap();
}

#[test]
#[ignore = "needs QEMU"]
fn a_full_transmit_queue_pushes_back_and_loses_nothing() {
    let (mut d, mut network, wire) = connected("transmit");
    // Nobody reads the wire, so its socket fills, then the queue does.
    let mut accepted = 0;
    loop {
        match network.send(&mut d, &frame([0xFF; 6], accepted, 200)) {
            Ok(()) => accepted += 1,
            Err(e) => {
                assert_eq!(e, NetworkError::WouldBlock);
                // It stays full: QEMU is not still working on it.
                std::thread::sleep(Duration::from_millis(100));
                match network.send(&mut d, &frame([0xFF; 6], accepted, 200)) {
                    Ok(()) => accepted += 1,
                    Err(_) => break,
                }
            }
        }
        assert!(accepted < 100_000, "no end");
    }
    println!("pushed back after {accepted} frames");
    assert!(accepted >= BUFFERS as u32);
    // Every accepted frame arrives once, in order, and the refused one never.
    for n in 0..accepted {
        assert!(
            until(|| wire.receive()) == frame([0xFF; 6], n, 200),
            "frame {n}"
        );
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(wire.receive(), None);
    // And the queue works again.
    let last = frame([0xFF; 6], 7, 60);
    network.send(&mut d, &last).unwrap();
    assert!(until(|| wire.receive()) == last);
}

#[test]
#[ignore = "needs QEMU"]
fn a_receiver_that_falls_behind_pushes_back_and_loses_nothing() {
    let (mut d, mut network, wire) = connected("receive");
    let mut sent = 0;
    let mut full = 0;
    while full < 20 {
        match wire.send(&frame(MAC, sent, 300)) {
            Ok(()) => (sent, full) = (sent + 1, 0),
            Err(e) => {
                assert_eq!(e.kind(), ErrorKind::WouldBlock);
                std::thread::sleep(Duration::from_millis(5));
                full += 1;
            }
        }
        assert!(sent < 100_000, "no end");
    }
    println!("pushed back after {sent} frames");
    assert!(sent > BUFFERS as u32);
    let mut out = [0; LARGEST_FRAME];
    for n in 0..sent {
        let len = until(|| network.receive(&mut d, &mut out).unwrap());
        assert!(out[..len] == frame(MAC, n, 300), "frame {n}");
    }
    assert_eq!(network.receive(&mut d, &mut out), Ok(None));
}

#[test]
#[ignore = "needs QEMU"]
fn link_changes_are_seen() {
    let (mut d, mut network, _wire) = connected("link");
    for up in [true, false, true] {
        d.machine
            .monitor("set_link", json!({"name": "net", "up": up}));
        assert_eq!(network.link_up(&mut d), Ok(up));
    }
}

#[test]
#[ignore = "needs QEMU"]
fn a_removed_card_gives_an_error_and_not_a_hang() {
    let (mut d, mut network, wire) = connected("removed");
    network.send(&mut d, &frame([0xFF; 6], 1, 60)).unwrap();
    until(|| wire.receive());
    d.unplug("net");
    let mut out = [0; LARGEST_FRAME];
    assert_eq!(
        network.send(&mut d, &frame([0xFF; 6], 2, 60)),
        Err(NetworkError::Gone)
    );
    assert_eq!(network.receive(&mut d, &mut out), Err(NetworkError::Gone));
    assert_eq!(network.link_up(&mut d), Err(NetworkError::Gone));
}

#[test]
#[ignore = "needs QEMU"]
fn frames_that_do_not_fit_are_not_sent() {
    let (mut d, mut network, wire) = connected("range");
    for len in [0, 13, LARGEST_FRAME + 1] {
        assert_eq!(
            network.send(&mut d, &vec![0; len]),
            Err(NetworkError::Range)
        );
    }
    let mut small = [0; LARGEST_FRAME - 1];
    assert_eq!(
        network.receive(&mut d, &mut small),
        Err(NetworkError::Range)
    );
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(wire.receive(), None);
}

#[test]
#[ignore = "needs QEMU"]
fn frames_and_link_changes_interrupt() {
    let (mut d, network, wire) = connected("interrupts");
    network.stop(&mut d).unwrap();
    d.interrupts(3);
    let layout = d.virtio().unwrap();
    let vectors = Vectors {
        receive: 0,
        transmit: 1,
        link: 2,
    };
    let mut network = Network::start(&mut d, layout, Some(vectors)).unwrap();
    let mut out = [0; LARGEST_FRAME];
    for n in 0..20 {
        let f = frame(MAC, n, 100);
        wire.send(&f).unwrap();
        until(|| d.fired(0).then_some(()));
        assert_eq!(network.receive(&mut d, &mut out), Ok(Some(100)));
        assert!(!d.fired(1) && !d.fired(2), "only its own vector");

        network.send(&mut d, &f).unwrap();
        until(|| d.fired(1).then_some(()));
        assert!(until(|| wire.receive()) == f);
        assert!(!d.fired(0) && !d.fired(2), "only its own vector");
    }
    for up in [false, true] {
        d.machine
            .monitor("set_link", json!({"name": "net", "up": up}));
        until(|| d.fired(2).then_some(()));
        assert_eq!(network.link_up(&mut d), Ok(up));
    }
}

#[test]
#[ignore = "needs QEMU"]
fn a_driver_that_died_is_replaced_after_a_function_reset() {
    // ADR 0009, "Crash and restart". The dead driver left 16 buffers for the
    // card to write to.
    let (mut d, _, wire) = connected("crashed");
    let function = d.function;
    fzkml_pci::reset(&mut d.machine, &function, &mut |ms| {
        std::thread::sleep(Duration::from_millis(ms.into()));
    })
    .unwrap();
    let cleared = vec![0x3C; DMA_BYTES];
    d.dma_write(0, &cleared);
    fzkml_pci::allow_bus_master(&mut d.machine, function.at).unwrap();
    // Even with bus mastering on again, a frame has nowhere to go.
    let _ = wire.send(&frame(MAC, 1, 100));
    std::thread::sleep(Duration::from_millis(100));
    let mut now = vec![0; DMA_BYTES];
    d.dma_read(0, &mut now);
    assert!(now == cleared, "the card still uses the old buffers");

    let layout = d.virtio().unwrap();
    let mut network = Network::start(&mut d, layout, None).unwrap();
    let mut out = [0; LARGEST_FRAME];
    let f = frame(MAC, 2, 100);
    wire.send(&f).unwrap();
    // QEMU may have kept the first frame.
    until(|| {
        let n = network.receive(&mut d, &mut out).unwrap()?;
        (out[..n] == f).then_some(())
    });
    network.send(&mut d, &f).unwrap();
    assert!(until(|| wire.receive()) == f);
}
