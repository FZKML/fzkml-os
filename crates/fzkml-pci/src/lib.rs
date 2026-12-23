//! PCI enumeration for `driver-manager` (KOS-403, ADR 0009).
//!
//! Everything here works on a [`ConfigSpace`], so it runs on the host against
//! recorded machines and in the PCI service against the memory-mapped window
//! that ACPI's MCFG table names. What a device reports is untrusted input:
//! every walk is bounded, every offset is checked, and a value that makes no
//! sense is an [`Error`] for that device, not a guess.
//!
//! Not here: finding the window (`fzkml-acpi`), choosing a driver, and
//! programming MSI, which needs the kernel's `Irq` objects (KOS-402).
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
const CAPABILITY_MSIX: u8 = 0x11;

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
    /// Address decoding or bus mastering could not be switched off.
    Command,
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
            Error::Command => write!(f, "the command register does not change"),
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
    if bus_master(space, f.at) && clear != 0 {
        return Err(Error::Command);
    }
    Ok(())
}

/// Whether a function may read and write memory by itself now.
pub fn bus_master(space: &mut dyn ConfigSpace, at: Address) -> bool {
    space.read32(at, COMMAND) & COMMAND_BUS_MASTER != 0
}

/// Let a function reach memory, just before its driver starts.
pub fn allow_bus_master(space: &mut dyn ConfigSpace, at: Address) -> Result<(), Error> {
    if command(space, at, 0, COMMAND_BUS_MASTER) {
        Ok(())
    } else {
        Err(Error::Command)
    }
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
