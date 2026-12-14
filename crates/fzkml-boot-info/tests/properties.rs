//! Property tests over randomly generated BootInfos (seeded, reproducible).
//! The generator is tests/common/mod.rs `random_spec`; set
//! `FZKML_PROPTEST_CASES` to run more cases than the default.

mod common;

use common::*;
use fzkml_boot_info::*;
use zerocopy::little_endian::{U32, U64};

const SEED: u64 = 0x4B4F_532D_3130_3121; // "KOS-101!"

fn each_case(default: u64, mut f: impl FnMut(&mut Rng, Spec, Vec<u8>)) {
    let mut rng = Rng(SEED);
    for _ in 0..cases(default) {
        let spec = random_spec(&mut rng);
        let bytes = spec.encode();
        f(&mut rng, spec, bytes);
    }
}

#[test]
fn generated_boot_infos_are_valid_and_round_trip() {
    each_case(2000, |_, spec, bytes| {
        let info = parse(&bytes).unwrap_or_else(|e| panic!("{e} for {spec:#?}"));
        assert_eq!(info.memory_map(), &spec.map[..]);
        assert_eq!(Spec::from_view(&info).encode(), bytes);
        assert!(
            info.memory_map()
                .windows(2)
                .all(|w| w[0].end() <= u128::from(w[1].phys_start.get()))
        );
    });
}

#[test]
fn swapping_two_entries_is_unsorted() {
    each_case(1000, |rng, spec, bytes| {
        let n = spec.map.len();
        let i = rng.below(n as u64 - 1) as usize;
        let j = i + 1 + rng.below((n - i - 1) as u64) as usize;
        let bytes = with_map(bytes, |m| m.swap(i, j));
        assert_eq!(
            validate(&bytes).err(),
            Some(BootInfoError::MemoryMapUnsorted)
        );
    });
}

#[test]
fn growing_an_entry_into_the_next_is_an_overlap() {
    each_case(1000, |rng, spec, bytes| {
        let i = rng.below(spec.map.len() as u64 - 1) as usize;
        let next = spec.map[i + 1].phys_start.get();
        let start = spec.map[i].phys_start.get();
        let len = next - start + rng.pages(spec.map[i + 1].length.get() / PAGE_SIZE + 8);
        let bytes = with_map(bytes, |m| m[i].length = U64::new(len));
        assert_eq!(
            validate(&bytes).err(),
            Some(BootInfoError::MemoryMapOverlap)
        );
    });
}

#[test]
fn equal_kinds_touching_is_not_canonical() {
    each_case(1000, |rng, spec, bytes| {
        let touching: Vec<usize> = (0..spec.map.len() - 1)
            .filter(|&i| spec.map[i].end() == u128::from(spec.map[i + 1].phys_start.get()))
            .collect();
        if touching.is_empty() {
            return;
        }
        let i = touching[rng.below(touching.len() as u64) as usize];
        let kind = spec.map[i].kind;
        let bytes = with_map(bytes, |m| m[i + 1].kind = kind);
        assert_eq!(
            validate(&bytes).err(),
            Some(BootInfoError::MemoryMapNotCanonical)
        );
    });
}

#[test]
fn unaligned_or_empty_entries_are_bad_ranges() {
    each_case(1000, |rng, spec, bytes| {
        let i = rng.below(spec.map.len() as u64) as usize;
        let which = rng.below(3);
        let bytes = with_map(bytes, |m| match which {
            0 => m[i].length = U64::ZERO,
            1 => m[i].length = U64::new(m[i].length.get() - 1 - rng.below(PAGE_SIZE - 1)),
            _ => m[i].phys_start = U64::new(m[i].phys_start.get() + 1 + rng.below(PAGE_SIZE - 1)),
        });
        assert_eq!(validate(&bytes).err(), Some(BootInfoError::BadMemoryRange));
    });
}

#[test]
fn kind_codes_outside_1_to_12_are_unknown() {
    each_case(500, |rng, spec, bytes| {
        let i = rng.below(spec.map.len() as u64) as usize;
        let code = match rng.below(3) {
            0 => 0,
            1 => 13 + rng.below(1000) as u32,
            _ => rng.next() as u32 | 0x8000_0000,
        };
        let bytes = with_map(bytes, |m| m[i].kind = U32::new(code));
        assert_eq!(
            validate(&bytes).err(),
            Some(BootInfoError::UnknownMemoryKind)
        );
    });
}

#[test]
fn ranges_outside_their_kind_are_rejected() {
    each_case(1000, |rng, spec, bytes| {
        // Move one of the self, kernel, root or stack ranges to the start
        // of a usable entry, which never has the required kind.
        let usable = spec
            .map
            .iter()
            .find(|e| e.memory_kind() == Some(MemoryKind::Usable))
            .unwrap()
            .phys_start;
        let (bytes, want) = match rng.below(4) {
            0 => (
                with_header(bytes, |h| h.bootinfo_phys = usable),
                BootInfoError::BadSelfRange,
            ),
            1 => (
                with_header(bytes, |h| h.kernel_phys_start = usable),
                BootInfoError::BadKernelRange,
            ),
            2 => (
                with_header(bytes, |h| h.page_table_root_phys = usable),
                BootInfoError::BadPageTableRoot,
            ),
            _ => (
                with_header(bytes, |h| h.stack_phys = usable),
                BootInfoError::BadStack,
            ),
        };
        assert_eq!(validate(&bytes).err(), Some(want));
    });
}

#[test]
fn every_prefix_shorter_than_total_size_is_rejected() {
    each_case(50, |rng, _, bytes| {
        for _ in 0..50 {
            let n = rng.below(bytes.len() as u64) as usize;
            let want = if n < 320 {
                BootInfoError::TooShort
            } else {
                BootInfoError::BadTotalSize
            };
            assert_eq!(validate(&bytes[..n]).err(), Some(want));
        }
    });
}

#[test]
fn trailing_bytes_are_ignored() {
    each_case(200, |rng, _, mut bytes| {
        let total = bytes.len();
        for _ in 0..rng.below(64) {
            bytes.push(rng.next() as u8);
        }
        assert_eq!(parse(&bytes).unwrap().as_bytes().len(), total);
    });
}

#[test]
fn a_non_zero_byte_in_unused_variable_area_is_rejected() {
    each_case(500, |rng, spec, bytes| {
        let info = parse(&bytes).unwrap();
        let h = info.header();
        let map_end = 320 + spec.map.len() * 24;
        let used_end =
            map_end + spec.loader_name.len() + spec.firmware_vendor.len() + spec.cmdline.len();
        // encode() pads to 8 after the strings; that padding is unused.
        if used_end == bytes.len() {
            return;
        }
        let at = used_end + rng.below((bytes.len() - used_end) as u64) as usize;
        let mut bytes = bytes.clone();
        bytes[at] = 1 + rng.below(255) as u8;
        assert_eq!(
            validate(&bytes).err(),
            Some(BootInfoError::ReservedNotZero),
            "{h:?}"
        );
    });
}
