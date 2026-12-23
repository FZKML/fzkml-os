//! The corpus in tests/corpus/, packed by hand by tools/fixtures/elf_corpus.py
//! without this crate. Each file must give the MANIFEST result under the
//! MANIFEST profile.

use std::path::PathBuf;

use fzkml_elf::*;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpus")
}

/// The `small` profile, as MANIFEST describes it.
const SMALL: Limits = Limits {
    max_file_size: 0x3800,
    max_program_headers: 5,
    max_load_segments: 3,
    ..Limits::KERNEL
};

fn manifest() -> Vec<(String, Limits, String)> {
    std::fs::read_to_string(dir().join("MANIFEST"))
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let limits = match f[1] {
                "kernel" => Limits::KERNEL,
                "small" => SMALL,
                "process" => Limits::PROCESS,
                p => panic!("unknown profile {p}"),
            };
            (f[0].to_string(), limits, f[2].to_string())
        })
        .collect()
}

#[test]
fn every_file_gives_its_expected_result() {
    let m = manifest();
    assert!(m.len() >= 36);
    for (name, limits, want) in m {
        let bytes = std::fs::read(dir().join(&name)).unwrap();
        let got = match parse(&bytes, &limits) {
            Ok(_) => "ok".to_string(),
            Err(e) => format!("{} {}", e.code(), e.name()),
        };
        assert_eq!(got, want, "{name}");
    }
}

#[test]
fn every_error_code_has_a_corpus_file() {
    let m = manifest();
    for e in ElfError::ALL {
        let want = format!("{} {}", e.code(), e.name());
        assert!(
            m.iter().any(|(_, _, w)| *w == want),
            "no corpus file for {want}"
        );
    }
}

#[test]
fn valid_kernel_reads_back() {
    let bytes = std::fs::read(dir().join("valid-kernel.elf")).unwrap();
    let elf = parse(&bytes, &Limits::KERNEL).unwrap();
    let base = 0xFFFF_FFFF_8000_0000u64;
    assert_eq!(elf.entry(), base + 0x1000);
    let segs: Vec<LoadSegment<'_>> = elf.load_segments().collect();
    assert_eq!(segs.len(), 3);
    assert_eq!(elf.program_headers().count(), 4);
    assert!(segs[0].readable() && segs[0].executable() && !segs[0].writable());
    assert!(segs[1].readable() && !segs[1].executable() && !segs[1].writable());
    assert!(segs[2].writable() && !segs[2].executable());
    assert_eq!(segs[0].header.p_vaddr, base);
    assert_eq!(segs[2].data, &bytes[0x3000..0x3800]);
    assert_eq!(segs[2].header.p_memsz, 0x5000);
    assert_eq!(elf.total_memsz(), 0x8000);
    assert_eq!(elf.vaddr_range(), (base, u128::from(base) + 0x8000));
}

#[test]
fn errors_display_and_round_trip() {
    assert_eq!(ElfError::BadMagic.to_string(), "ELF-REJECT 3 BadMagic");
    for e in ElfError::ALL {
        assert_eq!(ElfError::from_code(e.code()), Some(e));
    }
    assert_eq!(ElfError::from_code(0), None);
    assert_eq!(ElfError::from_code(23), None);
}
