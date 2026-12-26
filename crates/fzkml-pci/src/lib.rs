//! PCI enumeration for `driver-manager` (KOS-403, ADR 0009).
//!
//! Everything here works on a [`ConfigSpace`], so it runs on the host against
//! recorded machines and in the PCI service against the memory-mapped window
//! that ACPI's MCFG table names. What a device reports is untrusted input:
//! every walk is bounded, every offset is checked, and a value that makes no
//! sense is an [`Error`] for that device, not a guess.
//!
//! Not here: finding the window (`fzkml-acpi`), choosing a driver, and the
//! kernel's `Irq` objects, whose messages [`Msix::entry`] encodes (KOS-402).
#![no_std]

pub mod fuzz;

/// Bytes of configuration space each function has in the memory-mapped window.
pub const FUNCTION_WINDOW: u64 = 4096;
/// The page size a driver's window is mapped with.
pub const PAGE: u64 = 4096;
/// The most base address registers a function has.
pub const MAX_BARS: usize = 6;

const COMMAND: u16 = 0x04;
const COMMAND_IO: u32 = 1 << 0;
const COMMAND_MEMORY: u32 = 1 << 1;
const COMMAND_BUS_MASTER: u32 = 1 << 2;
const COMMAND_INTX_DISABLE: u32 = 1 << 10;
const STATUS_CAPABILITIES: u32 = 1 << (16 + 4);
const CAPABILITY_MSI: u8 = 0x05;
const CAPABILITY_EXPRESS: u8 = 0x10;
const CAPABILITY_MSIX: u8 = 0x11;

// The PCI Express capability: device capabilities, then control and status.
const EXPRESS_CAPABILITIES: u16 = 4;
const EXPRESS_CONTROL: u16 = 8;
const FUNCTION_RESET_SUPPORTED: u32 = 1 << 28;
const FUNCTION_RESET: u32 = 1 << 15;
const TRANSACTIONS_PENDING: u32 = 1 << (16 + 5);

const MSIX_FUNCTION_MASK: u32 = 1 << (16 + 14);
const MSIX_ENABLE: u32 = 1 << (16 + 15);

/// Where a function is. `device` is below 32 and `function` below 8.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Address {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl core::fmt::Display for Address {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:02x}:{:02x}.{}", self.bus, self.device, self.function)
    }
}

/// Access to configuration space. `offset` is a multiple of four below 4096.
/// Reading a function that does not exist gives all ones, as the bus does.
pub trait ConfigSpace {
    fn read32(&mut self, at: Address, offset: u16) -> u32;
    fn write32(&mut self, at: Address, offset: u16, value: u32);
}

/// One memory-mapped window, as one MCFG entry describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub first_bus: u8,
    pub last_bus: u8,
}

impl Window {
    /// Bytes the window covers.
    #[must_use]
    pub fn len(&self) -> u64 {
        (u64::from(self.last_bus.saturating_sub(self.first_bus)) + 1) * 256 * FUNCTION_WINDOW
    }

    /// A window always covers at least one bus.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Where a register is, from the start of the window's mapping. `None`
    /// if the window does not cover it or the register is not aligned.
    #[must_use]
    pub fn offset(&self, at: Address, register: u16) -> Option<u64> {
        let ok = (self.first_bus..=self.last_bus).contains(&at.bus)
            && at.device < 32
            && at.function < 8
            && register.is_multiple_of(4)
            && u64::from(register) < FUNCTION_WINDOW;
        ok.then(|| {
            u64::from(at.bus - self.first_bus) << 20
                | u64::from(at.device) << 15
                | u64::from(at.function) << 12
                | u64::from(register)
        })
    }
}

/// The two 32-bit ports of the older way into configuration space, `0xCF8`
/// and `0xCFC`. Nothing else may use them at the same time.
pub trait Ports {
    /// Write the address port, `0xCF8`.
    fn select(&mut self, value: u32);
    /// Read the data port, `0xCFC`.
    fn read(&mut self) -> u32;
    /// Write the data port, `0xCFC`.
    fn write(&mut self, value: u32);
}

/// Configuration space through the ports, for a machine without an MCFG
/// table. It reaches the first 256 bytes of each function, which hold
/// everything this crate uses; anything past them reads as all ones, and a
/// write there does nothing.
#[derive(Debug)]
pub struct PortConfig<P>(pub P);

/// What to write to `0xCF8` to reach a register; `None` if the ports cannot.
#[must_use]
pub fn port_address(at: Address, register: u16) -> Option<u32> {
    let ok = at.device < 32 && at.function < 8 && register.is_multiple_of(4) && register < 256;
    ok.then(|| {
        1 << 31
            | u32::from(at.bus) << 16
            | u32::from(at.device) << 11
            | u32::from(at.function) << 8
            | u32::from(register)
    })
}

impl<P: Ports> ConfigSpace for PortConfig<P> {
    fn read32(&mut self, at: Address, offset: u16) -> u32 {
        port_address(at, offset).map_or(u32::MAX, |a| {
            self.0.select(a);
            self.0.read()
        })
    }

    fn write32(&mut self, at: Address, offset: u16, value: u32) {
        if let Some(a) = port_address(at, offset) {
            self.0.select(a);
            self.0.write(value);
        }
    }
}

/// Why a function's configuration space was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A capability pointer leads into the header or back to a capability
    /// already seen.
    CapabilityList(u8),
    /// A capability runs past the end of the first 256 bytes.
    CapabilityLength(u8),
    /// A reserved value in an MSI or MSI-X capability.
    Capability(u8),
    /// The MSI-X table or its pending bits do not fit in a memory BAR.
    MsixTable,
    /// A base address register of a reserved type, or a 64-bit one with no
    /// second half.
    BarType(u8),
    /// A size that is not a power of two, or an address not aligned to it.
    BarSize(u8),
    /// Address decoding, bus mastering or MSI-X could not be switched.
    Command,
    /// The function does not answer: it was removed, or never there.
    Gone,
    /// The function cannot be reset by itself, or could not be seen to be.
    NoReset,
    /// The function still has transactions pending, or did not come back
    /// from its reset, in the time allowed.
    Busy,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::CapabilityList(p) => write!(f, "capability pointer {p:#x} is not valid"),
            Error::CapabilityLength(p) => write!(f, "capability at {p:#x} is cut off"),
            Error::Capability(p) => write!(f, "capability at {p:#x} holds a reserved value"),
            Error::MsixTable => write!(f, "the MSI-X table does not fit in a memory BAR"),
            Error::BarType(i) => write!(f, "BAR {i} has a reserved type"),
            Error::BarSize(i) => write!(f, "BAR {i} has a size or address that is not valid"),
            Error::Command => write!(f, "a control register does not change"),
            Error::Gone => write!(f, "the function does not answer"),
            Error::NoReset => write!(f, "the function cannot be reset by itself"),
            Error::Busy => write!(f, "the function did not become idle in time"),
        }
    }
}

/// The bus numbers a PCI-to-PCI bridge forwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bridge {
    pub secondary: u8,
    pub subordinate: u8,
}

/// What identifies one function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Function {
    pub at: Address,
    pub vendor: u16,
    pub device: u16,
    /// Base class, subclass and programming interface: `0xBBSSPP`.
    pub class: u32,
    pub revision: u8,
    /// Set for a PCI-to-PCI bridge.
    pub bridge: Option<Bridge>,
    /// How many base address registers its header has: 6, 2 or, for a header
    /// type this crate does not know, 0.
    pub bar_registers: u8,
}

fn function(space: &mut dyn ConfigSpace, at: Address) -> Option<(Function, bool)> {
    let id = space.read32(at, 0x00);
    if id & 0xFFFF == 0xFFFF {
        return None;
    }
    let class = space.read32(at, 0x08);
    let header = space.read32(at, 0x0C) >> 16 & 0xFF;
    let bridge = (header & 0x7F == 1).then(|| {
        let buses = space.read32(at, 0x18).to_le_bytes();
        Bridge {
            secondary: buses[1],
            subordinate: buses[2],
        }
    });
    let found = Function {
        at,
        vendor: (id & 0xFFFF) as u16,
        device: (id >> 16) as u16,
        class: class >> 8,
        revision: (class & 0xFF) as u8,
        bridge,
        bar_registers: match header & 0x7F {
            0 => 6,
            1 => 2,
            _ => 0,
        },
    };
    Some((found, header & 0x80 != 0))
}

/// What a walk covered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Walk {
    pub buses: u32,
    pub functions: u32,
    /// Bridges whose bus numbers were not usable: unassigned, outside the
    /// window, not above their own bus, or already taken by another bridge.
    /// Nothing behind them was looked at.
    pub bridges_not_followed: u32,
}

/// Visit every function reachable from the window's first bus, bus by bus in
/// increasing order. Reads only. Each bus is walked at most once, whatever
/// the bridges say, so the walk always ends.
pub fn enumerate(
    space: &mut dyn ConfigSpace,
    window: Window,
    visit: &mut dyn FnMut(Function),
) -> Walk {
    let mut walk = Walk::default();
    let mut wanted = [0u64; 4];
    let bit = |bus: u8| (usize::from(bus >> 6), 1u64 << (bus & 63));
    let (word, mask) = bit(window.first_bus);
    wanted[word] |= mask;
    // A bridge only ever adds a bus above its own, so one pass is enough.
    for bus in window.first_bus..=window.last_bus {
        let (word, mask) = bit(bus);
        if wanted[word] & mask == 0 {
            continue;
        }
        walk.buses += 1;
        for device in 0..32 {
            for number in 0..8 {
                let at = Address {
                    bus,
                    device,
                    function: number,
                };
                let Some((found, several)) = function(space, at) else {
                    // Without function 0 there is no device.
                    if number == 0 {
                        break;
                    }
                    continue;
                };
                walk.functions += 1;
                if let Some(b) = found.bridge {
                    let (word, mask) = bit(b.secondary);
                    if b.secondary > bus
                        && b.secondary <= b.subordinate
                        && b.subordinate <= window.last_bus
                        && wanted[word] & mask == 0
                    {
                        wanted[word] |= mask;
                    } else {
                        walk.bridges_not_followed += 1;
                    }
                }
                visit(found);
                if number == 0 && !several {
                    break;
                }
            }
        }
    }
    walk
}

/// How a base address register is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Io,
    Memory { wide: bool, prefetchable: bool },
}

/// One range of a device's registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
    /// The register's index, 0 to 5; for a 64-bit one, that of its low half.
    pub index: u8,
    pub space: Space,
    /// Zero if the firmware assigned none.
    pub address: u64,
    /// A power of two.
    pub size: u64,
}

impl Bar {
    /// The first and last page number of a memory range.
    fn pages(&self) -> (u64, u64) {
        (self.address / PAGE, (self.address + (self.size - 1)) / PAGE)
    }

    /// Whether mapping this memory range for a driver would also map part of
    /// `other`: a mapping covers whole pages. ADR 0009 refuses to start a
    /// driver whose registers share a page with another device's.
    #[must_use]
    pub fn shares_page(&self, other: &Bar) -> bool {
        if self.space == Space::Io || other.space == Space::Io {
            return false;
        }
        let (a, b) = (self.pages(), other.pages());
        a.0 <= b.1 && b.0 <= a.1
    }
}

/// Whether a function answers at all.
fn present(space: &mut dyn ConfigSpace, at: Address) -> bool {
    space.read32(at, 0x00) & 0xFFFF != 0xFFFF
}

/// The verdict on a change just made: a function that is gone answers with
/// all ones, which can look right or wrong.
fn verdict(space: &mut dyn ConfigSpace, at: Address, right: bool) -> Result<(), Error> {
    match (present(space, at), right) {
        (false, _) => Err(Error::Gone),
        (true, false) => Err(Error::Command),
        (true, true) => Ok(()),
    }
}

/// Change bits of the command register, and say whether they changed.
fn command(space: &mut dyn ConfigSpace, at: Address, clear: u32, set: u32) -> bool {
    // The status register is the upper half of this word, and writing a one
    // there clears a bit; so it is written as zero.
    let old = space.read32(at, COMMAND) & 0xFFFF;
    space.write32(at, COMMAND, old & !clear | set);
    let new = space.read32(at, COMMAND);
    new & clear == 0 && new & set == set
}

/// Stop a function from reaching memory by itself or raising a legacy
/// interrupt: ADR 0009's state for every function without a running driver.
/// A bridge keeps bus mastering, which it needs to forward for the devices
/// behind it.
pub fn quiesce(space: &mut dyn ConfigSpace, f: &Function) -> Result<(), Error> {
    let clear = if f.bridge.is_some() {
        0
    } else {
        COMMAND_BUS_MASTER
    };
    // Interrupt Disable is optional in old devices, so only clearing counts.
    command(space, f.at, clear, COMMAND_INTX_DISABLE);
    let off = !bus_master(space, f.at);
    verdict(space, f.at, off || clear == 0)
}

/// Whether a function may read and write memory by itself now.
pub fn bus_master(space: &mut dyn ConfigSpace, at: Address) -> bool {
    space.read32(at, COMMAND) & COMMAND_BUS_MASTER != 0
}

/// Let a function reach memory, just before its driver starts.
pub fn allow_bus_master(space: &mut dyn ConfigSpace, at: Address) -> Result<(), Error> {
    let on = command(space, at, 0, COMMAND_BUS_MASTER);
    verdict(space, at, on)
}

/// Read a function's base address registers and measure each range.
///
/// Measuring writes to the registers and puts them back. Address decoding is
/// off meanwhile, so nothing else may be using the function; the caller has
/// quiesced it and started no driver. On an error the registers and the
/// command register are back as they were too.
pub fn bars(space: &mut dyn ConfigSpace, f: &Function) -> Result<[Option<Bar>; MAX_BARS], Error> {
    let before = space.read32(f.at, COMMAND) & 0xFFFF;
    // The host bridge ignores this write; it has no BARs to measure.
    let off = command(space, f.at, COMMAND_IO | COMMAND_MEMORY, 0);
    let mut found = [None; MAX_BARS];
    let mut result = Ok(());
    let mut index = 0;
    while index < f.bar_registers {
        match bar(space, f, index, off) {
            Ok(Some(b)) => {
                found[usize::from(index)] = Some(b);
                index += if matches!(b.space, Space::Memory { wide: true, .. }) {
                    2
                } else {
                    1
                };
            }
            Ok(None) => index += 1,
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    space.write32(f.at, COMMAND, before);
    // One that vanished meanwhile answered with all ones, which can look
    // like ranges.
    if !present(space, f.at) {
        return Err(Error::Gone);
    }
    result.map(|()| found)
}

fn bar(
    space: &mut dyn ConfigSpace,
    f: &Function,
    index: u8,
    decode_off: bool,
) -> Result<Option<Bar>, Error> {
    let register = 0x10 + u16::from(index) * 4;
    let low = space.read32(f.at, register);
    let mut probe = |register: u16, old: u32| {
        // Never move a range that is still being decoded.
        if !decode_off {
            return Err(Error::Command);
        }
        space.write32(f.at, register, u32::MAX);
        let mask = space.read32(f.at, register);
        space.write32(f.at, register, old);
        Ok(mask)
    };
    // With decoding on, only a register that holds nothing can be skipped.
    if !decode_off && low == 0 {
        return Ok(None);
    }
    let mask = probe(register, low)?;
    if mask == 0 {
        return Ok(None);
    }
    let wrong = Err(Error::BarSize(index));
    let (kind, address, size) = if low & 1 != 0 {
        if mask & 0xFFFC == 0 {
            return wrong;
        }
        // The upper half of an I/O register may be fixed at zero.
        let size = (!(mask & !0x3 | 0xFFFF_0000)).wrapping_add(1);
        (Space::Io, u64::from(low & !0x3), u64::from(size))
    } else {
        let wide = match low >> 1 & 3 {
            0 => false,
            2 => true,
            _ => return Err(Error::BarType(index)),
        };
        let (mut address, mut mask64) = (u64::from(low & !0xF), u64::from(mask & !0xF));
        if wide {
            if index + 1 >= f.bar_registers {
                return Err(Error::BarType(index));
            }
            let high = probe_high(space, f.at, register + 4);
            address |= u64::from(high.0) << 32;
            mask64 |= u64::from(high.1) << 32;
        } else if mask64 == 0 {
            // No address bit can be written: it answers nowhere.
            return wrong;
        } else {
            mask64 |= 0xFFFF_FFFF_0000_0000;
        }
        let kind = Space::Memory {
            wide,
            prefetchable: low & 8 != 0,
        };
        (kind, address, (!mask64).wrapping_add(1))
    };
    if !size.is_power_of_two()
        || !address.is_multiple_of(size)
        || address.checked_add(size - 1).is_none()
    {
        return wrong;
    }
    Ok(Some(Bar {
        index,
        space: kind,
        address,
        size,
    }))
}

/// The upper half of a 64-bit register: its value and its mask.
fn probe_high(space: &mut dyn ConfigSpace, at: Address, register: u16) -> (u32, u32) {
    let old = space.read32(at, register);
    space.write32(at, register, u32::MAX);
    let mask = space.read32(at, register);
    space.write32(at, register, old);
    (old, mask)
}

/// A function's MSI capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Msi {
    /// Where the capability is in configuration space.
    pub offset: u8,
    /// Vectors the function can use: 1, 2, 4, 8, 16 or 32.
    pub vectors: u8,
    pub address_64: bool,
    pub maskable: bool,
}

/// A function's MSI-X capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Msix {
    /// Where the capability is in configuration space.
    pub offset: u8,
    /// Vectors in the table: 1 to 2048, 16 bytes each.
    pub vectors: u16,
    pub table_bar: u8,
    pub table_offset: u32,
    pub pending_bar: u8,
    pub pending_offset: u32,
}

impl Msix {
    /// The table's place in physical memory, checked against the measured
    /// BARs, with the pending bits checked too.
    pub fn table(&self, bars: &[Option<Bar>; MAX_BARS]) -> Result<(u64, u64), Error> {
        let place = |bar: u8, offset: u32, bytes: u64| {
            let bar = bars
                .get(usize::from(bar))
                .copied()
                .flatten()
                .filter(|b| b.space != Space::Io && b.address != 0)
                .ok_or(Error::MsixTable)?;
            let end = u64::from(offset) + bytes;
            if end > bar.size {
                return Err(Error::MsixTable);
            }
            Ok(bar.address + u64::from(offset))
        };
        let bytes = u64::from(self.vectors) * 16;
        place(
            self.pending_bar,
            self.pending_offset,
            u64::from(self.vectors).div_ceil(64) * 8,
        )?;
        Ok((place(self.table_bar, self.table_offset, bytes)?, bytes))
    }

    /// The four words of an unmasked table entry that sends this message, in
    /// the form ADR 0009 gives `base` of an MSI `Irq`: the address in the low
    /// 32 bits, the data in the high ones. Write the last word last. Anyone
    /// who can write the table can make the device write anywhere.
    #[must_use]
    pub fn entry(message: u64) -> [u32; 4] {
        [message as u32, 0, (message >> 32) as u32, 0]
    }

    /// Switch the function to MSI-X, or back. Entries keep their own masks.
    /// Its messages are writes to memory, so they also need bus mastering.
    pub fn enable(&self, space: &mut dyn ConfigSpace, at: Address, on: bool) -> Result<(), Error> {
        let register = u16::from(self.offset);
        let old = space.read32(at, register) & !(MSIX_ENABLE | MSIX_FUNCTION_MASK);
        let want = if on { MSIX_ENABLE } else { 0 };
        space.write32(at, register, old | want);
        let new = space.read32(at, register);
        verdict(space, at, new & (MSIX_ENABLE | MSIX_FUNCTION_MASK) == want)
    }
}

/// How long [`reset`] waits for transactions to finish, in milliseconds.
pub const IDLE_MS: u32 = 100;
/// How long a function has after a reset before it must answer (PCI Express
/// 6.6.2), in milliseconds.
pub const RESET_MS: u32 = 100;
/// How long [`reset`] waits after that, in milliseconds.
pub const RETURN_MS: u32 = 1000;

/// Stop one function and reset it, whatever its driver left it doing: step 2
/// of ADR 0009's "Crash and restart".
///
/// Bus mastering goes off, pending transactions get [`IDLE_MS`] to finish,
/// and the function is reset by itself (function-level reset). Its base
/// address registers are put back, since a reset clears them. It comes back
/// with bus mastering, MSI-X and legacy interrupts off, and decoding as it
/// was. `sleep` waits for that many milliseconds.
///
/// **Only after `Ok` is the function's DMA memory free of it.** After any
/// error it must be treated as still writing there: ADR 0009, step 3.
pub fn reset(
    space: &mut dyn ConfigSpace,
    f: &Function,
    sleep: &mut dyn FnMut(u32),
) -> Result<(), Error> {
    quiesce(space, f)?;
    let mut express = None;
    let walked = capabilities(space, f, &mut |_, id, offset| {
        if id == CAPABILITY_EXPRESS && express.is_none() {
            if u16::from(offset) + EXPRESS_CONTROL + 4 > 256 {
                return Err(Error::CapabilityLength(offset));
            }
            express = Some(u16::from(offset));
        }
        Ok(())
    });
    if !present(space, f.at) {
        return Err(Error::Gone);
    }
    walked?;
    // A bridge's reset would reach every device behind it.
    let express = express
        .filter(|_| f.bridge.is_none())
        .ok_or(Error::NoReset)?;
    if space.read32(f.at, express + EXPRESS_CAPABILITIES) & FUNCTION_RESET_SUPPORTED == 0 {
        return Err(Error::NoReset);
    }

    let mut waited = 0;
    while space.read32(f.at, express + EXPRESS_CONTROL) & TRANSACTIONS_PENDING != 0 {
        if waited == IDLE_MS {
            return Err(if present(space, f.at) {
                Error::Busy
            } else {
                Error::Gone
            });
        }
        sleep(1);
        waited += 1;
    }

    let command = space.read32(f.at, COMMAND) & 0xFFFF;
    if command == 0 {
        // Nothing here would show whether the reset happened.
        return Err(Error::NoReset);
    }
    let mut addresses = [0; MAX_BARS];
    let registers = || (0..f.bar_registers).map(|i| 0x10 + u16::from(i) * 4);
    for (a, register) in addresses.iter_mut().zip(registers()) {
        *a = space.read32(f.at, register);
    }
    if !present(space, f.at) {
        return Err(Error::Gone);
    }
    // The status half clears where a one is written, so it is zero here.
    let control = space.read32(f.at, express + EXPRESS_CONTROL) & 0xFFFF;
    space.write32(f.at, express + EXPRESS_CONTROL, control | FUNCTION_RESET);
    sleep(RESET_MS);
    let mut waited = 0;
    while !present(space, f.at) {
        if waited == RETURN_MS {
            return Err(Error::Busy);
        }
        sleep(10);
        waited += 10;
    }
    // A reset clears this register, Interrupt Disable included, which
    // `quiesce` set. One that kept it was not reset.
    let kept = space.read32(f.at, COMMAND) & command;
    verdict(space, f.at, kept == 0)?;
    for (a, register) in addresses.iter().zip(registers()) {
        space.write32(f.at, register, *a);
    }
    space.write32(f.at, COMMAND, command);
    let same = addresses
        .iter()
        .zip(registers())
        .all(|(a, register)| space.read32(f.at, register) == *a);
    let off = !bus_master(space, f.at);
    verdict(space, f.at, same && off)
}

/// How a function can interrupt. ADR 0009 uses MSI-X or MSI, and polls a
/// device that has neither.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interrupts {
    pub msi: Option<Msi>,
    pub msix: Option<Msix>,
}

/// Called with a capability's ID and offset.
pub type CapabilityVisitor<'a> = dyn FnMut(&mut dyn ConfigSpace, u8, u8) -> Result<(), Error> + 'a;

/// Visit each capability. At most 48 fit, and each is visited
/// at most once.
pub fn capabilities(
    space: &mut dyn ConfigSpace,
    f: &Function,
    visit: &mut CapabilityVisitor<'_>,
) -> Result<(), Error> {
    if f.bar_registers == 0 || space.read32(f.at, COMMAND) & STATUS_CAPABILITIES == 0 {
        return Ok(());
    }
    let mut seen = 0u64;
    // The low two bits are reserved.
    let mut next = (space.read32(f.at, 0x34) & 0xFC) as u8;
    while next != 0 {
        let bit = 1u64 << (next / 4);
        if next < 0x40 || seen & bit != 0 {
            return Err(Error::CapabilityList(next));
        }
        seen |= bit;
        let head = space.read32(f.at, next.into()).to_le_bytes();
        visit(space, head[0], next)?;
        next = head[1] & 0xFC;
    }
    Ok(())
}

/// Read a function's MSI and MSI-X capabilities. The first of each counts.
pub fn interrupts(space: &mut dyn ConfigSpace, f: &Function) -> Result<Interrupts, Error> {
    let mut found = Interrupts::default();
    capabilities(space, f, &mut |space, id, offset| {
        let control = space.read32(f.at, offset.into()) >> 16;
        let fits = |bytes: u16| {
            if u16::from(offset) + bytes <= 256 {
                Ok(())
            } else {
                Err(Error::CapabilityLength(offset))
            }
        };
        match id {
            CAPABILITY_MSI if found.msi.is_none() => {
                let (address_64, maskable) = (control & 1 << 7 != 0, control & 1 << 8 != 0);
                fits(match (maskable, address_64) {
                    (false, false) => 0x0A,
                    (false, true) => 0x0E,
                    (true, false) => 0x14,
                    (true, true) => 0x18,
                })?;
                let log2 = control >> 1 & 7;
                if log2 > 5 {
                    return Err(Error::Capability(offset));
                }
                found.msi = Some(Msi {
                    offset,
                    vectors: 1 << log2,
                    address_64,
                    maskable,
                });
            }
            CAPABILITY_MSIX if found.msix.is_none() => {
                fits(0x0C)?;
                let table = space.read32(f.at, u16::from(offset) + 4);
                let pending = space.read32(f.at, u16::from(offset) + 8);
                let bar = |v: u32| (v & 7) as u8;
                if bar(table) > 5 || bar(pending) > 5 {
                    return Err(Error::Capability(offset));
                }
                found.msix = Some(Msix {
                    offset,
                    vectors: (control & 0x7FF) as u16 + 1,
                    table_bar: bar(table),
                    table_offset: table & !7,
                    pending_bar: bar(pending),
                    pending_offset: pending & !7,
                });
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(found)
}
