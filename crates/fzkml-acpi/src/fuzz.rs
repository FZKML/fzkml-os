//! Shared by the cargo-fuzz target and `tests/fuzz_smoke.rs`: feed
//! arbitrary bytes to every entry point and check the properties that must
//! hold whatever the input.

use crate::{Error, MAX_IO_APICS, MAX_OVERRIDES, PhysMemory, hpet, madt, parse_rsdp, root, table};

/// Physical memory made of one byte slice at address `base`.
#[derive(Debug)]
pub struct SliceMemory<'a> {
    pub base: u64,
    pub bytes: &'a [u8],
}

impl PhysMemory for SliceMemory<'_> {
    fn read(&mut self, phys: u64, buf: &mut [u8]) -> Result<(), Error> {
        let start = phys
            .checked_sub(self.base)
            .and_then(|o| usize::try_from(o).ok())
            .ok_or(Error::Unreadable(phys))?;
        let end = start
            .checked_add(buf.len())
            .ok_or(Error::Unreadable(phys))?;
        let src = self.bytes.get(start..end).ok_or(Error::Unreadable(phys))?;
        buf.copy_from_slice(src);
        Ok(())
    }
}

/// Run every parser on `data` and check the invariants.
pub fn run(data: &[u8]) {
    let _ = parse_rsdp(data);
    let mut mem = SliceMemory {
        base: 0x1000,
        bytes: data,
    };
    // The data as a RSDP at the start of memory, leading to whatever its
    // pointers name inside the same bytes.
    if let Ok(rsdp) = parse_rsdp(data)
        && let Ok(r) = root(&mut mem, &rsdp)
    {
        for sig in [b"APIC", b"HPET"] {
            if let Ok(Some(t)) = r.find(&mut mem, sig) {
                check(&mut mem, &t);
            }
        }
    }
    // The data as a table at its start.
    if let Ok(t) = table(&mut mem, 0x1000, None) {
        assert!(t.len as usize <= data.len());
        check(&mut mem, &t);
    }
}

fn check(mem: &mut SliceMemory<'_>, t: &crate::Table) {
    if let Ok(info) = madt(mem, t) {
        assert!(info.io_apic_count <= MAX_IO_APICS);
        assert!(info.override_count <= MAX_OVERRIDES);
        assert!(info.local_apic_phys != 0 && info.local_apic_phys & 0xFFF == 0);
        for irq in 0..16 {
            let o = info.isa_irq(irq);
            assert_eq!(o.source, irq);
            if let Some((a, pin)) = info.io_apic_for(o.gsi) {
                assert_eq!(a.gsi_base + pin, o.gsi);
            }
        }
    }
    if let Ok(h) = hpet(mem, t) {
        assert!(h.phys != 0 && h.phys & 0x3FF == 0);
    }
}
