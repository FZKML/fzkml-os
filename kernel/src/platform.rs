//! Platform bring-up (KOS-206): find the MADT and HPET through ACPI, set
//! up the interrupt controllers and the clock, and log what was found.
//!
//! The kernel reads firmware tables through [`Firmware`]: a range inside a
//! RAM-set memory map entry is read through the physmap (ADR 0003); any
//! other range (SeaBIOS keeps its tables in `Reserved` memory, and the
//! RSDP itself may sit in the BIOS area) is mapped through the device
//! window first.

use fzkml_acpi::{ApicInfo, Error, PhysMemory, Table};
use fzkml_boot_info::BootInfo;

use crate::{apic, clock, devmap, kprintln};

struct Firmware<'a> {
    info: &'a BootInfo<'a>,
}

impl Firmware<'_> {
    /// Whether `[phys, phys + len)` lies inside one RAM-set entry.
    fn in_physmap(&self, phys: u64, len: u64) -> bool {
        let end = u128::from(phys) + u128::from(len);
        self.info.memory_map().iter().any(|e| {
            e.memory_kind().is_some_and(|k| k.is_ram())
                && u128::from(e.phys_start.get()) <= u128::from(phys)
                && end <= e.end()
        })
    }
}

impl PhysMemory for Firmware<'_> {
    #[allow(unsafe_code)]
    fn read(&mut self, phys: u64, buf: &mut [u8]) -> Result<(), Error> {
        let in_physmap = self.in_physmap(phys, buf.len() as u64);
        let physmap = self.info.header().physmap_virt_base.get();
        let mut page_virt = (u64::MAX, 0);
        for (i, b) in buf.iter_mut().enumerate() {
            let p = phys.checked_add(i as u64).ok_or(Error::Unreadable(phys))?;
            let virt = if in_physmap {
                physmap + p
            } else {
                // One page at a time, so that overlapping reads reuse the
                // same device-window pages.
                let page = p & !0xFFF;
                if page_virt.0 != page {
                    page_virt = (
                        page,
                        devmap::map(page, 4096).map_err(|_| Error::Unreadable(p))?,
                    );
                }
                page_virt.1 + (p - page)
            };
            // SAFETY: `virt` maps `p`: either through the physmap, which
            // covers every RAM-set range, or through a device-window page
            // just mapped. Firmware tables are not written by anyone while
            // the kernel reads them.
            *b = unsafe { (virt as *const u8).read_volatile() };
        }
        Ok(())
    }
}

/// Whether any byte of `[phys, phys + len)` is RAM. Device registers never
/// are: a table that says so is wrong, and writing there would change memory.
pub(crate) fn overlaps_ram(info: &BootInfo<'_>, phys: u64, len: u64) -> bool {
    let end = u128::from(phys) + u128::from(len);
    info.memory_map().iter().any(|e| {
        e.memory_kind().is_some_and(|k| k.is_ram())
            && u128::from(e.phys_start.get()) < end
            && u128::from(phys) < e.end()
    })
}

/// The address of a register page or block, unless it is in RAM.
fn registers(info: &BootInfo<'_>, table: &Table, phys: u64, len: u64) -> Result<(), Error> {
    if overlaps_ram(info, phys, len) {
        return Err(Error::BadTable {
            sig: table.sig,
            phys: table.phys,
            why: "device registers inside RAM",
        });
    }
    Ok(())
}

fn find_tables(info: &BootInfo<'_>) -> Result<(ApicInfo, Option<u64>), Error> {
    let h = info.header();
    let len = (h.rsdp_len.get() as usize).min(h.rsdp.len());
    let rsdp = fzkml_acpi::parse_rsdp(&h.rsdp[..len])?;
    let mut fw = Firmware { info };
    let root = fzkml_acpi::root(&mut fw, &rsdp)?;
    kprintln!(
        "acpi: rsdp revision {} at {:#x}, {} at {:#x} with {} tables",
        rsdp.revision,
        h.rsdp_phys.get(),
        if root.entry_size == 8 { "xsdt" } else { "rsdt" },
        root.table.phys,
        root.entries()
    );
    let madt = root
        .find(&mut fw, b"APIC")?
        .ok_or(Error::BadRsdp("no MADT"))?;
    let apic = fzkml_acpi::madt(&mut fw, &madt)?;
    kprintln!(
        "acpi: madt at {:#x}: {} processors, local apic {:#x}, 8259 pair {}",
        madt.phys,
        apic.processors,
        apic.local_apic_phys,
        if apic.pcat_compat {
            "present"
        } else {
            "absent"
        }
    );
    for a in apic.io_apics() {
        kprintln!(
            "acpi: io-apic {} at {:#x}, gsi base {}",
            a.id,
            a.phys,
            a.gsi_base
        );
    }
    registers(info, &madt, apic.local_apic_phys, 4096)?;
    for a in apic.io_apics() {
        registers(info, &madt, u64::from(a.phys), 4096)?;
    }
    for o in apic.overrides() {
        kprintln!(
            "acpi: irq {} -> gsi {} {:?} {:?}",
            o.source,
            o.gsi,
            o.polarity,
            o.trigger
        );
    }
    let hpet = match root.find(&mut fw, b"HPET")? {
        Some(t) => {
            let hp = fzkml_acpi::hpet(&mut fw, &t)?;
            kprintln!("acpi: hpet {} at {:#x}", hp.number, hp.phys);
            registers(info, &t, hp.phys, 1024)?;
            Some(hp.phys)
        }
        None => None,
    };
    Ok((apic, hpet))
}

/// Bring up ACPI, the APICs and the clock. Failures are logged; the kernel
/// carries on with polled I/O and no clock, and the tests that need these
/// fail.
pub(crate) fn init(info: &BootInfo<'_>) {
    let (madt, hpet) = match find_tables(info) {
        Ok(t) => t,
        Err(e) => {
            kprintln!("FZKML-KERNEL-ERROR acpi: {e}");
            return;
        }
    };
    match apic::init(&madt) {
        Ok(s) => kprintln!(
            "apic: {} id {} version {:#x}; {} io-apic(s), {} pins masked; 8259s masked",
            if s.x2apic { "x2apic" } else { "xapic" },
            s.id,
            s.version,
            s.io_apics,
            s.pins
        ),
        Err(e) => kprintln!("FZKML-KERNEL-ERROR apic: {e}"),
    }
    match clock::init(hpet) {
        Ok(s) => {
            kprintln!(
                "clock: source {}, calibrated against {} over {} ms",
                s.source,
                s.reference,
                clock::CALIBRATION_MS
            );
            kprintln!(
                "clock: hpet {} Hz, tsc {} Hz (invariant {}), lapic timer {} Hz at divide 16",
                s.hpet_hz,
                s.tsc_hz,
                if s.tsc_invariant { "yes" } else { "no" },
                s.lapic_timer_hz
            );
        }
        Err(e) => kprintln!("FZKML-KERNEL-ERROR clock: {e}"),
    }
    kprintln!("devmap: {} pages mapped", devmap::pages_used());
}
