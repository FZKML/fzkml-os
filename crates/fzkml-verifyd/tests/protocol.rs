//! The protocol of `verifyd` on the host, with memory that only records what
//! is done with it. That a client really loses the memory is for the boot test
//! (`tests/services/verify.services`).

use std::cell::RefCell;

use fzkml_runtime::abi::{Error, IpcBuffer, MSG_FLAG_CALL};
use fzkml_runtime::ipc::{Message, Transfer};
use fzkml_runtime::{Slot, abi};
use fzkml_verifyd::message::{Line, MAX_CODE, REFUSED, VERDICT};
use fzkml_verifyd::{
    Buffer, Buffers, Code, MAX_CLIENTS, MAX_SEEN, OPEN, Refusal, Reply, Request, Usage, VERIFY,
    Verdict,
};
use zerocopy::FromZeros;

thread_local! {
    /// What happened to the buffers, in order.
    static DONE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn note(what: String) {
    DONE.with_borrow_mut(|d| d.push(what));
}

fn done() -> Vec<String> {
    DONE.take()
}

struct Fake {
    index: usize,
    bytes: Vec<u8>,
    out: bool,
    fail: Option<&'static str>,
}

impl Buffer for Fake {
    fn lend(&mut self, message: &mut Message) -> Result<(), Error> {
        assert!(!self.out, "lent twice");
        self.out = true;
        note(format!("lend {}", self.index));
        if self.fail == Some("lend") {
            return Err(Error::QuotaExceeded);
        }
        message.attach(Slot(40), Transfer::Move).unwrap();
        Ok(())
    }
    fn is_out(&self) -> bool {
        self.out
    }
    fn take_back(&mut self) -> Result<&[u8], Error> {
        if self.fail == Some("take_back") {
            return Err(Error::InvalidState);
        }
        self.out = false;
        note(format!("take back {}", self.index));
        Ok(&self.bytes)
    }
}

fn make(index: usize) -> Result<Fake, Error> {
    note(format!("make {index}"));
    let bytes = (0..MAX_SEEN.next_multiple_of(4096)).map(|i| (i % 251) as u8 ^ index as u8);
    Ok(Fake {
        index,
        bytes: bytes.collect(),
        out: false,
        fail: None,
    })
}

fn from(badge: u64, m: &Message) -> Message {
    let mut b = IpcBuffer::new_zeroed();
    m.store(&mut b);
    b.badge = badge;
    b.flags = MSG_FLAG_CALL;
    Message::load(&b)
}

const YES: Verdict = Verdict {
    rejected: None,
    digest: [7; 32],
    usage: Usage {
        heap: 1,
        stack: 2,
        nanoseconds: 3,
    },
};

fn never(_: &[u8]) -> Option<Verdict> {
    panic!("nothing is to be checked")
}

fn ask(b: &mut Buffers<Fake>, badge: u64, r: Request) -> Reply {
    let m = b.answer(&from(badge, &r.write()), make, |e| {
        note(format!("check {}", e.len()));
        Some(YES)
    });
    Reply::read(&m).expect("a reply of the protocol")
}

#[test]
fn an_envelope_is_checked_only_after_its_buffer_is_taken_back() {
    let mut b = Buffers::new();
    assert_eq!(ask(&mut b, 1, Request::Open), Reply::Lent);
    assert_eq!(ask(&mut b, 1, Request::Verify(9)), Reply::Verdict(YES));
    assert_eq!(done(), ["make 0", "lend 0", "take back 0", "check 9"]);
    // It has to be asked for again, and is the same one.
    let again = ask(&mut b, 1, Request::Verify(9));
    assert_eq!(again, Reply::Refused(Refusal::NotOpen));
    assert_eq!(done(), [""; 0]);
    assert_eq!(ask(&mut b, 1, Request::Open), Reply::Lent);
    // Who asks twice gets it anew, and the old loan ends first.
    assert_eq!(ask(&mut b, 1, Request::Open), Reply::Lent);
    assert_eq!(done(), ["lend 0", "take back 0", "lend 0"]);
}

#[test]
fn each_client_has_its_own() {
    let mut b = Buffers::new();
    for badge in 1..=MAX_CLIENTS as u64 {
        assert_eq!(ask(&mut b, badge, Request::Open), Reply::Lent);
    }
    done();
    for badge in (1..=MAX_CLIENTS as u64).rev() {
        let i = (badge - 1) as usize;
        let m = b.answer(&from(badge, &Request::Verify(3).write()), make, |e| {
            let i = i as u8;
            assert_eq!(e, [i, 1 ^ i, 2 ^ i]);
            Some(YES)
        });
        assert_eq!(Reply::read(&m), Some(Reply::Verdict(YES)));
        assert_eq!(done(), [format!("take back {i}")]);
    }
    for badge in [0, MAX_CLIENTS as u64 + 1, u64::MAX] {
        for r in [Request::Open, Request::Verify(1)] {
            assert_eq!(ask(&mut b, badge, r), Reply::Refused(Refusal::NoClient));
        }
    }
    assert_eq!(done(), [""; 0]);
}

#[test]
fn what_is_no_request_changes_nothing() {
    let mut b = Buffers::new();
    ask(&mut b, 1, Request::Open);
    done();
    let mut with_cap = Request::Open.write();
    with_cap.attach(Slot(3), Transfer::Copy).unwrap();
    let mut verify_with_cap = Request::Verify(1).write();
    verify_with_cap.attach(Slot(3), Transfer::Copy).unwrap();
    let new = |label, words: &[u64]| Message::new(label, words).unwrap();
    for m in [
        new(0, &[]),
        new(3, &[]),
        new(u64::MAX, &[1]),
        new(OPEN, &[0]),
        new(VERIFY, &[]),
        new(VERIFY, &[1, 2]),
        new(VERIFY, &[MAX_SEEN as u64 + 1]),
        new(VERIFY, &[u64::MAX]),
        new(VERIFY, &[1; abi::MAX_WORDS]),
        with_cap,
        verify_with_cap,
    ] {
        assert_eq!(Request::read(&m), None, "{m:?}");
        let r = b.answer(&from(1, &m), make, never);
        assert_eq!(Reply::read(&r), Some(Reply::Refused(Refusal::BadRequest)));
    }
    assert_eq!(done(), [""; 0]);
    // The buffer is still lent.
    let last = ask(&mut b, 1, Request::Verify(MAX_SEEN));
    assert_eq!(last, Reply::Verdict(YES));
    assert_eq!(done(), ["take back 0", "check 65537"]);
}

#[test]
fn a_buffer_that_cannot_be_had_is_no_verdict() {
    let no = |r: &Message| assert_eq!(Reply::read(r), Some(Reply::Refused(Refusal::NoBuffer)));
    let open = from(1, &Request::Open.write());
    let verify = from(1, &Request::Verify(1).write());

    let mut b: Buffers<Fake> = Buffers::new();
    no(&b.answer(&open, |_| Err(Error::QuotaExceeded), never));
    // The next try may work.
    let r = b.answer(&open, make, never);
    assert_eq!(Reply::read(&r), Some(Reply::Lent));

    // Memory that could not be taken back is not read.
    let stuck = |i| {
        make(i).map(|f| Fake {
            fail: Some("take_back"),
            ..f
        })
    };
    let mut b = Buffers::new();
    b.answer(&open, stuck, never);
    no(&b.answer(&verify, make, never));
    no(&b.answer(&open, make, never));

    // Nor is it a verdict that a key is missing.
    let mut b = Buffers::new();
    b.answer(&open, make, never);
    let r = b.answer(&verify, make, |_| None);
    assert_eq!(Reply::read(&r), Some(Reply::Refused(Refusal::NoInputs)));

    // One that failed halfway counts as lent, and is taken back first.
    let broken = |i| {
        make(i).map(|f| Fake {
            fail: Some("lend"),
            ..f
        })
    };
    let mut b = Buffers::new();
    no(&b.answer(&open, broken, never));
    done();
    no(&b.answer(&open, make, never));
    assert_eq!(done(), ["take back 0", "lend 0"]);
}

#[test]
fn verdicts_travel_unchanged() {
    let longest = "a".repeat(MAX_CODE);
    for code in [None, Some("x"), Some("stale-parent"), Some(&longest[..])] {
        let v = Verdict {
            rejected: code.map(|c| Code::new(c).unwrap()),
            digest: core::array::from_fn(|i| i as u8 * 7),
            usage: Usage {
                heap: u64::MAX,
                stack: 1 << 40,
                nanoseconds: 5,
            },
        };
        assert_eq!(
            Reply::read(&Reply::Verdict(v).write()),
            Some(Reply::Verdict(v))
        );
        assert_eq!(v.rejected.as_ref().map(Code::as_str), code);
    }
    let longer = "a".repeat(MAX_CODE + 1);
    for text in ["", "A", "a b", "a\n", "é", "a_b", &longer] {
        assert_eq!(Code::new(text), None, "{text:?}");
    }
}

#[test]
fn a_reply_that_is_not_exactly_one_is_refused() {
    let good = Reply::Verdict(Verdict {
        rejected: Code::new("ab"),
        ..YES
    })
    .write();
    let words: [u64; 17] = good.words().try_into().unwrap();
    let with = |at: usize, value: u64| {
        let mut w = words;
        w[at] = value;
        Reply::read(&Message::new(VERDICT, &w).unwrap())
    };
    assert!(with(0, 0).is_some());
    // Accepted with a code, an unknown verdict, a length that is not the
    // code's, or bytes behind the code.
    for (at, value) in [
        (0, 1),
        (0, 2),
        (8, 0),
        (8, 1),
        (8, 3),
        (8, 65),
        (8, u64::MAX),
    ] {
        assert_eq!(with(at, value), None, "{at} {value}");
    }
    assert_eq!(with(16, 1), None);
    assert_eq!(with(9, u64::from_le_bytes(*b"aB\0\0\0\0\0\0")), None);
    let read = |label, w: &[u64]| Reply::read(&Message::new(label, w).unwrap());
    assert_eq!(read(VERDICT, &words[..16]), None);
    // `Lent` without the buffer.
    assert_eq!(Reply::read(&Reply::Lent.write()), None);
    for bad in [&[][..], &[0], &[7], &[1, 1]] {
        assert_eq!(read(REFUSED, bad), None, "{bad:?}");
    }
    assert_eq!(read(0, &[]), None);
}

#[test]
fn the_line_names_all_that_is_compared() {
    let mut verdict = YES;
    let line = |verdict: &Verdict| {
        Line {
            name: "v-1",
            verdict,
        }
        .to_string()
    };
    let digest = "07".repeat(32);
    assert_eq!(
        line(&verdict),
        format!("fzkml-verdict v-1 accepted - {digest}")
    );
    verdict.rejected = Code::new("wrong-round");
    let want = format!("fzkml-verdict v-1 rejected wrong-round {digest}");
    assert_eq!(line(&verdict), want);
}
