//! Enumeration against two recorded QEMU Q35 machines, and against
//! configuration space made to be wrong. Host tests: no driver and no
//! hardware is involved.

use std::collections::BTreeMap;

use fzkml_pci::{
    Address, Bar, ConfigSpace, Error, Function, MAX_BARS, Space, Walk, Window, allow_bus_master,
    bars, bus_master, enumerate, fuzz, interrupts, quiesce,
};

fn at(bus: u8, device: u8, function: u8) -> Address {
    Address {
        bus,
        device,
        function,
    }
}

/// Configuration space in memory. A base address register keeps only the
/// address bits its size allows; the command register can be written; any
/// other write is a bug.
#[derive(Default, Clone)]
struct Machine {
    config: BTreeMap<(u8, u8, u8), Vec<u8>>,
    /// Size of the range each register starts, by (function, index).
    sizes: BTreeMap<((u8, u8, u8), u8), u64>,
    writes: Vec<(Address, u16, u32)>,
    command_fixed: bool,
}

impl Machine {
    fn word(&self, at: Address, offset: u16) -> u32 {
        let o = usize::from(offset);
        self.config
            .get(&(at.bus, at.device, at.function))
            .and_then(|c| c.get(o..o + 4))
            .map_or(u32::MAX, |b| u32::from_le_bytes(b.try_into().unwrap()))
    }

    fn put(&mut self, at: Address, offset: usize, bytes: &[u8]) {
        self.config
            .entry((at.bus, at.device, at.function))
            .or_insert_with(|| vec![0; 256])[offset..offset + bytes.len()]
            .copy_from_slice(bytes);
    }

    fn functions(&mut self) -> (Vec<Function>, Walk) {
        let mut all = Vec::new();
        let window = Window {
            first_bus: 0,
            last_bus: 255,
        };
        let walk = enumerate(self, window, &mut |f| all.push(f));
        (all, walk)
    }
}

impl ConfigSpace for Machine {
    fn read32(&mut self, at: Address, offset: u16) -> u32 {
        self.word(at, offset)
    }

    fn write32(&mut self, at: Address, offset: u16, value: u32) {
        self.writes.push((at, offset, value));
        let key = (at.bus, at.device, at.function);
        let old = self.word(at, offset);
        let new = match offset {
            0x04 if self.command_fixed => old,
            0x04 => value & 0xFFFF | old & 0xFFFF_0000 & !value,
            0x10..0x28 => {
                let index = ((offset - 0x10) / 4) as u8;
                let keep = |size: u64| !(size - 1);
                if let Some(size) = self.sizes.get(&(key, index)) {
                    let flags = if old & 1 != 0 { 0x3 } else { 0xF };
                    value & keep(*size) as u32 & !flags | old & flags
                } else if index > 0
                    && self.word(at, offset - 4) & 7 == 4
                    && let Some(size) = self.sizes.get(&(key, index - 1))
                {
                    value & (keep(*size) >> 32) as u32
                } else {
                    0
                }
            }
            _ => panic!("write to {at} register {offset:#x}"),
        };
        self.put(at, usize::from(offset), &new.to_le_bytes());
    }
}

fn hex(s: &str) -> u64 {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).unwrap()
}

fn parse_at(s: &str) -> Address {
    at(
        hex(&s[0..2]) as u8,
        hex(&s[3..5]) as u8,
        hex(&s[6..7]) as u8,
    )
}

/// QEMU's list: (address, vendor, device, class) and the ranges of each.
type Listed = (Vec<(Address, u16, u16, u32)>, BTreeMap<String, Vec<Bar>>);

fn recorded(text: &str) -> (Machine, Listed) {
    let mut machine = Machine::default();
    let (mut devices, mut ranges) = (Vec::new(), BTreeMap::<String, Vec<Bar>>::new());
    for line in text.lines() {
        let w: Vec<&str> = line.split(' ').collect();
        match w[0] {
            "config" => {
                let bytes: Vec<u8> = (0..256)
                    .map(|i| hex(&w[2][i * 2..i * 2 + 2]) as u8)
                    .collect();
                machine.put(parse_at(w[1]), 0, &bytes);
            }
            "device" => {
                let (vendor, device) = w[2].split_once(':').unwrap();
                devices.push((
                    parse_at(w[1]),
                    hex(vendor) as u16,
                    hex(device) as u16,
                    hex(w[3]) as u32,
                ));
            }
            "region" => {
                let a = parse_at(w[1]);
                let index = w[2].parse().unwrap();
                machine
                    .sizes
                    .insert(((a.bus, a.device, a.function), index), hex(w[5]));
                ranges.entry(w[1].into()).or_default().push(Bar {
                    index,
                    space: match w[3] {
                        "io" => Space::Io,
                        kind => Space::Memory {
                            wide: kind == "mem64",
                            prefetchable: w[6] == "prefetch",
                        },
                    },
                    address: hex(w[4]),
                    size: hex(w[5]),
                });
            }
            _ => {}
        }
    }
    (machine, (devices, ranges))
}

const RECORDED: [&str; 2] = [
    include_str!("qemu/q35-ovmf.txt"),
    include_str!("qemu/q35-seabios.txt"),
];

#[test]
fn enumeration_matches_qemus_own_list() {
    for text in RECORDED {
        let (mut machine, (devices, ranges)) = recorded(text);
        assert_eq!(devices.len(), 10);
        let (found, walk) = machine.functions();
        let ids: Vec<_> = found
            .iter()
            .map(|f| (f.at, f.vendor, f.device, f.class >> 8))
            .collect();
        assert_eq!(ids, devices);
        assert_eq!((walk.buses, walk.bridges_not_followed), (3, 0));
        assert!(machine.writes.is_empty(), "enumeration only reads");
        for f in &found {
            let got: Vec<Bar> = bars(&mut machine, f)
                .unwrap()
                .into_iter()
                .flatten()
                .collect();
            let want = ranges.get(&f.at.to_string()).cloned().unwrap_or_default();
            assert_eq!(got, want, "{}", f.at);
        }
    }
}

#[test]
fn measuring_restores_every_register() {
    for text in RECORDED {
        let (mut machine, _) = recorded(text);
        let before = machine.config.clone();
        for f in machine.functions().0 {
            bars(&mut machine, &f).unwrap();
        }
        assert_eq!(machine.config, before);
        // A range is never moved while the function still decodes it, and a
        // one is never written to the status half.
        let mut decoding = true;
        for (_, offset, value) in &machine.writes {
            match offset {
                0x04 => {
                    assert_eq!(value >> 16, 0);
                    decoding = value & 3 != 0;
                }
                _ => assert!(!decoding),
            }
        }
    }
}

#[test]
fn interrupt_capabilities_of_the_recorded_devices() {
    for text in RECORDED {
        let (mut machine, _) = recorded(text);
        for f in machine.functions().0 {
            let ranges = bars(&mut machine, &f).unwrap();
            let routes = interrupts(&mut machine, &f).unwrap();
            // The devices the drivers will use all have MSI-X.
            let driven = matches!(f.class >> 8, 0x0100 | 0x0108 | 0x0200);
            assert!(!driven || routes.msix.is_some(), "{}", f.at);
            if let Some(x) = routes.msix {
                let (table, bytes) = x.table(&ranges).unwrap();
                assert_eq!(bytes, u64::from(x.vectors) * 16);
                let b = ranges[usize::from(x.table_bar)].unwrap();
                assert!(table >= b.address && table + bytes <= b.address + b.size);
            }
            if f.class >> 8 == 0x0106 {
                assert!(
                    routes.msi.is_some() && routes.msix.is_none(),
                    "AHCI has MSI"
                );
            }
        }
    }
}

#[test]
fn quiesce_stops_every_function_but_bridges() {
    for text in RECORDED {
        let (mut machine, _) = recorded(text);
        let found = machine.functions().0;
        assert!(
            found
                .iter()
                .any(|f| f.bridge.is_none() && bus_master(&mut machine, f.at))
        );
        for f in &found {
            let before = bus_master(&mut machine, f.at);
            quiesce(&mut machine, f).unwrap();
            assert_eq!(bus_master(&mut machine, f.at), before && f.bridge.is_some());
            assert_ne!(machine.word(f.at, 4) & 1 << 10, 0, "INTx is off");
        }
        let nvme = found.iter().find(|f| f.class >> 8 == 0x0108).unwrap();
        allow_bus_master(&mut machine, nvme.at).unwrap();
        assert!(bus_master(&mut machine, nvme.at));
    }
}

/// A function with this header type and, for a bridge, these bus numbers.
fn add(m: &mut Machine, a: Address, header: u8, buses: [u8; 2]) {
    m.put(a, 0, &[0x34, 0x12, 0x78, 0x56]);
    m.put(a, 0x0E, &[header]);
    if header & 0x7F == 1 {
        m.put(a, 0x19, &buses);
    }
}

fn first(m: &mut Machine) -> Function {
    m.functions().0[0]
}

#[test]
fn bridges_cannot_make_the_walk_loop_or_leave_the_window() {
    // Own bus, unassigned, backwards, and a range that ends before it starts.
    for buses in [[0, 0], [0, 5], [3, 2]] {
        let mut m = Machine::default();
        add(&mut m, at(0, 1, 0), 1, buses);
        let (found, walk) = m.functions();
        assert_eq!(
            (found.len(), walk.buses, walk.bridges_not_followed),
            (1, 1, 1)
        );
    }
    // A bridge that leads back, and two that claim the same bus.
    let mut m = Machine::default();
    add(&mut m, at(0, 1, 0), 1, [1, 2]);
    add(&mut m, at(0, 2, 0), 1, [1, 2]);
    add(&mut m, at(1, 0, 0), 1, [1, 2]);
    let (found, walk) = m.functions();
    assert_eq!(
        (found.len(), walk.buses, walk.bridges_not_followed),
        (3, 2, 2)
    );
    // Outside the window.
    let mut m = Machine::default();
    add(&mut m, at(0, 1, 0), 1, [4, 9]);
    let window = Window {
        first_bus: 0,
        last_bus: 8,
    };
    let walk = enumerate(&mut m, window, &mut |_| {});
    assert_eq!((walk.functions, walk.bridges_not_followed), (1, 1));
}

#[test]
fn functions_other_than_0_count_only_when_the_device_says_so() {
    let mut m = Machine::default();
    add(&mut m, at(0, 1, 0), 0, [0; 2]);
    add(&mut m, at(0, 1, 3), 0, [0; 2]);
    add(&mut m, at(0, 2, 0), 0x80, [0; 2]);
    add(&mut m, at(0, 2, 5), 0, [0; 2]);
    // No function 0: nothing there.
    add(&mut m, at(0, 3, 1), 0, [0; 2]);
    let places: Vec<_> = m.functions().0.iter().map(|f| f.at).collect();
    assert_eq!(places, [at(0, 1, 0), at(0, 2, 0), at(0, 2, 5)]);
}

#[test]
fn bad_bars_are_refused_and_put_back() {
    let a = at(0, 1, 0);
    let case = |index: u8, low: u32, size: u64, want: Error| {
        let mut m = Machine::default();
        add(&mut m, a, 0, [0; 2]);
        m.put(a, 4, &[7, 0]);
        m.put(a, 0x10 + usize::from(index) * 4, &low.to_le_bytes());
        m.sizes.insert(((0, 1, 0), index), size);
        let before = m.config.clone();
        let f = first(&mut m);
        assert_eq!(bars(&mut m, &f), Err(want), "{low:#x}");
        assert_eq!(m.config, before);
    };
    case(0, 0xF000_0002, 0x1000, Error::BarType(0));
    case(5, 0xF000_0004, 0x1000, Error::BarType(5));
    // A register whose writable bits have a hole.
    case(1, 0xF000_0000, 0x5000, Error::BarSize(1));

    // Decoding cannot be switched off: nothing may be written to a BAR.
    let mut m = Machine::default();
    add(&mut m, a, 0, [0; 2]);
    m.put(a, 4, &[7, 0]);
    m.put(a, 0x10, &0xF000_0000u32.to_le_bytes());
    m.sizes.insert(((0, 1, 0), 0), 0x1000);
    m.command_fixed = true;
    let f = first(&mut m);
    assert_eq!(bars(&mut m, &f), Err(Error::Command));
    assert!(m.writes.iter().all(|w| w.1 == 4));
    assert_eq!(quiesce(&mut m, &f), Err(Error::Command));
}

#[test]
fn an_io_bar_with_a_fixed_upper_half() {
    let a = at(0, 1, 0);
    let mut m = Machine::default();
    add(&mut m, a, 0, [0; 2]);
    m.put(a, 0x10, &0xC001u32.to_le_bytes());
    m.sizes.insert(((0, 1, 0), 0), 0x20);
    struct Narrow(Machine);
    impl ConfigSpace for Narrow {
        fn read32(&mut self, at: Address, offset: u16) -> u32 {
            let v = self.0.read32(at, offset);
            if offset == 0x10 { v & 0xFFFF } else { v }
        }
        fn write32(&mut self, at: Address, offset: u16, value: u32) {
            self.0.write32(at, offset, value);
        }
    }
    let f = first(&mut m);
    let bar = bars(&mut Narrow(m), &f).unwrap()[0].unwrap();
    assert_eq!(
        (bar.space, bar.address, bar.size),
        (Space::Io, 0xC000, 0x20)
    );
}

#[test]
fn bad_capability_lists_are_refused() {
    let a = at(0, 1, 0);
    let run = |edits: &[(usize, &[u8])]| {
        let mut m = Machine::default();
        add(&mut m, a, 0, [0; 2]);
        m.put(a, 6, &[0x10]);
        for (offset, bytes) in edits {
            m.put(a, *offset, bytes);
        }
        let f = first(&mut m);
        interrupts(&mut m, &f)
    };
    assert_eq!(run(&[]), Ok(Default::default()));
    assert_eq!(run(&[(0x34, &[0x20])]), Err(Error::CapabilityList(0x20)));
    assert_eq!(
        run(&[(0x34, &[0x40]), (0x40, &[9, 0x50]), (0x50, &[9, 0x40])]),
        Err(Error::CapabilityList(0x40))
    );
    // MSI: a reserved vector count, then one cut off by the end.
    assert_eq!(
        run(&[(0x34, &[0x40]), (0x40, &[5, 0, 0x0C, 0])]),
        Err(Error::Capability(0x40))
    );
    assert_eq!(
        run(&[(0x34, &[0xF4]), (0xF4, &[5, 0, 0x80, 0])]),
        Err(Error::CapabilityLength(0xF4))
    );
    // MSI-X: a table in BAR 6.
    assert_eq!(
        run(&[(0x34, &[0x40]), (0x40, &[0x11, 0, 0, 0, 6])]),
        Err(Error::Capability(0x40))
    );
    let x = run(&[
        (0x34, &[0x40]),
        (0x40, &[0x11, 0, 0xFF, 0x07, 1, 0, 0, 0, 1]),
    ])
    .unwrap()
    .msix
    .unwrap();
    assert_eq!(x.vectors, 2048);
    // 2048 entries need 32 KiB.
    let mut ranges = [None; MAX_BARS];
    assert_eq!(x.table(&ranges), Err(Error::MsixTable));
    let mut bar = Bar {
        index: 1,
        space: Space::Memory {
            wide: false,
            prefetchable: false,
        },
        address: 0xF000_0000,
        size: 0x4000,
    };
    ranges[1] = Some(bar);
    assert_eq!(x.table(&ranges), Err(Error::MsixTable));
    bar.size = 0x8000;
    ranges[1] = Some(bar);
    assert_eq!(x.table(&ranges), Ok((0xF000_0000, 0x8000)));
}

#[test]
fn ranges_that_share_a_page() {
    let bar = |address, size| Bar {
        index: 0,
        space: Space::Memory {
            wide: false,
            prefetchable: false,
        },
        address,
        size,
    };
    let small = bar(0xF000_0100, 0x100);
    assert!(small.shares_page(&bar(0xF000_0F00, 0x100)));
    assert!(!small.shares_page(&bar(0xF000_1000, 0x1000)));
    assert!(bar(0xF000_0000, 0x4000).shares_page(&bar(0xF000_3000, 0x10)));
    let io = Bar {
        space: Space::Io,
        ..small
    };
    assert!(!small.shares_page(&io));
}

#[test]
fn window_offsets() {
    let w = Window {
        first_bus: 0x10,
        last_bus: 0x1F,
    };
    assert_eq!(w.len(), 16 << 20);
    assert_eq!(w.offset(at(0x10, 0, 0), 0), Some(0));
    assert_eq!(w.offset(at(0x1F, 31, 7), 0xFFC), Some((16 << 20) - 4));
    for (a, register) in [
        (at(0x0F, 0, 0), 0),
        (at(0x20, 0, 0), 0),
        (at(0x10, 32, 0), 0),
        (at(0x10, 0, 8), 0),
        (at(0x10, 0, 0), 2),
        (at(0x10, 0, 0), 0x1000),
    ] {
        assert_eq!(w.offset(a, register), None);
    }
}

#[test]
fn fuzz_seeds_and_mutations() {
    // The recorded functions as fuzz input, then every byte of the first
    // 80 changed three ways.
    for text in RECORDED {
        let (machine, _) = recorded(text);
        for config in machine.config.values() {
            let mut data = vec![12, 12, 5, 14, 14, 12];
            for _ in 0..4 {
                data.extend_from_slice(config);
            }
            fuzz::run(&data);
            for i in 0..86 {
                for flip in [0x01, 0x80, 0xFF] {
                    let mut changed = data.clone();
                    changed[i] ^= flip;
                    fuzz::run(&changed);
                }
            }
        }
    }
    fuzz::run(&[]);
}
