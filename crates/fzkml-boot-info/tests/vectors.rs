//! Golden fixtures (tests/vectors/). They are packed by hand at ADR 0003's
//! offsets by tools/fixtures/boot_info_vectors.py, which does not use this
//! crate, so they check the crate rather than echo it.

mod common;

use std::path::PathBuf;

use common::*;
use fzkml_boot_info::*;
use zerocopy::IntoBytes;
use zerocopy::little_endian::U32;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors")
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// MANIFEST lines: (file, expected result).
fn manifest() -> Vec<(String, String)> {
    std::fs::read_to_string(dir().join("MANIFEST"))
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let (f, w) = l.split_once('\t').unwrap();
            (f.to_string(), w.to_string())
        })
        .collect()
}

#[test]
fn every_fixture_gives_its_expected_result() {
    let m = manifest();
    assert_eq!(m.len(), 27);
    for (name, want) in m {
        let got = match validate(&read(&name)) {
            Ok(_) => "ok".to_string(),
            Err(e) => format!("{} {}", e.code(), e.name()),
        };
        assert_eq!(got, want, "{name}");
    }
}

#[test]
fn one_rejection_fixture_per_code() {
    let m = manifest();
    for err in BootInfoError::ALL {
        let file = format!("reject-{:02}-{}.bin", err.code(), err.name());
        let want = format!("{} {}", err.code(), err.name());
        assert_eq!(
            m.iter().filter(|(f, w)| *f == file && *w == want).count(),
            1,
            "{file}"
        );
    }
}

#[test]
fn encoder_reproduces_the_valid_fixtures() {
    assert_eq!(uefi().encode(), read("valid-uefi.bin"));
    assert_eq!(bios().encode(), read("valid-bios.bin"));
}

#[test]
fn valid_fixtures_round_trip_byte_exact() {
    for name in ["valid-uefi.bin", "valid-bios.bin"] {
        let bytes = read(name);
        let info = parse(&bytes).unwrap();
        assert_eq!(info.as_bytes(), &bytes[..]);
        assert_eq!(Spec::from_view(&info).encode(), bytes, "{name}");
        assert_eq!(info.header().as_bytes(), &bytes[..320]);
        let off = info.header().memory_map_off.get() as usize;
        assert_eq!(
            info.memory_map().as_bytes(),
            &bytes[off..off + info.memory_map().len() * 24]
        );
    }
}

#[test]
fn valid_fixtures_read_back() {
    let bytes = read("valid-uefi.bin");
    let info = parse(&bytes).unwrap();
    assert_eq!(info.loader_name(), "fzkml-loader-uefi 0.1.0");
    assert_eq!(info.firmware_vendor(), "EDK II");
    assert_eq!(info.cmdline(), "console=ttyS0");
    assert_eq!(info.rsdp().len(), 36);
    assert_eq!(info.memory_map().len(), 14);

    let bytes = read("valid-bios.bin");
    let info = parse(&bytes).unwrap();
    assert_eq!(info.header().boot_source.get(), BOOT_SOURCE_BIOS);
    assert_eq!(info.firmware_vendor(), "");
    assert_eq!(info.cmdline(), "");
    assert_eq!(info.rsdp().len(), 20);
}

#[test]
fn encoder_ignores_the_layout_fields_it_owns() {
    let mut spec = uefi();
    spec.header.magic = *b"garbage!";
    spec.header.total_size = U32::new(7);
    spec.header.memory_map_off = U32::new(9999);
    spec.header.loader_name_off = U32::new(1);
    assert_eq!(spec.encode(), read("valid-uefi.bin"));
}

#[test]
fn encoder_errors() {
    let spec = uefi();
    let parts = spec.parts();
    let len = parts.encoded_len().unwrap();

    let mut small = vec![0u8; len - 1];
    assert_eq!(parts.encode(&mut small), Err(EncodeError::BufferTooSmall));

    // Bytes past the encoding are left alone.
    let mut big = vec![0xAAu8; len + 16];
    assert_eq!(parts.encode(&mut big), Ok(len));
    assert!(big[len..].iter().all(|&b| b == 0xAA));

    let mut bad = spec.clone();
    bad.loader_name.clear();
    let mut out = vec![0u8; len];
    assert_eq!(
        bad.parts().encode(&mut out),
        Err(EncodeError::Invalid(BootInfoError::BadString))
    );

    let mut huge = spec.clone();
    huge.cmdline = "x".repeat(70_000);
    assert_eq!(huge.parts().encoded_len(), None);
    assert_eq!(huge.parts().encode(&mut out), Err(EncodeError::TooLarge));
}

#[test]
fn display_is_the_serial_report() {
    assert_eq!(
        BootInfoError::BadMagic.to_string(),
        "BOOTINFO-REJECT 2 BadMagic"
    );
    for e in BootInfoError::ALL {
        assert_eq!(BootInfoError::from_code(e.code()), Some(e));
    }
    assert_eq!(BootInfoError::from_code(0), None);
    assert_eq!(BootInfoError::from_code(26), None);
}
