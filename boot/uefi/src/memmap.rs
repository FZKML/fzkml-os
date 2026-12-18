//! Translate the final UEFI memory map into a canonical BootInfo memory map
//! (ADR 0003, "Memory kinds and ownership at handoff"), splitting out the
//! loader's own allocations under their kinds. No allocation: the caller
//! provides the working arrays.

use fzkml_boot_info::{MemoryKind, MemoryMapEntry, PAGE_SIZE};

/// ADR 0003's translation of a UEFI memory type.
pub(crate) fn translate(efi_type: u32) -> MemoryKind {
    match efi_type {
        7 => MemoryKind::Usable,
        1..=4 => MemoryKind::LoaderReclaimable,
        5 | 6 => MemoryKind::FirmwareRuntime,
        8 => MemoryKind::BadMemory,
        9 => MemoryKind::AcpiReclaimable,
        10 => MemoryKind::AcpiNvs,
        _ => MemoryKind::Reserved,
    }
}

fn end(e: &MemoryMapEntry) -> u64 {
    e.phys_start.get() + e.length.get()
}

/// Build the map into `out` and return its length.
///
/// `input` holds the translated firmware ranges (`count` of them);
/// `overrides` are (start, length, kind) ranges that replace whatever they
/// cover. `scratch` must be at least as long as `out`.
pub(crate) fn canonical(
    input: &[MemoryMapEntry],
    overrides: &[(u64, u64, MemoryKind)],
    scratch: &mut [MemoryMapEntry],
    out: &mut [MemoryMapEntry],
) -> Result<usize, &'static str> {
    // Cut every override out of the firmware ranges.
    let mut n = 0;
    for r in input {
        let mut pieces: [(u64, u64); 8] = [(0, 0); 8];
        let mut count = 1;
        pieces[0] = (r.phys_start.get(), end(r));
        for &(os, ol, _) in overrides {
            let oe = os + ol;
            let mut next: [(u64, u64); 8] = [(0, 0); 8];
            let mut k = 0;
            for &(s, e) in &pieces[..count] {
                if oe <= s || e <= os {
                    next[k] = (s, e);
                    k += 1;
                } else {
                    if s < os {
                        next[k] = (s, os);
                        k += 1;
                    }
                    if oe < e {
                        next[k] = (oe, e);
                        k += 1;
                    }
                }
                if k >= 7 {
                    return Err("memory map: too many pieces");
                }
            }
            pieces = next;
            count = k;
        }
        let kind = r.memory_kind().ok_or("memory map: bad kind")?;
        for &(s, e) in &pieces[..count] {
            *scratch.get_mut(n).ok_or("memory map: too many entries")? =
                MemoryMapEntry::new(s, e - s, kind);
            n += 1;
        }
    }
    for &(s, l, kind) in overrides {
        *scratch.get_mut(n).ok_or("memory map: too many entries")? =
            MemoryMapEntry::new(s, l, kind);
        n += 1;
    }
    // Sort by start (insertion sort: a few hundred entries at most).
    let work = &mut scratch[..n];
    for i in 1..work.len() {
        let mut j = i;
        while j > 0 && work[j - 1].phys_start.get() > work[j].phys_start.get() {
            work.swap(j - 1, j);
            j -= 1;
        }
    }
    // Drop empty or unaligned ranges defensively, merge equal neighbours.
    let mut m = 0;
    for e in work.iter() {
        if e.length.get() == 0
            || e.phys_start.get() % PAGE_SIZE != 0
            || e.length.get() % PAGE_SIZE != 0
        {
            continue;
        }
        if m > 0 && end(&out[m - 1]) == e.phys_start.get() && out[m - 1].kind == e.kind {
            let len = out[m - 1].length.get() + e.length.get();
            out[m - 1].length.set(len);
            continue;
        }
        *out.get_mut(m).ok_or("memory map: too many entries")? = *e;
        m += 1;
    }
    Ok(m)
}
