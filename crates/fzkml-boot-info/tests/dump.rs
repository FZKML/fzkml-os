//! The canonical text form (KOS-110) of the two valid golden fixtures, line
//! for line. `tools/ci/test_bootinfo_diff.py` parses the same expected files,
//! so the kernel's writer and the host tool's reader cannot drift apart.
//!
//! After an intended format change, rewrite them with
//! `FZKML_BLESS=1 cargo test -p fzkml-boot-info --test dump` and review the
//! difference.

use std::path::Path;

use fzkml_boot_info::{DUMP_PREFIX, dump, parse};

fn tests_dir() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests"))
}

fn dump_of(vector: &str) -> String {
    let bytes = std::fs::read(tests_dir().join("vectors").join(vector)).unwrap();
    let mut text = String::new();
    dump(&parse(&bytes).unwrap(), &mut text).unwrap();
    text
}

#[test]
fn golden_text() {
    for name in ["valid-uefi", "valid-bios"] {
        let got = dump_of(&format!("{name}.bin"));
        let path = tests_dir().join("dumps").join(format!("{name}.txt"));
        if std::env::var_os("FZKML_BLESS").is_some() {
            std::fs::write(&path, &got).unwrap();
        }
        assert_eq!(got, std::fs::read_to_string(&path).unwrap(), "{name}");
    }
}

#[test]
fn end_line_counts_the_lines() {
    let text = dump_of("valid-uefi.bin");
    let lines: Vec<_> = text.lines().collect();
    assert!(lines.iter().all(|l| l.starts_with(DUMP_PREFIX)));
    assert_eq!(lines[0], format!("{DUMP_PREFIX}begin 1"));
    assert_eq!(
        lines[lines.len() - 1],
        format!("{DUMP_PREFIX}end {}", lines.len() - 2)
    );
}

/// The UEFI fixture carries a firmware seed. Its bytes must not reach a log.
#[test]
fn the_entropy_seed_is_not_printed() {
    let bytes = std::fs::read(tests_dir().join("vectors/valid-uefi.bin")).unwrap();
    let info = parse(&bytes).unwrap();
    let seed = info.header().entropy_seed;
    assert!(seed.iter().any(|&b| b != 0), "fixture has no seed");
    let text = dump_of("valid-uefi.bin");
    let hex: String = seed.iter().map(|b| format!("{b:02x}")).collect();
    assert!(text.contains("entropy_seed_len 32"));
    for part in [&hex[..8], &hex[hex.len() - 8..]] {
        assert!(!text.contains(part), "{part}");
    }
}
