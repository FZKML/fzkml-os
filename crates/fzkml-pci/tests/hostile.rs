//! Devices and buses made to be wrong or extreme: every size a base address
//! register can have, devices that vanish, capability lists at every place,
//! and the largest bus trees. Host tests only.

use std::collections::BTreeMap;

use fzkml_pci::{
    Address, ConfigSpace, Error, Function, IDLE_MS, Msix, PortConfig, Ports, RESET_MS, RETURN_MS,
    Space, Window, allow_bus_master, bars, bus_master, capabilities, enumerate, port_address,
    quiesce, reset,
};

const AT: Address = Address {
    bus: 0,
    device: 1,
    function: 0,
};

/// One function whose registers have a mask of writable bits each. It can
/// vanish at any access, and then reads as all ones, as the bus does.
#[derive(Clone)]
struct Device {
    words: [u32; 64],
    writable: [u32; 64],
    accesses: u32,
    vanish_at: Option<u32>,
}

impl Device {
    fn new() -> Self {
        let mut d = Self {
            words: [0; 64],
            writable: [0; 64],
            accesses: 0,
            vanish_at: None,
        };
        d.words[0] = 0x5678_1234;
        d.words[1] = 0x0010_0007;
        d.writable[1] = 0x0547;
        d
    }

    fn bar(mut self, index: usize, value: u32, writable: u32) -> Self {
        self.words[4 + index] = value;
        self.writable[4 + index] = writable;
        self
    }

    fn gone(&mut self) -> bool {
        self.accesses += 1;
        self.vanish_at.is_some_and(|n| self.accesses > n)
    }

    fn function(&self) -> Function {
        Function {
            at: AT,
            vendor: 0x1234,
            device: 0x5678,
            class: 0,
            revision: 0,
            bridge: None,
            bar_registers: 6,
        }
    }
}

impl ConfigSpace for Device {
    fn read32(&mut self, at: Address, offset: u16) -> u32 {
        assert_eq!(at, AT);
        if self.gone() {
            return u32::MAX;
        }
        self.words[usize::from(offset / 4)]
    }

    fn write32(&mut self, at: Address, offset: u16, value: u32) {
        assert_eq!(at, AT);
        if self.gone() {
            return;
        }
        let i = usize::from(offset / 4);
        let w = self.writable[i];
        self.words[i] = self.words[i] & !w | value & w;
    }
}

#[test]
fn every_size_a_memory_register_can_have() {
    for shift in 4..32 {
        let size = 1u64 << shift;
        let top = (u32::MAX as u64 + 1 - size) as u32;
        let mut d = Device::new().bar(0, top, !(size as u32 - 1));
        let f = d.function();
        let b = bars(&mut d, &f).unwrap()[0].unwrap();
        // The last range below 4 GiB: its end must not overflow.
        assert_eq!((b.address, b.size), (top.into(), size));
    }
    for shift in 4..64u32 {
        let mask = !((1u64 << shift) - 1);
        let mut d = Device::new()
            .bar(2, mask as u32 | 0xC, mask as u32 & !0xF)
            .bar(3, (mask >> 32) as u32, (mask >> 32) as u32);
        let f = d.function();
        let found = bars(&mut d, &f).unwrap();
        let b = found[2].unwrap();
        // The last range of all.
        assert_eq!((b.address, b.size), (mask, 1 << shift));
        assert!(found[3].is_none() && b.shares_page(&b));
        assert_eq!(
            b.space,
            Space::Memory {
                wide: true,
                prefetchable: true
            }
        );
    }
}

#[test]
fn a_register_without_writable_address_bits_is_refused() {
    // Each answers to no address at all, but does not read as zero.
    for (value, writable) in [
        (0x8, 0),           // memory, prefetchable
        (0x1, 0),           // ports
        (0x1, 0xFFFF_0000), // ports, with only the unused half writable
        (0x4, 0),           // 64-bit memory
    ] {
        let mut d = Device::new().bar(0, value, writable);
        let (f, before) = (d.function(), d.words);
        assert_eq!(
            bars(&mut d, &f),
            Err(Error::BarSize(0)),
            "{value:#x} {writable:#x}"
        );
        assert_eq!(d.words, before);
    }
}

#[test]
fn a_device_that_is_gone_is_never_reported_as_ready() {
    let mut d = Device::new();
    let f = d.function();
    d.vanish_at = Some(0);
    assert_eq!(allow_bus_master(&mut d, AT), Err(Error::Gone));
    assert_eq!(quiesce(&mut d, &f), Err(Error::Gone));
    let bridge = Function {
        bridge: Some(fzkml_pci::Bridge {
            secondary: 1,
            subordinate: 1,
        }),
        ..f
    };
    assert_eq!(quiesce(&mut d, &bridge), Err(Error::Gone));
}

#[test]
fn a_device_that_vanishes_while_it_is_measured() {
    let whole = Device::new()
        .bar(0, 0xF000_0000, 0xFFFF_F000)
        .bar(1, 0xC001, 0xFFE0)
        .bar(2, 0xE000_000C, 0xFFFF_C000)
        .bar(3, 0x1, u32::MAX);
    let f = whole.function();
    let mut d = whole.clone();
    assert_eq!(bars(&mut d, &f).unwrap().iter().flatten().count(), 3);
    let accesses = d.accesses;
    for n in 0..accesses {
        let mut d = whole.clone();
        d.vanish_at = Some(n);
        assert_eq!(bars(&mut d, &f), Err(Error::Gone), "after {n} accesses");
    }
}

#[test]
fn capability_lists_of_every_length_and_every_loop() {
    // `length` capabilities from 0x40 on, the last one pointing to `target`.
    let list = |length: u8, target: u8| {
        let mut d = Device::new();
        d.words[0x34 / 4] = 0x40;
        for i in 0..length {
            let next = if i + 1 == length {
                target
            } else {
                0x44 + 4 * i
            };
            d.words[0x10 + usize::from(i)] = 0x09 | u32::from(next) << 8;
        }
        let f = d.function();
        let mut seen = 0;
        let result = capabilities(&mut d, &f, &mut |_, _, _| {
            seen += 1;
            Ok(())
        });
        (result, seen)
    };
    for length in 1..=48u8 {
        assert_eq!(list(length, 0), (Ok(()), length));
        // Back to any of them, itself included.
        for i in 0..length {
            let target = 0x40 + 4 * i;
            assert_eq!(
                list(length, target),
                (Err(Error::CapabilityList(target)), length)
            );
        }
        // Into the header.
        for target in (4..0x40).step_by(4) {
            assert_eq!(
                list(length, target),
                (Err(Error::CapabilityList(target)), length)
            );
        }
    }
    // The two low bits are reserved, and ignored.
    assert_eq!(list(3, 0x43).0, Err(Error::CapabilityList(0x40)));
    assert_eq!(list(3, 0x03), (Ok(()), 3));
}

#[test]
fn an_error_from_the_visitor_ends_the_walk() {
    let mut d = Device::new();
    d.words[0x34 / 4] = 0x40;
    d.words[0x10] = 0x4409;
    d.words[0x11] = 0x4809;
    let f = d.function();
    let mut seen = 0;
    let result = capabilities(&mut d, &f, &mut |_, _, at| {
        seen += 1;
        Err(Error::Capability(at))
    });
    assert_eq!((result, seen), (Err(Error::Capability(0x40)), 1));
}

/// Configuration space that is a function of the address, counting reads.
struct Tree<F: Fn(Address) -> Option<(u8, [u8; 2])>> {
    answer: F,
    reads: u64,
}

impl<F: Fn(Address) -> Option<(u8, [u8; 2])>> ConfigSpace for Tree<F> {
    fn read32(&mut self, at: Address, offset: u16) -> u32 {
        self.reads += 1;
        let Some((header, [secondary, subordinate])) = (self.answer)(at) else {
            return u32::MAX;
        };
        match offset {
            0x00 => 0x5678_1234,
            0x0C => u32::from(header) << 16,
            0x18 => u32::from(secondary) << 8 | u32::from(subordinate) << 16,
            _ => 0,
        }
    }

    fn write32(&mut self, _: Address, _: u16, _: u32) {
        panic!("enumeration only reads");
    }
}

const WHOLE: Window = Window {
    first_bus: 0,
    last_bus: 255,
};

#[test]
fn a_chain_of_bridges_as_deep_as_there_are_buses() {
    let mut tree = Tree {
        answer: |a: Address| {
            (a.device == 0 && a.function == 0).then_some((1, [a.bus.wrapping_add(1), 255]))
        },
        reads: 0,
    };
    let walk = enumerate(&mut tree, WHOLE, &mut |_| {});
    // The last bridge has no bus number left to forward.
    assert_eq!(
        (walk.buses, walk.functions, walk.bridges_not_followed),
        (256, 256, 1)
    );
}

#[test]
fn a_tree_in_which_every_function_is_a_bridge_ends() {
    // 65,536 bridges, each naming a bus: the most work there can be.
    let mut tree = Tree {
        answer: |a: Address| Some((0x81, [a.device << 3 | a.function, 255])),
        reads: 0,
    };
    let mut count = 0u32;
    let walk = enumerate(&mut tree, WHOLE, &mut |_| count += 1);
    assert_eq!((walk.buses, walk.functions), (256, 65_536));
    assert_eq!(count, 65_536);
    // 255 buses were each taken once.
    assert_eq!(walk.bridges_not_followed, 65_536 - 255);
    assert!(tree.reads <= 4 * 65_536);
}

#[test]
fn a_window_that_is_not_the_whole_segment() {
    let seen = |first_bus, last_bus| {
        let mut buses = BTreeMap::<u8, u32>::new();
        let mut tree = Tree {
            answer: |a: Address| {
                (a.device == 0 && a.function == 0).then_some((1, [a.bus.wrapping_add(1), 255]))
            },
            reads: 0,
        };
        enumerate(
            &mut tree,
            Window {
                first_bus,
                last_bus,
            },
            &mut |f| *buses.entry(f.at.bus).or_default() += 1,
        );
        buses.into_keys().collect::<Vec<_>>()
    };
    // The bridge's range ends after the window: it is not followed.
    assert_eq!(seen(16, 31), [16]);
    assert_eq!(seen(255, 255), [255]);
    // A window that ends before it starts covers nothing to walk.
    assert_eq!(seen(9, 3), Vec::<u8>::new());
}

/// A PCI Express function that can be reset. It answers again `back_after`
/// milliseconds after the reset, and stays busy for `busy` milliseconds.
struct Express {
    device: Device,
    now: u32,
    busy: u32,
    back_after: u32,
    reset_at: Option<u32>,
    resets: u32,
    /// The reset does nothing, as in a faulty device.
    ignores_reset: bool,
}

const EXPRESS: usize = 0x40 / 4;
const FLR: u32 = 1 << 15;

impl Express {
    fn new() -> Self {
        let mut device = Device::new()
            .bar(0, 0xF000_0000, 0xFFFF_F000)
            .bar(4, 0xE000_000C, 0xFFFF_C000)
            .bar(5, 0x7, u32::MAX);
        device.words[0x34 / 4] = 0x40;
        device.words[EXPRESS] = 0x10;
        device.words[EXPRESS + 1] = 1 << 28;
        // Two errors seen, whose bits a one would clear.
        device.words[EXPRESS + 2] = 0x0003_2810;
        device.writable[EXPRESS + 2] = 0x7FFF;
        Self {
            device,
            now: 0,
            busy: 0,
            back_after: 0,
            reset_at: None,
            resets: 0,
            ignores_reset: false,
        }
    }

    fn away(&self) -> bool {
        self.reset_at
            .is_some_and(|at| self.now < at + self.back_after)
    }

    fn reset(&mut self) -> Result<(), Error> {
        let f = self.device.function();
        // `sleep` and the device share the clock.
        let clock = std::cell::Cell::new(0);
        struct Timed<'a>(&'a mut Express, &'a std::cell::Cell<u32>);
        impl ConfigSpace for Timed<'_> {
            fn read32(&mut self, at: Address, offset: u16) -> u32 {
                self.0.now = self.1.get();
                self.0.read32(at, offset)
            }
            fn write32(&mut self, at: Address, offset: u16, value: u32) {
                self.0.now = self.1.get();
                self.0.write32(at, offset, value);
            }
        }
        let result = reset(&mut Timed(self, &clock), &f, &mut |ms| {
            clock.set(clock.get() + ms);
        });
        self.now = clock.get();
        result
    }
}

impl ConfigSpace for Express {
    fn read32(&mut self, at: Address, offset: u16) -> u32 {
        if self.away() {
            return u32::MAX;
        }
        let v = self.device.read32(at, offset);
        if usize::from(offset / 4) == EXPRESS + 2 && v != u32::MAX && self.now < self.busy {
            v | 1 << 21
        } else {
            v
        }
    }

    fn write32(&mut self, at: Address, offset: u16, value: u32) {
        if self.away()
            || self
                .device
                .vanish_at
                .is_some_and(|n| self.device.accesses >= n)
        {
            return;
        }
        if usize::from(offset / 4) == EXPRESS + 2 {
            assert_eq!(value >> 16, 0, "a one clears a status bit");
            if value & FLR != 0 {
                self.resets += 1;
                assert!(self.now >= self.busy && self.device.words[1] & 4 == 0);
                self.reset_at = Some(self.now);
                if !self.ignores_reset {
                    self.device.words[1] = 0x0010_0000;
                    self.device.words[4] = 0;
                    self.device.words[8] = 0xC;
                    self.device.words[9] = 0;
                }
                return;
            }
        }
        self.device.write32(at, offset, value);
    }
}

#[test]
fn a_reset_stops_the_function_and_puts_its_addresses_back() {
    let mut e = Express::new();
    (e.busy, e.back_after) = (IDLE_MS / 2, RESET_MS + 30);
    let before = e.device.words;
    assert_eq!(e.reset(), Ok(()));
    assert_eq!(e.resets, 1);
    assert_eq!(e.now, IDLE_MS / 2 + RESET_MS + 30);
    let mut after = e.device.words;
    // Bus mastering is off, legacy interrupts are off, decoding is on.
    assert_eq!(after[1] & 0xFFFF, 0x0403);
    after[1] = before[1];
    assert_eq!(after, before);
}

#[test]
fn a_function_that_cannot_be_reset_is_reported_and_stays_off() {
    // Never idle: it is not reset, since that could lose a completion.
    let mut e = Express::new();
    e.busy = u32::MAX;
    assert_eq!((e.reset(), e.resets), (Err(Error::Busy), 0));
    assert!(e.now <= IDLE_MS && !bus_master(&mut e.device, AT));
    // Never back.
    let mut e = Express::new();
    e.back_after = 1 << 30;
    assert_eq!(e.reset(), Err(Error::Busy));
    assert_eq!(e.now, RESET_MS + RETURN_MS);
    // It takes the request and does nothing.
    let mut e = Express::new();
    e.ignores_reset = true;
    assert_eq!((e.reset(), e.resets), (Err(Error::Command), 1));
    assert!(!bus_master(&mut e.device, AT));
    // The same with a command register that is zero before and after, so
    // that nothing would show it.
    let mut e = Express::new();
    e.ignores_reset = true;
    (e.device.words[1], e.device.writable[1]) = (0x0010_0000, 0);
    assert_eq!((e.reset(), e.resets), (Err(Error::NoReset), 0));
    // No such feature, and no PCI Express at all.
    let mut e = Express::new();
    e.device.words[EXPRESS + 1] = 0;
    assert_eq!((e.reset(), e.resets), (Err(Error::NoReset), 0));
    let mut e = Express::new();
    e.device.words[EXPRESS] = 0x09;
    assert_eq!((e.reset(), e.resets), (Err(Error::NoReset), 0));
    // A bridge is never reset: that would reach the devices behind it.
    let mut e = Express::new();
    let f = Function {
        bridge: Some(fzkml_pci::Bridge {
            secondary: 1,
            subordinate: 1,
        }),
        ..e.device.function()
    };
    assert_eq!(reset(&mut e, &f, &mut |_| {}), Err(Error::NoReset));
    assert_eq!(e.resets, 0);
    // A capability that runs past the end.
    let mut e = Express::new();
    e.device.words[0x34 / 4] = 0xF8;
    e.device.words[0xF8 / 4] = 0x10;
    assert_eq!(e.reset(), Err(Error::CapabilityLength(0xF8)));
}

#[test]
fn a_function_that_vanishes_during_its_reset() {
    let mut e = Express::new();
    e.reset().unwrap();
    let accesses = e.device.accesses;
    for n in 0..accesses {
        let mut e = Express::new();
        e.device.vanish_at = Some(n);
        let result = e.reset();
        assert!(
            matches!(result, Err(Error::Gone | Error::Busy)),
            "after {n} accesses: {result:?}"
        );
        assert!(e.now <= IDLE_MS + RESET_MS + RETURN_MS);
    }
}

#[test]
fn a_base_address_that_does_not_come_back_is_noticed() {
    // One register is read only after the reset.
    let mut e = Express::new();
    e.device.writable[4] = 0;
    assert_eq!(e.reset(), Err(Error::Command));
}

#[test]
fn switching_msix_on_and_off() {
    let x = Msix {
        offset: 0x40,
        vectors: 4,
        table_bar: 1,
        table_offset: 0,
        pending_bar: 1,
        pending_offset: 0x800,
    };
    let mut d = Device::new();
    // Masked as a whole, with three reserved bits that must stay.
    d.words[0x10] = 0x7003_4811;
    d.writable[0x10] = 0xC000_0000;
    x.enable(&mut d, AT, true).unwrap();
    assert_eq!(d.words[0x10], 0xB003_4811);
    x.enable(&mut d, AT, false).unwrap();
    assert_eq!(d.words[0x10], 0x3003_4811);
    d.writable[0x10] = 0;
    assert_eq!(x.enable(&mut d, AT, true), Err(Error::Command));
    d.vanish_at = Some(0);
    assert_eq!(x.enable(&mut d, AT, true), Err(Error::Gone));
    assert_eq!(x.enable(&mut d, AT, false), Err(Error::Gone));

    assert_eq!(
        Msix::entry(0x0000_0041_FEE0_1000),
        [0xFEE0_1000, 0, 0x41, 0]
    );
}

#[test]
fn the_ports_reach_the_first_256_bytes_and_nothing_else() {
    #[derive(Default)]
    struct Recorded {
        selected: Vec<u32>,
        written: Vec<u32>,
    }
    impl Ports for &mut Recorded {
        fn select(&mut self, value: u32) {
            self.selected.push(value);
        }
        fn read(&mut self) -> u32 {
            7
        }
        fn write(&mut self, value: u32) {
            self.written.push(value);
        }
    }
    let last = Address {
        bus: 255,
        device: 31,
        function: 7,
    };
    assert_eq!(port_address(AT, 0), Some(0x8000_0800));
    assert_eq!(port_address(last, 0xFC), Some(0x80FF_FFFC));
    for (at, register) in [
        (last, 0x100),
        (last, 2),
        (Address { device: 32, ..last }, 0),
        (
            Address {
                function: 8,
                ..last
            },
            0,
        ),
    ] {
        assert_eq!(port_address(at, register), None);
    }
    let mut ports = Recorded::default();
    let mut space = PortConfig(&mut ports);
    assert_eq!(space.read32(last, 0xFC), 7);
    assert_eq!(space.read32(last, 0x100), u32::MAX);
    space.write32(AT, 4, 9);
    space.write32(AT, 0x100, 9);
    assert_eq!(ports.selected, [0x80FF_FFFC, 0x8000_0804]);
    assert_eq!(ports.written, [9]);
}
