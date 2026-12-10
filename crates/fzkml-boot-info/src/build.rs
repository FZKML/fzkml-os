//! The memory-map builder the loaders share (ADR 0003, "Translation
//! rules").
//!
//! A loader describes memory as [`Range`]s: the firmware's map (UEFI
//! descriptors or E820 entries, already translated to [`MemoryKind`]s) and
//! its own allocations. [`build_map`] applies the ADR's page rounding,
//! resolves overlaps by the ADR's strictness order, and writes a canonical
//! map: sorted, without overlaps, adjacent entries of one kind merged.
//!
//! Overlaps are resolved by priority, from strictest: `BadMemory`,
//! `Reserved`, `AcpiNvs`, `FirmwareRuntime`, `AcpiReclaimable`, then the
//! loader's own kinds (`KernelImage`, `BootInfo`, `BootStructures`,
//! `BootStack`, `Initramfs`), then `LoaderReclaimable`, then `Usable`. A
//! loader allocation therefore replaces the `Usable` or
//! `LoaderReclaimable` memory it was taken from, and can never hide a
//! firmware range. If it overlapped one, the firmware kind would win and
//! the validator would reject the BootInfo.

use crate::{MemoryKind, MemoryMapEntry, PAGE_SIZE};

/// One input range, `start..end`, not yet rounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    /// First byte.
    pub start: u64,
    /// One past the last byte.
    pub end: u64,
    /// What the range holds.
    pub kind: MemoryKind,
}

/// Why [`build_map`] produced nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// `points` holds fewer than twice as many slots as there are ranges.
    ScratchTooSmall,
    /// The map needs more entries than `out` holds.
    TooManyEntries,
}

/// Higher wins.
const fn priority(kind: MemoryKind) -> u8 {
    match kind {
        MemoryKind::Usable => 0,
        MemoryKind::LoaderReclaimable => 1,
        MemoryKind::KernelImage
        | MemoryKind::BootInfo
        | MemoryKind::BootStructures
        | MemoryKind::BootStack
        | MemoryKind::Initramfs => 2,
        MemoryKind::AcpiReclaimable => 3,
        MemoryKind::FirmwareRuntime => 4,
        MemoryKind::AcpiNvs => 5,
        MemoryKind::Reserved => 6,
        MemoryKind::BadMemory => 7,
    }
}

/// Round per the ADR: `Usable` and `LoaderReclaimable` shrink inwards,
/// every other kind grows outwards. `None` if nothing is left.
fn rounded(r: &Range) -> Option<(u64, u64)> {
    let page = PAGE_SIZE;
    let (start, end) = if matches!(r.kind, MemoryKind::Usable | MemoryKind::LoaderReclaimable) {
        (r.start.checked_next_multiple_of(page)?, r.end & !(page - 1))
    } else {
        (
            r.start & !(page - 1),
            r.end.checked_next_multiple_of(page).unwrap_or(!(page - 1)),
        )
    };
    (start < end).then_some((start, end))
}

/// Build the canonical map of `ranges` into `out`; returns its length.
///
/// `points` is scratch space of at least `2 * ranges.len()` slots. Runs in
/// O(ranges²) time without allocating, which is fine for the few hundred
/// ranges a firmware map has.
pub fn build_map(
    ranges: &[Range],
    points: &mut [u64],
    out: &mut [MemoryMapEntry],
) -> Result<usize, BuildError> {
    if points.len() < 2 * ranges.len() {
        return Err(BuildError::ScratchTooSmall);
    }
    let mut n = 0;
    for r in ranges {
        if let Some((s, e)) = rounded(r) {
            points[n] = s;
            points[n + 1] = e;
            n += 2;
        }
    }
    let points = &mut points[..n];
    points.sort_unstable();
    let mut unique = 0;
    for i in 0..points.len() {
        if i == 0 || points[i] != points[unique - 1] {
            points[unique] = points[i];
            unique += 1;
        }
    }
    let points = &points[..unique];

    let mut m = 0;
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        let winner = ranges
            .iter()
            .filter(|r| rounded(r).is_some_and(|(s, e)| s <= a && b <= e))
            .map(|r| r.kind)
            .max_by_key(|&k| priority(k));
        let Some(kind) = winner else { continue };
        if m > 0 {
            let last: &mut MemoryMapEntry = &mut out[m - 1];
            let last_end = last.phys_start.get() + last.length.get();
            if last_end == a && last.kind.get() == kind as u32 {
                last.length.set(last.length.get() + (b - a));
                continue;
            }
        }
        *out.get_mut(m).ok_or(BuildError::TooManyEntries)? = MemoryMapEntry::new(a, b - a, kind);
        m += 1;
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use MemoryKind::*;

    fn run(ranges: &[Range]) -> [(u64, u64, MemoryKind); 8] {
        let mut points = [0u64; 64];
        let mut out = [MemoryMapEntry::new(0, 0, Usable); 8];
        let n = build_map(ranges, &mut points, &mut out).unwrap();
        let mut r = [(0, 0, Usable); 8];
        for (i, e) in out[..n].iter().enumerate() {
            r[i] = (
                e.phys_start.get(),
                e.phys_start.get() + e.length.get(),
                e.memory_kind().unwrap(),
            );
        }
        r
    }

    fn r(start: u64, end: u64, kind: MemoryKind) -> Range {
        Range { start, end, kind }
    }

    #[test]
    fn rounding_and_strictness() {
        // QEMU-like E820 low memory: usable to 0x9FC00, then reserved EBDA.
        let got = run(&[
            r(0, 0x9FC00, Usable),
            r(0x9FC00, 0xA0000, Reserved),
            r(0xF0000, 0x10_0000, Reserved),
        ]);
        assert_eq!(got[0], (0, 0x9F000, Usable));
        assert_eq!(got[1], (0x9F000, 0xA0000, Reserved));
        assert_eq!(got[2], (0xF0000, 0x10_0000, Reserved));
        assert_eq!(got[3], (0, 0, Usable));
    }

    #[test]
    fn allocations_replace_usable_and_merge() {
        let got = run(&[
            r(0x10_0000, 0x80_0000, Usable),
            r(0x20_0000, 0x30_0000, KernelImage),
            r(0x30_0000, 0x30_1000, BootStack),
            r(0x30_1000, 0x30_3000, BootStack),
        ]);
        assert_eq!(got[0], (0x10_0000, 0x20_0000, Usable));
        assert_eq!(got[1], (0x20_0000, 0x30_0000, KernelImage));
        assert_eq!(got[2], (0x30_0000, 0x30_3000, BootStack));
        assert_eq!(got[3], (0x30_3000, 0x80_0000, Usable));
    }

    #[test]
    fn stricter_firmware_kind_wins_over_allocation() {
        let got = run(&[
            r(0, 0x4000, Usable),
            r(0x1000, 0x3000, KernelImage),
            r(0x2000, 0x2800, AcpiNvs),
        ]);
        assert_eq!(got[1], (0x1000, 0x2000, KernelImage));
        assert_eq!(got[2], (0x2000, 0x3000, AcpiNvs));
    }

    #[test]
    fn errors() {
        let mut points = [0u64; 1];
        let mut out = [MemoryMapEntry::new(0, 0, Usable); 1];
        assert_eq!(
            build_map(&[r(0, 4096, Usable)], &mut points, &mut out),
            Err(BuildError::ScratchTooSmall)
        );
        let mut points = [0u64; 4];
        assert_eq!(
            build_map(
                &[r(0, 4096, Usable), r(8192, 12288, Reserved)],
                &mut points,
                &mut out
            ),
            Err(BuildError::TooManyEntries)
        );
    }
}
