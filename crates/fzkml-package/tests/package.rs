//! The reader and the decision, against a package a Python script wrote and against
//! that package with one thing changed.

use std::cell::RefCell;

use fzkml_abi::ObjectType;
use fzkml_package::{
    Approved, HEADER, Installed, Judge, Offered, PackageError, Refused, TRAILER, decide, fuzz, read,
};
use sha2::{Digest, Sha256};

const SMALL: &[u8] = include_bytes!("corpus/small.fzpkg");
const LIMIT: usize = 1 << 16;

/// Knows one key and one signature, and remembers what it was asked.
#[derive(Default)]
struct Known(RefCell<Vec<[u8; 32]>>);

impl Judge for Known {
    fn accepts(&self, key_id: &[u8; 32], digest: &[u8; 32], signature: &[u8; 64]) -> bool {
        self.0.borrow_mut().push(*digest);
        *key_id == [1; 32] && *signature == [2; 64]
    }
}

fn parts() -> (String, Vec<u8>) {
    let length = u32::from_le_bytes(SMALL[8..12].try_into().unwrap()) as usize;
    let (text, rest) = SMALL[HEADER..].split_at(length);
    let contents = rest[..rest.len() - TRAILER].to_vec();
    (String::from_utf8(text.to_vec()).unwrap(), contents)
}

fn file(text: &str, contents: &[u8]) -> Vec<u8> {
    let mut out = b"FZPKG001".to_vec();
    out.extend((text.len() as u32).to_le_bytes());
    out.extend([0; 4]);
    out.extend((contents.len() as u64).to_le_bytes());
    out.extend([text.as_bytes(), contents, &[1; 32], &[2; 64]].concat());
    out
}

fn check(file: &[u8]) -> Result<(), PackageError> {
    read(file, LIMIT, &Known::default()).map(|_| ())
}

/// The package with `old` in its manifest replaced.
fn with(old: &str, new: &str) -> Vec<u8> {
    let (text, contents) = parts();
    assert_eq!(text.matches(old).count(), 1, "{old}");
    file(&text.replace(old, new), &contents)
}

#[test]
fn a_package_of_the_python_writer() {
    let judge = Known::default();
    let p = read(SMALL, SMALL.len(), &judge).unwrap();
    assert_eq!((p.name, p.version, p.key_id), ("receipt-watch", 3, [1; 32]));
    assert_eq!(
        (&p.needs[..], &p.uses[..]),
        (&[("verify-tools", 2)][..], &["verifyd"][..])
    );
    let names: Vec<_> = p.services.services.iter().map(|s| s.name).collect();
    assert_eq!(names, ["watch", "helper"]);
    assert_eq!(p.contents.get("etc/table").unwrap().data, b"0123456789");
    let digest: [u8; 32] = Sha256::digest(parts().0).into();
    assert_eq!(p.digest, digest);
    assert_eq!(judge.0.take(), [digest]);
}

#[test]
fn nothing_is_read_before_it_is_signed() {
    use PackageError as E;
    struct Nobody;
    impl Judge for Nobody {
        fn accepts(&self, _: &[u8; 32], _: &[u8; 32], _: &[u8; 64]) -> bool {
            false
        }
    }
    let nonsense = file("nonsense", b"nonsense");
    for f in [SMALL, &nonsense] {
        assert_eq!(read(f, LIMIT, &Nobody).err(), Some(E::Signature));
    }
    // The contents are named by what is signed.
    let (text, mut contents) = parts();
    contents[200] ^= 1;
    assert_eq!(check(&file(&text, &contents)), Err(E::Contents));
    // And every byte of the manifest is signed.
    let judge = Known::default();
    let _ = read(&with("version 3", "version 4"), LIMIT, &judge);
    let _ = read(SMALL, LIMIT, &judge);
    let asked = judge.0.take();
    assert_ne!(asked[0], asked[1]);
}

#[test]
fn sizes_are_exact() {
    use PackageError as E;
    assert_eq!(
        read(SMALL, SMALL.len() - 1, &Known::default()).err(),
        Some(E::TooLarge)
    );
    for n in [
        0,
        HEADER,
        HEADER + TRAILER - 1,
        HEADER + TRAILER,
        SMALL.len() - 1,
    ] {
        assert_eq!(check(&SMALL[..n]), Err(E::Size), "{n}");
    }
    assert_eq!(check(&[SMALL, &[0]].concat()), Err(E::Size));
    #[rustfmt::skip]
    let cases = [
        (0, 0, E::Magic), (7, b'2', E::Magic), (12, 1, E::Magic), (15, 1, E::Magic),
        (8, 0, E::Size), (10, 1, E::Size), (11, 0xFF, E::Size), (16, 1, E::Size), (23, 0xFF, E::Size),
    ];
    for (at, byte, want) in cases {
        let mut v = SMALL.to_vec();
        v[at] = byte;
        assert_eq!(check(&v), Err(want), "{at}");
    }
    let long = format!("{}{}", parts().0, "#\n".repeat(40_000));
    let long = file(&long, b"");
    let r = read(&long, 1 << 20, &Known::default());
    assert_eq!(r.err(), Some(E::Size));
}

#[test]
fn the_manifest_has_exactly_its_lines() {
    use PackageError::{Arch, Line};
    let contents = parts().0.lines().nth(5).unwrap().to_owned();
    let upper = contents.to_uppercase().replace("CONTENTS", "contents");
    let cases = [
        ("fzkml-package 1", "fzkml-package 2", Line(1)),
        ("name receipt-watch", "name Receipt", Line(2)),
        ("name receipt-watch", "name ", Line(2)),
        ("name receipt-watch", "names receipt-watch", Line(2)),
        ("name receipt-watch\n", "", Line(2)),
        ("version 3", "version 0", Line(3)),
        ("version 3", "version 03", Line(3)),
        ("version 3", "version +3", Line(3)),
        ("version 3", "version 18446744073709551616", Line(3)),
        ("version 3", "version 3\r", Line(3)),
        ("arch x86_64", "arch aarch64", Arch),
        ("arch x86_64", "arch X86", Line(4)),
        ("verify-tools 2", "verify-tools", Line(5)),
        ("verify-tools 2", "verify-tools 0", Line(5)),
        ("verify-tools 2", "receipt-watch 2", Line(5)),
        (
            "verify-tools 2",
            "verify-tools 2\nneeds verify-tools 2",
            Line(6),
        ),
        ("verify-tools 2", "verify-tools 2\nneeds a 1", Line(6)),
        (contents.as_str(), &contents[..contents.len() - 1], Line(6)),
        (contents.as_str(), &upper, Line(6)),
        (contents.as_str(), "", Line(6)),
        ("uses verifyd", "uses verifyd\nuses verifyd", Line(8)),
        ("uses verifyd", "uses verifyd\n\nuses z", Line(8)),
        ("uses verifyd", "use verifyd", Line(7)),
    ];
    for (old, new, want) in cases {
        assert_eq!(check(&with(old, new)), Err(want), "{new:?}");
    }
    let (_, contents) = parts();
    assert_eq!(check(&file("", &contents)), Err(Line(1)));
    // 32 lines are allowed, 33 are not.
    for (n, want) in [(31, None), (32, Some(Line(37)))] {
        let more: String = (0..n).map(|i| format!("needs a{i:02} 1\n")).collect();
        let r = check(&with("needs verify", &format!("{more}needs verify")));
        assert_eq!(r.err(), want);
    }
}

#[test]
fn some_things_no_package_gets() {
    use PackageError as E;
    let cases = [
        // Answering in the place of verifyd, or handing its endpoint on.
        ("16 verifyd send", "16 verifyd receive", E::Forbidden),
        ("16 verifyd send", "16 verifyd send receive", E::Forbidden),
        ("16 verifyd send", "16 verifyd send grant", E::Forbidden),
        // Calling it as somebody else.
        ("16 verifyd send", "16 verifyd send badge 1", E::Forbidden),
        ("log write", "log read", E::Forbidden),
        ("log write", "log read write", E::Forbidden),
        (
            "grant 17 table read\n",
            "grant 17 table read\nmain helper\n",
            E::Forbidden,
        ),
        ("uses verifyd", "uses table\nuses verifyd", E::Forbidden),
        // Said, but not so.
        ("uses verifyd", "uses netd\nuses verifyd", E::Unused),
        ("grant 16 verifyd send\n", "", E::Unused),
        ("file bin/watch", "file bin/other", E::Missing),
        (
            "region table etc/table",
            "region table etc/other",
            E::Missing,
        ),
    ];
    for (old, new, want) in cases {
        assert_eq!(check(&with(old, new)), Err(want), "{new:?}");
    }
    let r = check(&with(
        "slots 32\nrestart never",
        "slots many\nrestart never",
    ));
    assert!(matches!(r, Err(E::Services(e)) if e.line == 17), "{r:?}");
    // Its own endpoint, on the other hand, is its own business.
    assert_eq!(
        check(&with("inner send badge 7", "inner send grant")),
        Ok(())
    );
    // The digest is right, but it is no archive.
    let (text, _) = parts();
    let line = text.lines().nth(5).unwrap().to_owned();
    let hex: String = Sha256::digest(b"x")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let bad = file(&text.replace(&line, &format!("contents {hex}")), b"x");
    assert!(matches!(check(&bad), Err(E::Archive(_))));
}

#[test]
fn what_may_be_installed() {
    let judge = Known::default();
    let p = read(SMALL, LIMIT, &judge).unwrap();
    let tools = Installed {
        name: "verify-tools",
        version: 2,
        key_id: [9; 32],
    };
    let old = Installed {
        name: "receipt-watch",
        version: 2,
        key_id: [1; 32],
    };
    let offered = [Offered {
        name: "verifyd",
        kind: ObjectType::Endpoint,
    }];
    let all = Approved {
        uses: &["verifyd"],
        memory: 3 << 19,
    };
    let taken = ["init", "verifyd"];
    let good = |there: &[Installed<'_>]| decide(&p, there, &taken, &offered, &all);
    assert_eq!(good(&[tools]), Ok(()));
    assert_eq!(good(&[old, tools]), Ok(()));

    // The name belongs to its first key.
    let other = Installed {
        key_id: [3; 32],
        ..old
    };
    assert_eq!(good(&[tools, other]), Err(Refused::Key));
    for version in [3, 4] {
        let same = Installed { version, ..old };
        assert_eq!(good(&[tools, same]), Err(Refused::Version));
    }
    let needs = Err(Refused::Needs("verify-tools", 2));
    assert_eq!(good(&[]), needs);
    assert_eq!(
        good(&[Installed {
            version: 1,
            ..tools
        }]),
        needs
    );

    let there = [tools];
    let notification = [Offered {
        kind: ObjectType::Notification,
        ..offered[0]
    }];
    for offer in [&[][..], &notification] {
        let r = decide(&p, &there, &taken, offer, &all);
        assert_eq!(r, Err(Refused::NotOffered("verifyd")));
    }
    // Nothing is approved unless somebody approved it.
    let r = decide(&p, &there, &taken, &offered, &Approved::default());
    assert_eq!(r, Err(Refused::NotApproved("verifyd")));
    let less = Approved {
        memory: all.memory - 1,
        ..all
    };
    let r = decide(&p, &there, &taken, &offered, &less);
    assert_eq!(r, Err(Refused::Memory(3 << 19)));
    let r = decide(&p, &there, &["helper"], &offered, &all);
    assert_eq!(r, Err(Refused::Service("helper")));
}

#[test]
fn the_fuzz_target_holds_on_changed_files() {
    let cases: u32 = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    fuzz::run(SMALL);
    let mut accepted = 0;
    for seed in 0..cases {
        let v = fuzz::change(SMALL, seed).unwrap();
        fuzz::run(&v);
        accepted += u32::from(check(&v).is_ok());
    }
    assert!((cases / 100..cases / 2).contains(&accepted), "{accepted}");
}
