//! `fzkml-pci` against QEMU's live Q35 (KOS-403). Needs the pinned QEMU, so
//! the tests are ignored by default; tools/ci/os-qemu.sh runs them.

use fzkml_pci::{
    ConfigSpace, Error, Msix, PortConfig, Window, allow_bus_master, bars, bus_master, enumerate,
    interrupts, quiesce, reset,
};
use fzkml_qtest::{Listed, Machine};

const DEVICES: &[&str] = &[
    "-device",
    "pcie-root-port,id=rp1,chassis=1,addr=0x2.0,multifunction=on",
    "-device",
    "pcie-root-port,id=rp2,chassis=2,addr=0x2.1",
    "-drive",
    "if=none,id=d0,file=null-co://,format=raw",
    "-device",
    "virtio-blk-pci,drive=d0,bus=rp1,disable-legacy=on",
    "-drive",
    "if=none,id=d1,file=null-co://,format=raw",
    "-device",
    "nvme,serial=test,drive=d1,bus=rp2",
    "-device",
    "virtio-net-pci,addr=0x4,romfile=",
    "-device",
    "igb,addr=0x5,romfile=",
];

fn machine() -> Machine {
    let mut m = Machine::start(DEVICES).expect("QEMU starts");
    m.assign();
    m
}

fn enumerated(m: &mut Machine) -> Vec<Listed> {
    m.functions(0, 255)
        .iter()
        .map(|f| Listed {
            at: f.at,
            vendor: f.vendor,
            device: f.device,
            class: f.class >> 8,
            bars: bars(m, f).unwrap().into_iter().flatten().collect(),
        })
        .collect()
}

#[test]
#[ignore = "needs QEMU"]
fn enumeration_and_measured_bars_match_qemus_list() {
    let mut m = machine();
    let before = m.listed();
    assert_eq!(before.len(), 10);
    let found = enumerated(&mut m);
    for f in &found {
        println!(
            "{} {:04x}:{:04x} class {:04x}, {} BARs",
            f.at,
            f.vendor,
            f.device,
            f.class,
            f.bars.len()
        );
    }
    assert_eq!(found, before);
    // Measuring moved the real BARs for a moment; they are all back.
    assert_eq!(m.listed(), before);
}

#[test]
#[ignore = "needs QEMU"]
fn before_bus_numbers_are_assigned_only_bus_0_is_found() {
    let mut m = Machine::start(DEVICES).expect("QEMU starts");
    let found = m.functions(0, 255);
    assert_eq!(found.len(), 8);
    assert!(found.iter().all(|f| f.at.bus == 0));
}

#[test]
#[ignore = "needs QEMU"]
fn bus_mastering_and_msix_tables_on_live_devices() {
    let mut m = machine();
    let mut tables = 0;
    for f in m.functions(0, 255) {
        let ranges = bars(&mut m, &f).unwrap();
        if let Some(x) = interrupts(&mut m, &f).unwrap().msix {
            let (table, bytes) = x.table(&ranges).unwrap();
            // Every vector starts masked: bit 0 of its fourth word.
            for entry in (table..table + bytes).step_by(16) {
                assert_eq!(m.load(entry + 12, 4) & 1, 1, "{} {entry:#x}", f.at);
            }
            tables += 1;
        }
        if f.bridge.is_some() {
            continue;
        }
        // The host bridge has bus mastering fixed on in some chipsets.
        match allow_bus_master(&mut m, f.at) {
            Ok(()) => assert!(bus_master(&mut m, f.at)),
            Err(e) => assert_eq!(e, Error::Command),
        }
        quiesce(&mut m, &f).unwrap();
        assert!(!bus_master(&mut m, f.at), "{}", f.at);
    }
    assert!(tables >= 4, "{tables}");
}

#[test]
#[ignore = "needs QEMU"]
fn the_ports_and_the_window_show_the_same_machine() {
    let mut m = machine();
    let through_window = m.functions(0, 255);
    let mut through_ports = Vec::new();
    let whole = Window {
        first_bus: 0,
        last_bus: 255,
    };
    enumerate(&mut PortConfig(&mut m), whole, &mut |f| {
        through_ports.push(f);
    });
    assert_eq!(through_ports, through_window);
    for f in &through_window {
        let ranges = bars(&mut PortConfig(&mut m), f).unwrap();
        assert_eq!(ranges, bars(&mut m, f).unwrap(), "{}", f.at);
        for register in (0..256).step_by(4) {
            assert_eq!(
                PortConfig(&mut m).read32(f.at, register),
                m.read32(f.at, register),
                "{} {register:#x}",
                f.at
            );
        }
    }
}

#[test]
#[ignore = "needs QEMU"]
fn a_function_level_reset_on_live_devices() {
    let mut m = machine();
    let listed = m.listed();
    let mut done = Vec::new();
    for f in m.functions(0, 255) {
        let ranges = bars(&mut m, &f).unwrap();
        if f.bridge.is_none() {
            // The host bridge may refuse; it has no driver to stop.
            let _ = allow_bus_master(&mut m, f.at);
        }
        let mut slept = 0;
        match reset(&mut m, &f, &mut |ms| slept += ms) {
            Ok(()) => done.push(f.class >> 8),
            Err(e) => {
                assert_eq!(e, Error::NoReset, "{}", f.at);
                assert_eq!(slept, 0);
            }
        }
        if f.bridge.is_none() {
            assert!(!bus_master(&mut m, f.at), "{}", f.at);
        }
        assert_eq!(bars(&mut m, &f).unwrap(), ranges, "{}", f.at);
    }
    // Every address is where it was, by QEMU's word too.
    assert_eq!(m.listed(), listed);
    println!("reset by themselves: {done:04x?}");
    // The VirtIO disk, the NVMe drive and the igb card.
    for class in [0x0100, 0x0108, 0x0200] {
        assert!(done.contains(&class), "{class:#06x} was not reset");
    }
}

#[test]
#[ignore = "needs QEMU"]
fn msix_is_switched_on_live_devices_and_off_by_a_reset() {
    let mut m = machine();
    let mut switched = 0;
    for f in m.functions(0, 255) {
        let Some(x) = interrupts(&mut m, &f).unwrap().msix else {
            continue;
        };
        let register = u16::from(x.offset);
        let ranges = bars(&mut m, &f).unwrap();
        let (table, _) = x.table(&ranges).unwrap();
        for (i, word) in Msix::entry(0x0000_0041_FEE0_1000).into_iter().enumerate() {
            m.store(table + 4 * i as u64, 4, word.into());
        }
        assert_eq!(m.load(table + 12, 4), 0, "the entry is not masked");
        x.enable(&mut m, f.at, true).unwrap();
        assert_eq!(m.read32(f.at, register) >> 30, 2, "{}", f.at);
        if reset(&mut m, &f, &mut |_| {}).is_ok() {
            assert_eq!(m.read32(f.at, register) >> 30, 0, "{}", f.at);
            assert_eq!(m.load(table + 12, 4) & 1, 1, "masked again");
        } else {
            x.enable(&mut m, f.at, false).unwrap();
        }
        switched += 1;
    }
    assert!(switched >= 4, "{switched}");
}
