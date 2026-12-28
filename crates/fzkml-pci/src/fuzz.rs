//! Shared by the cargo-fuzz target and `tests/config.rs`: arbitrary bytes as
//! the configuration space of a few functions, and the properties that must
//! hold whatever a device answers.

use crate::{
    Address, ConfigSpace, FUNCTION_WINDOW, Function, IDLE_MS, MAX_BARS, RESET_MS, RETURN_MS, Space,
    Window, bars, bus_master, enumerate, interrupts, quiesce, reset,
};

const FUNCTIONS: usize = 4;
const BYTES: usize = 256;
/// The functions that answer: a bus with two devices, one of them with two
/// functions, and one device on each of two more buses.
const PLACES: [Address; FUNCTIONS] = [
    place(0, 0, 0),
    place(0, 0, 1),
    place(0, 3, 0),
    place(1, 0, 0),
];

const fn place(bus: u8, device: u8, function: u8) -> Address {
    Address {
        bus,
        device,
        function,
    }
}

/// Configuration space held in memory. The input's first bytes say which
/// address bits of each base address register are fixed at zero.
struct Bytes {
    words: [[u32; BYTES / 4]; FUNCTIONS],
    fixed: [u32; MAX_BARS],
    accesses: u32,
    /// Capabilities may be written now: MSI-X or a reset is being tried.
    capabilities: bool,
}

impl ConfigSpace for Bytes {
    fn read32(&mut self, at: Address, offset: u16) -> u32 {
        self.accesses += 1;
        assert!(offset.is_multiple_of(4) && u64::from(offset) < FUNCTION_WINDOW);
        PLACES
            .iter()
            .position(|p| *p == at)
            .and_then(|i| self.words[i].get(usize::from(offset / 4)))
            .map_or(u32::MAX, |w| *w)
    }

    fn write32(&mut self, at: Address, offset: u16, value: u32) {
        self.accesses += 1;
        let i = PLACES
            .iter()
            .position(|p| *p == at)
            .expect("a write to a function that is not there");
        let word = usize::from(offset / 4);
        let old = self.words[i][word];
        self.words[i][word] = match offset {
            // Only the command half; the status half clears where a one is
            // written.
            0x04 => value & 0xFFFF | old & 0xFFFF_0000 & !value,
            0x10..0x28 => {
                let fixed = self.fixed[word - 4] | if old & 1 != 0 { 0x3 } else { 0xF };
                value & !fixed | old & fixed
            }
            0x40..0x100 if self.capabilities => value,
            _ => panic!("a write to register {offset:#x}"),
        };
    }
}

/// Enumerate `data` and check the invariants.
pub fn run(data: &[u8]) {
    let mut space = Bytes {
        words: [[0; BYTES / 4]; FUNCTIONS],
        fixed: [0; MAX_BARS],
        accesses: 0,
        capabilities: false,
    };
    let (shape, config) = data.split_at(data.len().min(MAX_BARS));
    for (fixed, bits) in space.fixed.iter_mut().zip(shape) {
        *fixed = (1u64 << (bits & 31)).wrapping_sub(1) as u32;
    }
    for (i, b) in config.iter().take(FUNCTIONS * BYTES).enumerate() {
        space.words[i / BYTES][i % BYTES / 4] |= u32::from(*b) << (i % 4 * 8);
    }

    let window = Window {
        first_bus: 0,
        last_bus: 3,
    };
    let mut found: [Option<Function>; FUNCTIONS] = [None; FUNCTIONS];
    let mut n = 0;
    let walk = enumerate(&mut space, window, &mut |f| {
        // Every function at most once, in increasing order.
        assert!(n == 0 || found[n - 1].is_some_and(|last| last.at < f.at));
        found[n] = Some(f);
        n += 1;
    });
    assert_eq!(walk.functions as usize, n);
    assert!(walk.buses <= 4);
    // Four buses of 32 devices of 8 functions, a few reads each.
    assert!(space.accesses <= 4 * 32 * 8 * 4);

    for f in found.iter().flatten() {
        space.accesses = 0;
        let before = space.words;
        let ranges = bars(&mut space, f);
        assert_eq!(space.words, before, "measuring changed a register");
        let routes = interrupts(&mut space, f);
        assert_eq!(space.words, before);
        assert!(space.accesses <= 256);
        if let Ok(ranges) = ranges {
            for (i, b) in ranges.iter().enumerate() {
                let Some(b) = b else { continue };
                assert_eq!(usize::from(b.index), i);
                assert!(b.size.is_power_of_two() && b.address % b.size == 0);
                assert!(b.address.checked_add(b.size - 1).is_some());
                assert!(b.space == Space::Io || b.size >= 16);
                assert!(b.space == Space::Io || b.shares_page(b));
            }
            if let Ok(routes) = routes
                && let Some(x) = routes.msix
                && let Ok((table, bytes)) = x.table(&ranges)
            {
                let b = ranges[usize::from(x.table_bar)].expect("checked by table()");
                assert!(table >= b.address && table - b.address + bytes <= b.size);
            }
        }
        if quiesce(&mut space, f).is_ok() && f.bridge.is_none() {
            assert!(!bus_master(&mut space, f.at));
        }
        space.capabilities = true;
        if let Ok(routes) = routes
            && let Some(x) = routes.msix
        {
            let _ = x.enable(&mut space, f.at, true);
        }
        space.accesses = 0;
        let mut slept = 0;
        if reset(&mut space, f, &mut |ms| slept += ms).is_ok() {
            assert!(f.bridge.is_none() && !bus_master(&mut space, f.at));
        }
        // However it answers, the wait and the work are bounded.
        assert!(slept <= IDLE_MS + RESET_MS + RETURN_MS);
        assert!(space.accesses <= 512);
        space.capabilities = false;
    }
}
