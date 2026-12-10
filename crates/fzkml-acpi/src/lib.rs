//! A bounded reader for the ACPI tables the kernel needs before it has
//! drivers (KOS-206): RSDP, RSDT/XSDT, MADT and HPET.
//!
//! It is `no_std`, has no `alloc`, no `unsafe` code and no dependencies.
//! Physical memory is reached only through [`PhysMemory`], which copies
//! bytes out; the kernel implements it over its physmap and device window,
//! the host tests over a byte buffer.
//!
//! Every table is checked before any field past its header is read: the
//! length must be at least the header and at most [`MAX_TABLE_LEN`], and
//! the bytes must sum to zero. The RSDP's checksums are checked the same
//! way. Fixed-capacity results ([`ApicInfo`]) report overflow as an error
//! rather than dropping entries silently, except the processor count, which
//! only counts.
#![no_std]

#[doc(hidden)]
pub mod fuzz;

/// The largest table this reader accepts, in bytes. A MADT for 4096
/// processors with x2APIC entries is 64 KiB.
pub const MAX_TABLE_LEN: u32 = 1 << 20;
/// Size of the common table header (`SDT` header).
pub const HEADER_LEN: usize = 36;
/// Size of an ACPI 1.0 RSDP.
pub const RSDP_V1_LEN: usize = 20;
/// Size of an ACPI 2.0+ RSDP.
pub const RSDP_V2_LEN: usize = 36;
/// I/O APICs [`ApicInfo`] keeps.
pub const MAX_IO_APICS: usize = 8;
/// Interrupt source overrides [`ApicInfo`] keeps. ISA has 16 IRQs.
pub const MAX_OVERRIDES: usize = 16;

/// Copies bytes out of physical memory.
pub trait PhysMemory {
    /// Fill `buf` from physical address `phys` onwards. Fails if any byte
    /// of the range cannot be read.
    fn read(&mut self, phys: u64, buf: &mut [u8]) -> Result<(), Error>;
}

/// Why a table was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// [`PhysMemory::read`] failed at this address.
    Unreadable(u64),
    /// The RSDP is malformed; the string says how.
    BadRsdp(&'static str),
    /// The table at `phys` with signature `sig` is malformed.
    BadTable {
        sig: [u8; 4],
        phys: u64,
        why: &'static str,
    },
    /// More entries of a kind than [`ApicInfo`] keeps.
    TooMany(&'static str),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Unreadable(p) => write!(f, "cannot read physical memory at {p:#x}"),
            Error::BadRsdp(why) => write!(f, "bad RSDP: {why}"),
            Error::BadTable { sig, phys, why } => write!(
                f,
                "bad {} table at {phys:#x}: {why}",
                core::str::from_utf8(sig).unwrap_or("????")
            ),
            Error::TooMany(what) => write!(f, "too many {what}"),
        }
    }
}

fn u16_at(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn u64_at(b: &[u8], off: usize) -> u64 {
    u64::from(u32_at(b, off)) | u64::from(u32_at(b, off + 4)) << 32
}

fn sum(b: &[u8]) -> u8 {
    b.iter().fold(0u8, |a, &x| a.wrapping_add(x))
}

/// What the RSDP says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rsdp {
    /// 0 for ACPI 1.0, 2 or more for ACPI 2.0+.
    pub revision: u8,
    /// Physical address of the RSDT (32-bit), or 0.
    pub rsdt: u32,
    /// Physical address of the XSDT, or 0 (always 0 in revision 0).
    pub xsdt: u64,
}

/// Parse an RSDP from its bytes: 20 for revision 0, at least 36 otherwise
/// (BootInfo carries a 36-byte copy).
pub fn parse_rsdp(b: &[u8]) -> Result<Rsdp, Error> {
    if b.len() < RSDP_V1_LEN {
        return Err(Error::BadRsdp("shorter than 20 bytes"));
    }
    if &b[..8] != b"RSD PTR " {
        return Err(Error::BadRsdp("signature is not \"RSD PTR \""));
    }
    if sum(&b[..RSDP_V1_LEN]) != 0 {
        return Err(Error::BadRsdp(
            "checksum over the first 20 bytes is not zero",
        ));
    }
    let revision = b[15];
    let rsdt = u32_at(b, 16);
    if revision == 0 {
        return Ok(Rsdp {
            revision,
            rsdt,
            xsdt: 0,
        });
    }
    if b.len() < RSDP_V2_LEN {
        return Err(Error::BadRsdp("revision 2 but shorter than 36 bytes"));
    }
    let len = u32_at(b, 20);
    if len as usize != RSDP_V2_LEN {
        // Every ACPI version so far defines a 36-byte RSDP; a longer one
        // would carry fields this reader does not know.
        return Err(Error::BadRsdp("length field is not 36"));
    }
    if sum(&b[..RSDP_V2_LEN]) != 0 {
        return Err(Error::BadRsdp("extended checksum is not zero"));
    }
    Ok(Rsdp {
        revision,
        rsdt,
        xsdt: u64_at(b, 24),
    })
}

/// A table whose header and checksum have been checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Table {
    pub sig: [u8; 4],
    pub phys: u64,
    pub len: u32,
    pub revision: u8,
}

/// Read and check the table at `phys`. If `want` is given, a different
/// signature is an error.
pub fn table(mem: &mut dyn PhysMemory, phys: u64, want: Option<&[u8; 4]>) -> Result<Table, Error> {
    let mut h = [0u8; HEADER_LEN];
    mem.read(phys, &mut h)?;
    let sig = [h[0], h[1], h[2], h[3]];
    let bad = |why| Error::BadTable { sig, phys, why };
    if let Some(w) = want
        && *w != sig
    {
        return Err(bad("unexpected signature"));
    }
    let len = u32_at(&h, 4);
    if (len as usize) < HEADER_LEN {
        return Err(bad("length is shorter than the header"));
    }
    if len > MAX_TABLE_LEN {
        return Err(bad("length is over the 1 MiB limit"));
    }
    if phys.checked_add(u64::from(len)).is_none() {
        return Err(bad("table wraps the address space"));
    }
    // Checksum the whole table in chunks.
    let mut total = sum(&h);
    let mut off = HEADER_LEN as u64;
    let mut chunk = [0u8; 256];
    while off < u64::from(len) {
        let n = (u64::from(len) - off).min(chunk.len() as u64) as usize;
        mem.read(phys + off, &mut chunk[..n])?;
        total = total.wrapping_add(sum(&chunk[..n]));
        off += n as u64;
    }
    if total != 0 {
        return Err(bad("checksum is not zero"));
    }
    Ok(Table {
        sig,
        phys,
        len,
        revision: h[8],
    })
}

/// The root table: the XSDT when the RSDP gives one, else the RSDT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Root {
    pub table: Table,
    /// 8 for the XSDT, 4 for the RSDT.
    pub entry_size: u8,
}

impl Root {
    /// Number of table pointers in the root table.
    pub fn entries(&self) -> u32 {
        (self.table.len - HEADER_LEN as u32) / u32::from(self.entry_size)
    }

    /// Physical address of entry `i`. The caller keeps `i` below
    /// [`Root::entries`].
    pub fn entry(&self, mem: &mut dyn PhysMemory, i: u32) -> Result<u64, Error> {
        let at = self.table.phys + HEADER_LEN as u64 + u64::from(i) * u64::from(self.entry_size);
        let mut b = [0u8; 8];
        let n = usize::from(self.entry_size);
        mem.read(at, &mut b[..n])?;
        Ok(u64::from_le_bytes(b))
    }

    /// The first table with signature `sig` that passes its checks.
    /// Pointers to tables that fail are skipped: firmware sometimes lists
    /// a stale or unreadable entry, and one bad table should not hide the
    /// others. `Ok(None)` if none is found.
    pub fn find(&self, mem: &mut dyn PhysMemory, sig: &[u8; 4]) -> Result<Option<Table>, Error> {
        for i in 0..self.entries() {
            let phys = self.entry(mem, i)?;
            if phys == 0 {
                continue;
            }
            let mut s = [0u8; 4];
            if mem.read(phys, &mut s).is_err() || &s != sig {
                continue;
            }
            if let Ok(t) = table(mem, phys, Some(sig)) {
                return Ok(Some(t));
            }
        }
        Ok(None)
    }
}

/// Read and check the root table the RSDP points at.
pub fn root(mem: &mut dyn PhysMemory, rsdp: &Rsdp) -> Result<Root, Error> {
    let (phys, sig, entry_size) = if rsdp.xsdt != 0 {
        (rsdp.xsdt, b"XSDT", 8)
    } else if rsdp.rsdt != 0 {
        (u64::from(rsdp.rsdt), b"RSDT", 4)
    } else {
        return Err(Error::BadRsdp("neither an XSDT nor an RSDT address"));
    };
    let table = table(mem, phys, Some(sig))?;
    Ok(Root { table, entry_size })
}

/// An I/O APIC, from MADT entry type 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoApic {
    pub id: u8,
    pub phys: u32,
    /// First global system interrupt (GSI) it handles.
    pub gsi_base: u32,
}

/// Interrupt pin polarity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Polarity {
    #[default]
    ActiveHigh,
    ActiveLow,
}

/// Interrupt trigger mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trigger {
    #[default]
    Edge,
    Level,
}

/// An interrupt source override, from MADT entry type 2: ISA IRQ `source`
/// arrives on `gsi` with these pin settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Override {
    pub source: u8,
    pub gsi: u32,
    pub polarity: Polarity,
    pub trigger: Trigger,
}

/// What the kernel needs from the MADT.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApicInfo {
    /// Local APIC base, after any address override (entry type 5).
    pub local_apic_phys: u64,
    /// MADT flag `PCAT_COMPAT`: a legacy 8259 pair is present and must be
    /// masked before the APICs are used.
    pub pcat_compat: bool,
    /// Enabled or online-capable processors (entry types 0 and 9).
    pub processors: u32,
    pub io_apics: [IoApic; MAX_IO_APICS],
    pub io_apic_count: usize,
    pub overrides: [Override; MAX_OVERRIDES],
    pub override_count: usize,
}

impl ApicInfo {
    /// The I/O APICs found.
    pub fn io_apics(&self) -> &[IoApic] {
        &self.io_apics[..self.io_apic_count]
    }

    /// The interrupt source overrides found.
    pub fn overrides(&self) -> &[Override] {
        &self.overrides[..self.override_count]
    }

    /// Where ISA IRQ `irq` arrives: its override if there is one, else
    /// GSI `irq`, active high and edge triggered (the ISA defaults).
    pub fn isa_irq(&self, irq: u8) -> Override {
        self.overrides()
            .iter()
            .copied()
            .find(|o| o.source == irq)
            .unwrap_or(Override {
                source: irq,
                gsi: u32::from(irq),
                polarity: Polarity::ActiveHigh,
                trigger: Trigger::Edge,
            })
    }

    /// The I/O APIC that handles `gsi`, and the pin on it. An I/O APIC's
    /// pin count is in its own registers, not in the MADT, so this picks
    /// the one with the highest `gsi_base` not above `gsi`; the caller
    /// checks the pin against that I/O APIC's maximum redirection entry.
    pub fn io_apic_for(&self, gsi: u32) -> Option<(IoApic, u32)> {
        self.io_apics()
            .iter()
            .copied()
            .filter(|a| a.gsi_base <= gsi)
            .max_by_key(|a| a.gsi_base)
            .map(|a| (a, gsi - a.gsi_base))
    }
}

/// MPS INTI flags (MADT entry types 2 to 4): bits 0–1 polarity, 2–3
/// trigger mode; 0 means "conforms to the bus", which for ISA is active
/// high and edge.
fn inti_flags(flags: u16) -> Result<(Polarity, Trigger), &'static str> {
    let polarity = match flags & 3 {
        0 | 1 => Polarity::ActiveHigh,
        3 => Polarity::ActiveLow,
        _ => return Err("reserved polarity in an interrupt source override"),
    };
    let trigger = match (flags >> 2) & 3 {
        0 | 1 => Trigger::Edge,
        3 => Trigger::Level,
        _ => return Err("reserved trigger mode in an interrupt source override"),
    };
    Ok((polarity, trigger))
}

/// Parse a MADT ("APIC") that [`table`] or [`Root::find`] has checked.
pub fn madt(mem: &mut dyn PhysMemory, t: &Table) -> Result<ApicInfo, Error> {
    let bad = |why| Error::BadTable {
        sig: t.sig,
        phys: t.phys,
        why,
    };
    if &t.sig != b"APIC" {
        return Err(bad("not a MADT"));
    }
    const FIXED: u32 = HEADER_LEN as u32 + 8;
    if t.len < FIXED {
        return Err(bad("shorter than its fixed fields"));
    }
    let mut fixed = [0u8; 8];
    mem.read(t.phys + HEADER_LEN as u64, &mut fixed)?;
    let mut info = ApicInfo {
        local_apic_phys: u64::from(u32_at(&fixed, 0)),
        pcat_compat: u32_at(&fixed, 4) & 1 != 0,
        ..ApicInfo::default()
    };
    let mut off = FIXED;
    while off < t.len {
        if t.len - off < 2 {
            return Err(bad("entry header runs past the end"));
        }
        let mut e = [0u8; 255];
        mem.read(t.phys + u64::from(off), &mut e[..2])?;
        let (kind, len) = (e[0], u32::from(e[1]));
        if len < 2 {
            return Err(bad("entry shorter than its header"));
        }
        if len > t.len - off {
            return Err(bad("entry runs past the end"));
        }
        mem.read(t.phys + u64::from(off), &mut e[..len as usize])?;
        let need = |n: u32| {
            if len < n {
                Err(bad("entry shorter than its type requires"))
            } else {
                Ok(())
            }
        };
        match kind {
            // Processor local APIC: flags bit 0 enabled, bit 1 online
            // capable.
            0 => {
                need(8)?;
                if u32_at(&e, 4) & 3 != 0 {
                    info.processors = info.processors.saturating_add(1);
                }
            }
            1 => {
                need(12)?;
                if info.io_apic_count == MAX_IO_APICS {
                    return Err(Error::TooMany("I/O APICs in the MADT"));
                }
                info.io_apics[info.io_apic_count] = IoApic {
                    id: e[2],
                    phys: u32_at(&e, 4),
                    gsi_base: u32_at(&e, 8),
                };
                info.io_apic_count += 1;
            }
            2 => {
                need(10)?;
                if e[2] != 0 {
                    return Err(bad("interrupt source override for a bus other than ISA"));
                }
                if e[3] >= 16 {
                    return Err(bad("interrupt source override for an IRQ above 15"));
                }
                if info.overrides().iter().any(|o| o.source == e[3]) {
                    return Err(bad("two interrupt source overrides for one IRQ"));
                }
                if info.override_count == MAX_OVERRIDES {
                    return Err(Error::TooMany("interrupt source overrides in the MADT"));
                }
                let (polarity, trigger) = inti_flags(u16_at(&e, 8)).map_err(bad)?;
                info.overrides[info.override_count] = Override {
                    source: e[3],
                    gsi: u32_at(&e, 4),
                    polarity,
                    trigger,
                };
                info.override_count += 1;
            }
            // Local APIC address override.
            5 => {
                need(12)?;
                info.local_apic_phys = u64_at(&e, 4);
            }
            // Processor local x2APIC.
            9 => {
                need(16)?;
                if u32_at(&e, 8) & 3 != 0 {
                    info.processors = info.processors.saturating_add(1);
                }
            }
            // NMI sources, local APIC NMI and everything else: not needed
            // yet.
            _ => {}
        }
        off += len;
    }
    if info.local_apic_phys == 0 {
        return Err(bad("local APIC address is zero"));
    }
    if info.local_apic_phys & 0xFFF != 0 {
        return Err(bad("local APIC address is not page aligned"));
    }
    if info
        .io_apics()
        .iter()
        .any(|a| a.phys == 0 || a.phys & 0xFFF != 0)
    {
        return Err(bad("I/O APIC address is zero or not page aligned"));
    }
    Ok(info)
}

/// What the kernel needs from the HPET table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hpet {
    /// Base of the HPET register block (memory space only).
    pub phys: u64,
    /// The table's HPET number.
    pub number: u8,
    /// Minimum clock ticks for periodic mode without lost interrupts.
    pub min_tick: u16,
}

/// Parse an HPET table that [`table`] or [`Root::find`] has checked.
pub fn hpet(mem: &mut dyn PhysMemory, t: &Table) -> Result<Hpet, Error> {
    let bad = |why| Error::BadTable {
        sig: t.sig,
        phys: t.phys,
        why,
    };
    if &t.sig != b"HPET" {
        return Err(bad("not an HPET table"));
    }
    const LEN: u32 = HEADER_LEN as u32 + 20;
    if t.len < LEN {
        return Err(bad("shorter than its fixed fields"));
    }
    let mut b = [0u8; 20];
    mem.read(t.phys + HEADER_LEN as u64, &mut b)?;
    // Generic address structure at offset 4: space id, bit width, bit
    // offset, access size, address.
    if b[4] != 0 {
        return Err(bad("HPET block is not in memory space"));
    }
    let phys = u64_at(&b, 8);
    if phys == 0 || phys & 0x3FF != 0 {
        return Err(bad("HPET address is zero or not 1 KiB aligned"));
    }
    Ok(Hpet {
        phys,
        number: b[16],
        min_tick: u16_at(&b, 17),
    })
}
