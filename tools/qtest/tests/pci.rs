//! `fzkml-pci` against QEMU's live Q35 (KOS-403). Needs the pinned QEMU, so
//! the tests are ignored by default; tools/ci/os-qemu.sh runs them.

use fzkml_pci::{Error, allow_bus_master, bars, bus_master, interrupts, quiesce};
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
