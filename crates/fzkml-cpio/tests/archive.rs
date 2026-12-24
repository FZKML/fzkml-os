//! Archives as another program writes them, each way to spoil one, and the
//! fuzz target over random changes. `FZKML_PROPTEST_CASES` scales the last.

use fzkml_cpio::{CpioError, MAX_FILES, MAX_NAME, fuzz, parse};

/// What `printf 'init\nservices/echo\n' | cpio -o -H newc --reproducible
/// --owner=0:0` of GNU cpio 2.15 wrote for files of 5 and 4 bytes.
const GNU: &[u8] = include_bytes!("corpus/gnu.cpio");

fn entry(name: &[u8], mode: usize, links: usize, data: &[u8]) -> Vec<u8> {
    let (size, name_size) = (data.len(), name.len() + 1);
    let fields = [1, mode, 0, 0, links, 0, size, 0, 0, 0, 0, name_size, 0];
    let mut v = b"070701".to_vec();
    for f in fields {
        v.extend(format!("{f:08x}").bytes());
    }
    v.extend(name);
    v.push(0);
    v.resize(v.len().next_multiple_of(4), 0);
    v.extend(data);
    v.resize(v.len().next_multiple_of(4), 0);
    v
}

fn file(name: &str, data: &[u8]) -> Vec<u8> {
    entry(name.as_bytes(), 0o100_644, 1, data)
}

fn trailer() -> Vec<u8> {
    entry(b"TRAILER!!!", 0, 1, b"")
}

fn with(first: Vec<u8>) -> Vec<u8> {
    [first, trailer()].concat()
}

#[track_caller]
fn rejected(bytes: &[u8], e: CpioError) {
    assert_eq!(parse(bytes).unwrap_err(), e);
}

#[test]
fn reads_what_gnu_cpio_writes() {
    let a = parse(GNU).unwrap();
    let files: Vec<_> = a.files().map(|f| (f.name, f.data)).collect();
    let want: [(&str, &[u8]); 2] = [("init", b"hello"), ("services/echo", b"echo")];
    assert_eq!(files, want);
    assert_eq!(a.get("services/echo").unwrap().data, b"echo");
    assert!(a.get("echo").is_none() && a.get("TRAILER!!!").is_none());
}

#[test]
fn an_empty_archive_and_empty_files() {
    assert_eq!(parse(&trailer()).unwrap().files().count(), 0);
    let a = with([file("a", b""), file("b", b"x")].concat());
    let a = parse(&a).unwrap();
    assert_eq!(a.get("a").unwrap().data, b"");
    assert_eq!(a.get("b").unwrap().data, b"x");
}

#[test]
fn every_way_to_spoil_it() {
    use CpioError as E;
    let good = with(file("init", b"hello"));
    parse(&good).unwrap();
    // Cut off anywhere.
    for n in 0..good.len() {
        rejected(&good[..n], E::Truncated);
    }
    let changed = |at: usize, b: u8| {
        let mut v = good.clone();
        v[at] = b;
        v
    };
    // The checksum variant, and the old binary one.
    rejected(&changed(5, b'2'), E::BadMagic);
    rejected(&changed(0, 0xC7), E::BadMagic);
    rejected(&changed(6, b'g'), E::BadField);
    rejected(&changed(6, b'+'), E::BadField);
    rejected(&changed(109, b'1'), E::BadField);
    // The name's NUL, the padding after the name and after the data.
    rejected(&changed(114, b'x'), E::BadName);
    rejected(&changed(115, 1), E::BadPadding);
    rejected(&changed(121, 1), E::BadPadding);
    rejected(&[&good[..], &[0, 0, 7]].concat(), E::BadPadding);
    parse(&[&good[..], &[0; 400]].concat()).unwrap();
    // Sizes that reach past the end, up to the largest.
    for size in [b"00000100", b"ffffffff"] {
        let mut v = good.clone();
        v[54..62].copy_from_slice(size);
        rejected(&v, E::Truncated);
        v = good.clone();
        v[94..102].copy_from_slice(size);
        rejected(
            &v,
            if size[0] == b'0' {
                E::Truncated
            } else {
                E::BadName
            },
        );
    }

    let long = "n".repeat(MAX_NAME);
    parse(&with(file(&long, b""))).unwrap();
    rejected(&with(file(&(long + "n"), b"")), E::BadName);
    for name in [
        "", "/init", "a/", "a//b", ".", "..", "../init", "a/../b", "./init", "a b", "a\nb", "é",
    ] {
        rejected(&with(file(name, b"")), E::BadName);
    }
    parse(&with(file("a/..b/.c", b""))).unwrap();
    // A directory, a symbolic link, a device; two links.
    for mode in [0o040_755, 0o120_777, 0o020_600, 0o644] {
        rejected(&with(entry(b"a", mode, 1, b"")), E::BadType);
    }
    rejected(&with(entry(b"a", 0o100_644, 2, b"")), E::BadType);
    rejected(
        &with([file("a", b"1"), file("b", b""), file("a", b"2")].concat()),
        E::DuplicateName,
    );
    rejected(&entry(b"TRAILER!!!", 0, 1, b"data"), E::BadTrailer);
}

// Every name is compared with all before it, which takes Miri many minutes.
#[test]
#[cfg_attr(miri, ignore)]
fn takes_as_many_files_as_it_says() {
    let many = |n: usize| with((0..n).flat_map(|i| file(&i.to_string(), b"")).collect());
    parse(&many(MAX_FILES)).unwrap();
    rejected(&many(MAX_FILES + 1), CpioError::TooManyFiles);
}

#[test]
fn errors_have_codes_and_names() {
    for (i, e) in CpioError::ALL.into_iter().enumerate() {
        assert_eq!(e as usize, i + 1);
        assert_eq!(e.to_string(), format!("{e:?}"));
    }
}

#[test]
fn the_fuzz_target_holds_on_changed_archives() {
    let cases: u64 = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    let mut state = 0xC910_u64;
    let mut below = |n: usize| {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as usize % n
    };
    let seed = with([file("init", b"hello"), file("a/b", &[7; 300])].concat());
    for _ in 0..cases {
        let mut v = seed.clone();
        for _ in 0..1 + below(4) {
            let at = below(v.len());
            match below(4) {
                0 => v[at] ^= 1 << below(8),
                1 => v[at] = b"0123456789abcdef/.\0"[below(19)],
                2 => {
                    let from = below(v.len());
                    let n = below(120).min(v.len() - from).min(v.len() - at);
                    v.copy_within(from..from + n, at);
                }
                _ => v.truncate(at.max(1)),
            }
        }
        fuzz::run(&v);
    }
}
