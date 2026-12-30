//! The rules on the host. That handles are capabilities, and that a client gets
//! no other, is for the boot test (`tests/services/files.services`).

use fzkml_runtime::Slot;
use fzkml_runtime::abi::{IpcBuffer, MSG_FLAG_CALL};
use fzkml_runtime::ipc::{Message, Transfer};
use fzkml_vfs::fs::Unreadable;
use fzkml_vfs::message::{Bytes, DATA, OPENED, REFUSED};
use fzkml_vfs::server::Answer;
use fzkml_vfs::{
    BEGIN, CLOSE, FileSystem, Grants, GrantsError, MAX_CLIENTS, MAX_HANDLES, MAX_OPEN, MAX_READ,
    Mount, Node, OPEN, Path, READ, Refusal, Reply, Request, Server,
};
use zerocopy::FromZeros;

/// Files with these names, each with its name again and again in it. One cannot
/// be read, and one not even be looked for.
struct Fake(&'static [(&'static str, u64)]);

fn byte(name: &str, at: u64) -> u8 {
    name.as_bytes()[at as usize % name.len()] ^ (at / 256) as u8
}

impl FileSystem for Fake {
    fn find(&self, path: Path<'_>) -> Result<Option<Node>, Unreadable> {
        if path.as_str() == "broken" {
            return Err(Unreadable);
        }
        let i = self.0.iter().position(|f| f.0 == path.as_str());
        Ok(i.map(|i| Node {
            id: i as u64,
            len: self.0[i].1,
        }))
    }
    fn read(&self, file: Node, offset: u64, into: &mut [u8]) -> Result<(), Unreadable> {
        let (name, len) = self.0[file.id as usize];
        assert!(!into.is_empty() && offset + into.len() as u64 <= len);
        if name == "rotten" {
            return Err(Unreadable);
        }
        for (i, b) in into.iter_mut().enumerate() {
            *b = byte(name, offset + i as u64);
        }
        Ok(())
    }
}

const BOOT: Fake = Fake(&[
    ("etc/a", 1300),
    ("etc/ab", 5),
    ("etc/deep/er", 0),
    ("models/m", MAX_READ as u64),
    ("rotten", 9),
]);
const DATA_DISK: Fake = Fake(&[("a", 3)]);
const GRANTS: &[u8] = b"fzkml-files 1\n# all of it\nclient 1 boot\nclient 1 data\n\nclient 2 boot/etc/a\nclient 2 boot/models\nclient 2 boot/none\nclient 3 other\0\0";

fn with(test: impl FnOnce(&mut Server<'_>)) {
    let mounts = [
        Mount {
            at: Path::new(b"boot").unwrap(),
            fs: &BOOT,
        },
        Mount {
            at: Path::new(b"data").unwrap(),
            fs: &DATA_DISK,
        },
    ];
    test(&mut Server::new(
        &mounts,
        Grants::parse(GRANTS).unwrap(),
        1000,
    ));
}

/// The message as the kernel would deliver it.
fn from(badge: u64, m: &Message) -> Message {
    let mut b = IpcBuffer::new_zeroed();
    m.store(&mut b);
    b.badge = badge;
    b.flags = MSG_FLAG_CALL;
    Message::load(&b)
}

fn ask(s: &mut Server<'_>, badge: u64, r: &Request) -> Result<Answer, Refusal> {
    let a = s.answer(&from(badge, &r.write()));
    // It arrives as it was sent.
    assert_eq!(Reply::read(&a.reply.write()), Some(a.reply));
    match a.reply {
        Reply::Refused(why) => {
            assert_eq!(a.handle, None);
            Err(why)
        }
        _ => Ok(a),
    }
}

fn open(s: &mut Server<'_>, client: u64, path: &str) -> Result<(u64, u64), Refusal> {
    let r = Request::Open(Bytes::new(path.as_bytes()).unwrap());
    ask(s, client, &r).map(|a| match (a.reply, a.handle) {
        (Reply::Opened(len), Some(badge)) => (badge, len),
        other => panic!("{other:?}"),
    })
}

fn read(s: &mut Server<'_>, handle: u64, offset: u64, len: usize) -> Result<Vec<u8>, Refusal> {
    ask(s, handle, &Request::Read { offset, len }).map(|a| match a.reply {
        Reply::Data(b) => b.as_ref().to_vec(),
        other => panic!("{other:?}"),
    })
}

#[test]
fn a_client_opens_what_it_was_granted_and_nothing_else() {
    with(|s| {
        for path in ["boot/etc/a", "boot/etc/ab", "boot/etc/deep/er", "data/a"] {
            assert!(open(s, 1, path).is_ok(), "{path}");
        }
        assert_eq!(open(s, 2, "boot/etc/a").unwrap().1, 1300);
        assert!(open(s, 2, "boot/models/m").is_ok());
        // Not what merely starts the same, and nothing about whether it exists.
        for path in ["boot/etc/ab", "boot/etc/none", "data/a", "boot", "x"] {
            assert_eq!(open(s, 2, path), Err(Refusal::NotGranted), "{path}");
        }
        for path in ["boot/none", "boot/models", "boot/models/n", "boot/etc/a/b"] {
            assert_eq!(open(s, 2, path), Err(Refusal::NotFound), "{path}");
        }
        assert_eq!(open(s, 1, "boot"), Err(Refusal::NotFound));
        // A grant for what no filesystem has.
        assert_eq!(open(s, 3, "other/x"), Err(Refusal::NotFound));
        assert_eq!(open(s, 4, "boot/etc/a"), Err(Refusal::NotGranted));
        for nobody in [0, MAX_CLIENTS as u64 + 1, 1 << 62] {
            assert_eq!(open(s, nobody, "boot/etc/a"), Err(Refusal::NoClient));
        }
        // The one that says no such file is there has said nothing of the other.
        assert_eq!(open(s, 1, "boot/broken"), Err(Refusal::Unreadable));
    });
}

#[test]
fn there_is_one_way_to_write_a_path() {
    let long = "a/".repeat(127) + "a";
    for good in ["a", "etc/a", ".a", "a..", "...", &long] {
        assert!(Path::new(good.as_bytes()).is_some(), "{good}");
    }
    let too_long = "a".repeat(256);
    for bad in [
        "", "/", "/etc/a", "etc/", "etc//a", ".", "..", "etc/../a", "etc/./a", "a/..", "a b",
        "a\0", "a\n", "a\\b", "é", &too_long,
    ] {
        assert!(Path::new(bad.as_bytes()).is_none(), "{bad:?}");
        with(|s| assert_eq!(open(s, 1, bad), Err(Refusal::BadPath), "{bad:?}"));
    }
    assert!(Path::new(b"\xff").is_none());
    let etc = Path::new(b"etc").unwrap();
    let below = |p: &'static str| Path::new(p.as_bytes()).unwrap().below(etc);
    assert_eq!(below("etc"), Some(""));
    assert_eq!(below("etc/a/b"), Some("a/b"));
    assert_eq!(
        (below("etcetera"), below("et"), below("a/etc")),
        (None, None, None)
    );
}

#[test]
fn reads_end_where_the_file_does() {
    with(|s| {
        let (h, len) = open(s, 1, "boot/etc/a").unwrap();
        let whole: Vec<u8> = (0..len).map(|i| byte("etc/a", i)).collect();
        for offset in [0, 1, 500, 796, 797, 1299, 1300, 1301, u64::MAX] {
            for want in [0, 1, 7, 8, 9, MAX_READ - 1, MAX_READ] {
                let from = offset.min(len) as usize;
                let expected = &whole[from..(from + want).min(whole.len())];
                assert_eq!(
                    read(s, h, offset, want).unwrap(),
                    expected,
                    "{offset} {want}"
                );
            }
        }
        let (empty, _) = open(s, 1, "boot/etc/deep/er").unwrap();
        assert_eq!(read(s, empty, 0, 8), Ok(vec![]));
        let (rotten, _) = open(s, 1, "boot/rotten").unwrap();
        assert_eq!(read(s, rotten, 0, 8), Err(Refusal::Unreadable));
        // The two mounts have files of the same number.
        let (other, _) = open(s, 1, "data/a").unwrap();
        assert_eq!(read(s, other, 0, 8), Ok(b"aaa".to_vec()));
    });
}

#[test]
fn a_handle_is_good_for_its_file_until_it_is_closed() {
    with(|s| {
        let (one, _) = open(s, 1, "boot/etc/a").unwrap();
        let (two, _) = open(s, 2, "boot/etc/a").unwrap();
        assert_ne!(one, two);
        // It opens nothing, and a client's own capability reads nothing.
        let open_again = Request::open(Path::new(b"boot/etc/a").unwrap());
        assert_eq!(ask(s, one, &open_again), Err(Refusal::BadRequest));
        assert_eq!(ask(s, one, &Request::Begin), Err(Refusal::BadRequest));
        assert_eq!(ask(s, 1, &Request::Close), Err(Refusal::BadRequest));
        assert_eq!(read(s, 1, 0, 1), Err(Refusal::BadRequest));

        assert_eq!(ask(s, one, &Request::Close).unwrap().reply, Reply::Done);
        assert_eq!(read(s, one, 0, 1), Err(Refusal::Closed));
        assert_eq!(ask(s, one, &Request::Close), Err(Refusal::Closed));
        // Its place is taken again, its badge is not.
        let (three, _) = open(s, 1, "data/a").unwrap();
        assert_ne!(one, three);
        assert_eq!(read(s, one, 0, 1), Err(Refusal::Closed));

        // A new run of the first client.
        assert_eq!(ask(s, 1, &Request::Begin).unwrap().reply, Reply::Done);
        assert_eq!(read(s, three, 0, 1), Err(Refusal::Closed));
        assert_eq!(read(s, two, 0, 1).unwrap().len(), 1);
        // One that did not arrive.
        s.undo(two);
        assert_eq!(read(s, two, 0, 1), Err(Refusal::Closed));
    });
    // A new run of the service: no old handle is one of its own.
    let mut old = 0;
    with(|s| old = open(s, 1, "boot/etc/a").unwrap().0);
    let grants = Grants::parse(GRANTS).unwrap();
    let mounts = [Mount {
        at: Path::new(b"boot").unwrap(),
        fs: &BOOT,
    }];
    let mut later = Server::new(&mounts, grants, 1001);
    let (new, _) = open(&mut later, 2, "boot/etc/a").unwrap();
    assert!(new != old && read(&mut later, old, 0, 1) == Err(Refusal::Closed));
    // When all badges are used up, nothing opens, rather than one twice.
    let mut last = Server::new(&mounts, grants, (1 << 63) - 1);
    assert_eq!(open(&mut last, 1, "boot/etc/a").unwrap().0, u64::MAX);
    assert_eq!(open(&mut last, 1, "boot/etc/a"), Err(Refusal::Full));
}

#[test]
fn nobody_can_use_up_the_handles_of_others() {
    with(|s| {
        for _ in 0..MAX_OPEN {
            open(s, 1, "data/a").unwrap();
        }
        assert_eq!(open(s, 1, "data/a"), Err(Refusal::TooMany));
        assert!(open(s, 2, "boot/etc/a").is_ok());
    });
    let all = (1..=MAX_CLIENTS).fold("fzkml-files 1".to_string(), |t, c| {
        t + &format!("\nclient {c} data")
    });
    let mounts = [Mount {
        at: Path::new(b"data").unwrap(),
        fs: &DATA_DISK,
    }];
    let mut s = Server::new(&mounts, Grants::parse(all.as_bytes()).unwrap(), 0);
    for i in 0..MAX_HANDLES {
        open(&mut s, (i / MAX_OPEN) as u64 + 1, "data/a").unwrap();
    }
    let next = (MAX_HANDLES / MAX_OPEN) as u64 + 1;
    assert_eq!(open(&mut s, next, "data/a"), Err(Refusal::Full));
    ask(&mut s, 1, &Request::Begin).unwrap();
    assert!(open(&mut s, next, "data/a").is_ok());
}

#[test]
fn only_the_protocol_is_understood() {
    let m = |label, words: &[u64]| Message::new(label, words).unwrap();
    for bad in [
        m(0, &[]),
        m(9, &[]),
        m(BEGIN, &[1]),
        m(CLOSE, &[1]),
        m(OPEN, &[]),
        m(OPEN, &[8]),
        m(OPEN, &[8, 0, 0]),
        m(OPEN, &[1, 0x6161]),
        m(OPEN, &[MAX_READ as u64 + 1]),
        m(OPEN, &[u64::MAX, 0]),
        m(READ, &[0]),
        m(READ, &[0, MAX_READ as u64 + 1]),
        m(READ, &[0, u64::MAX]),
        m(READ, &[0, 1, 2]),
    ] {
        assert_eq!(Request::read(&bad), None, "{bad:?}");
        with(|s| {
            let a = s.answer(&from(1, &bad));
            assert_eq!(a.reply, Reply::Refused(Refusal::BadRequest));
        });
    }
    let mut with_cap = Request::Begin.write();
    with_cap.attach(Slot(9), Transfer::Move).unwrap();
    assert_eq!(Request::read(&with_cap), None);
    for why in Refusal::ALL {
        let r = Reply::Refused(why);
        assert_eq!(Reply::read(&r.write()), Some(r));
    }
    for bad in [
        m(REFUSED, &[0]),
        m(REFUSED, &[11]),
        m(OPENED, &[]),
        m(DATA, &[]),
    ] {
        assert_eq!(Reply::read(&bad), None, "{bad:?}");
    }
}

#[test]
fn a_list_of_grants_is_exact() {
    let line = |t: &str| Grants::parse(t.as_bytes()).map(|_| ()).map_err(|e| e.0);
    assert_eq!(line("fzkml-files 1"), Ok(()));
    for (bad, n) in [
        ("", 1),
        ("fzkml-files 2", 1),
        ("\nfzkml-files 1", 1),
        ("fzkml-files 1\nclient 1", 2),
        ("fzkml-files 1\nclient 1 boot\nclient 0 boot", 3),
        ("fzkml-files 1\nclient 01 boot", 2),
        ("fzkml-files 1\nclient +1 boot", 2),
        ("fzkml-files 1\nclient 17 boot", 2),
        ("fzkml-files 1\nclient 1  boot", 2),
        ("fzkml-files 1\nclient 1 boot ", 2),
        ("fzkml-files 1\nclient 1 /boot", 2),
        ("fzkml-files 1\nclient 1 boot/", 2),
        ("fzkml-files 1\nclient 1 boot/..", 2),
        ("fzkml-files 1\n client 1 boot", 2),
        ("fzkml-files 1\nclient 1 boot\r\n\0x", 2),
    ] {
        assert_eq!(line(bad), Err(n), "{bad:?}");
    }
    assert_eq!(Grants::parse(b"\xff").err(), Some(GrantsError(1)));
    let many = |n| "fzkml-files 1".to_string() + &"\nclient 1 a".repeat(n);
    assert_eq!(line(&many(64)), Ok(()));
    assert_eq!(line(&many(65)), Err(66));
}

#[test]
fn whatever_is_sent_only_open_files_are_read() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    };
    let paths = [
        "boot/etc/a",
        "boot/etc/ab",
        "boot/models/m",
        "data/a",
        "boot",
    ];
    let allowed = [&paths[..4], &["boot/etc/a", "boot/models/m"][..]];
    let (mut opened, mut data) = (0, 0);
    with(|s| {
        // Badge, client and path of every handle ever given, and if it is open.
        let mut all: Vec<(u64, u64, &str, bool)> = Vec::new();
        for _ in 0..if cfg!(miri) { 200 } else { 100_000 } {
            let i = next(all.len() as u64 + 4) as usize;
            let badge = match all.get(i) {
                Some(h) => h.0 + u64::from(next(50) == 0),
                None => next(4),
            };
            let path = paths[next(5) as usize];
            let m = match next(20) {
                0 => Request::Begin.write(),
                1..=8 => Request::open(Path::new(path.as_bytes()).unwrap()).write(),
                9..=14 => Message::new(READ, &[next(1400), next(600)]).unwrap(),
                15 | 16 => Request::Close.write(),
                _ => {
                    let words: Vec<u64> = (0..next(6)).map(|_| next(70)).collect();
                    Message::new(next(6), &words).unwrap()
                }
            };
            let open = all.iter().position(|h| h.0 == badge && h.3);
            let answer = s.answer(&from(badge, &m));
            match answer.reply {
                Reply::Opened(_) => {
                    let new = answer.handle.unwrap();
                    assert!(allowed[badge as usize - 1].contains(&path));
                    assert!(new >> 63 == 1 && all.iter().all(|h| h.0 != new));
                    all.push((new, badge, path, true));
                    let of_client = all.iter().filter(|h| h.1 == badge && h.3).count();
                    assert!(of_client <= MAX_OPEN);
                    opened += 1;
                }
                Reply::Data(bytes) => {
                    let path = all[open.unwrap()].2;
                    let name = path.split_once('/').unwrap().1;
                    for (i, b) in (m.words()[0]..).zip(bytes.as_ref()) {
                        assert_eq!(*b, byte(name, i));
                    }
                    data += 1;
                }
                Reply::Done => match open {
                    Some(i) => all[i].3 = false,
                    None => all
                        .iter_mut()
                        .filter(|h| h.1 == badge)
                        .for_each(|h| h.3 = false),
                },
                Reply::Refused(Refusal::Closed) => assert!(open.is_none() && badge >> 63 == 1),
                Reply::Refused(_) => {}
            }
            if all.len() > 40 {
                all.retain(|h| h.3);
            }
        }
    });
    assert!(
        cfg!(miri) || opened > 1000 && data > 1000,
        "{opened} {data}"
    );
}
