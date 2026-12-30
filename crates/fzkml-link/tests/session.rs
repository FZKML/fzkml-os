//! A session over a stream that somebody in between changes.
//!
//! The cipher here is a stand-in: it adds a counter and a key to every byte and ends with
//! a checksum over both. It notices what a real one notices, and hides nothing.

use fzkml_link::{
    LinkError, MAX_BYTES, MAX_MESSAGE, MAX_PIECE, MAX_RECORD, Open, Receiver, Seal, Sender, TAG,
    fuzz,
};

#[derive(Clone, Debug)]
struct StandIn {
    key: u64,
    count: u64,
}

impl StandIn {
    fn new(key: u64) -> StandIn {
        StandIn { key, count: 0 }
    }
    fn tag(&mut self, data: &[u8]) -> [u8; TAG] {
        let mut h = 0xCBF2_9CE4_8422_2325_u128 ^ u128::from(self.key) << 64;
        h ^= u128::from(self.count);
        for b in data {
            h = (h ^ u128::from(*b)).wrapping_mul(0x0100_0000_01B3_0000_0000_0000_013B);
            h ^= h >> 61;
        }
        self.count += 1;
        h.to_le_bytes()
    }
}

impl Seal for StandIn {
    fn seal(&mut self, buffer: &mut Vec<u8>) -> Option<()> {
        let tag = self.tag(buffer);
        buffer.extend(tag);
        Some(())
    }
}

impl Open for StandIn {
    fn open(&mut self, buffer: &mut Vec<u8>) -> Option<()> {
        let at = buffer.len().checked_sub(TAG)?;
        let tag = self.tag(&buffer[..at]);
        let good = buffer[at..] == tag;
        buffer.truncate(at);
        good.then_some(())
    }
}

fn sender() -> Sender<StandIn> {
    Sender::new(StandIn::new(5)).unwrap()
}

/// The records of `messages`, each on its own, and the last that closes.
fn records(messages: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut s = sender();
    let mut stream = Vec::new();
    let mut write = |b: &[u8]| {
        stream.extend_from_slice(b);
        true
    };
    for m in messages {
        s.send(m, &mut write).unwrap();
    }
    s.close(&mut write).unwrap();
    assert_eq!(s.send(b"x", &mut write), Err(LinkError::Ended));
    assert_eq!(s.close(&mut write), Err(LinkError::Ended));
    let mut out = Vec::new();
    let mut rest = &stream[..];
    while !rest.is_empty() {
        let n = 2 + usize::from(u16::from_be_bytes([rest[0], rest[1]]));
        out.push(rest[..n].to_vec());
        rest = &rest[n..];
    }
    out
}

fn receive_with(cipher: StandIn, mut stream: &[u8]) -> (Vec<Vec<u8>>, Result<(), LinkError>) {
    let mut r = Receiver::new(cipher).unwrap();
    let mut out = Vec::new();
    loop {
        match r.receive(&mut stream) {
            Ok(Some(m)) => out.push(m.to_vec()),
            Ok(None) => return (out, r.end()),
            Err(e) => return (out, Err(e)),
        }
    }
}

fn receive(stream: &[u8]) -> (Vec<Vec<u8>>, Result<(), LinkError>) {
    receive_with(StandIn::new(5), stream)
}

#[test]
fn messages_arrive_as_they_were_sent() {
    let large: Vec<u8> = (0..MAX_MESSAGE).map(|i| i as u8).collect();
    let messages = [
        &b"a"[..],
        &large[..MAX_PIECE],
        &large[..=MAX_PIECE],
        &large,
        b"end",
    ];
    let sent = records(&messages);
    let sizes: Vec<_> = sent.iter().map(Vec::len).collect();
    let full = 2 + MAX_RECORD;
    // One upstream frame of the largest size takes two records.
    assert_eq!(
        sizes,
        [
            20,
            full,
            full,
            20,
            full,
            19 + MAX_MESSAGE - MAX_PIECE,
            22,
            19
        ]
    );
    let (got, end) = receive(&sent.concat());
    assert_eq!(got, messages);
    assert_eq!(end, Ok(()));

    let mut s = sender();
    let mut nothing = |_: &[u8]| panic!("written");
    assert_eq!(s.send(&[], &mut nothing), Err(LinkError::Empty));
    assert_eq!(
        s.send(&[0; MAX_MESSAGE + 1], &mut nothing),
        Err(LinkError::TooLong)
    );
    // Neither of the two ended it.
    assert_eq!(s.send(b"x", |_| true), Ok(()));
}

#[test]
fn whatever_is_changed_ends_the_session_there() {
    let messages: [&[u8]; 4] = [b"first", b"second", b"third", b"fourth"];
    let sent = records(&messages);
    let check = |stream: &[Vec<u8>], good: usize, want: LinkError, what: &str| {
        let (got, end) = receive(&stream.concat());
        assert_eq!(got, messages[..good], "{what}");
        assert_eq!(end, Err(want), "{what}");
    };
    for i in 0..4 {
        let mut repeated = sent.clone();
        repeated.insert(i + 1, sent[i].clone());
        check(&repeated, i + 1, LinkError::Cipher, "repeated");
        let mut missing = sent.clone();
        missing.remove(i);
        check(&missing, i, LinkError::Cipher, "missing");
        let mut swapped = sent.clone();
        swapped.swap(i, i + 1);
        check(&swapped, i, LinkError::Cipher, "swapped");
        check(&sent[..=i], i + 1, LinkError::CutOff, "not closed");
    }
    let mut after = sent.clone();
    after.push(sent[0].clone());
    check(&after, 4, LinkError::CutOff, "after the end");

    // Any bit of any byte, and a stop at any byte.
    let whole = sent.concat();
    let starts: Vec<_> = sent.iter().map(Vec::len).collect();
    let record_of = |at: usize| {
        let mut sum = 0;
        starts
            .iter()
            .take_while(|&&n| (sum += n, sum <= at).1)
            .count()
    };
    for at in 0..whole.len() {
        let (got, end) = receive(&whole[..at]);
        assert_eq!(got, messages[..record_of(at).min(4)], "cut at {at}");
        assert_eq!(end, Err(LinkError::CutOff), "cut at {at}");
        for bit in 0..8 {
            let mut bad = whole.clone();
            bad[at] ^= 1 << bit;
            let (got, end) = receive(&bad);
            assert_eq!(got, messages[..record_of(at)], "{bit} at {at}");
            assert!(end.is_err(), "{bit} at {at}");
        }
    }
    // Records of an earlier session with another key.
    let (got, end) = receive_with(StandIn::new(6), &whole);
    assert_eq!((got.len(), end), (0, Err(LinkError::Cipher)));
}

/// A record whose plain text is `plain`, as a node with the key could send it.
fn made(cipher: &mut StandIn, plain: &[u8]) -> Vec<u8> {
    let mut b = plain.to_vec();
    cipher.seal(&mut b).unwrap();
    [&(b.len() as u16).to_be_bytes()[..], &b].concat()
}

#[test]
fn a_node_with_the_key_can_still_be_wrong() {
    use LinkError::{Empty, Kind, Short, TooLong};
    let full = [&[0][..], &[7; MAX_PIECE]].concat();
    let rest = |n: usize| [&[1][..], &vec![7; n]].concat();
    let left = MAX_MESSAGE - MAX_PIECE;
    let cases: &[(&[&[u8]], LinkError)] = &[
        (&[&[3, 1]], Kind),
        (&[&[255]], Kind),
        // Closing with something in it, or in the middle of a message.
        (&[&[2, 0]], Kind),
        (&[&[0, 1], &[2]], Kind),
        (&[&[0]], Empty),
        (&[&[1]], Empty),
        (&[&[0, 1], &[1]], Empty),
        (&[&full, &rest(left + 1)], TooLong),
        (&[&full, &full], TooLong),
    ];
    for (plain, want) in cases {
        let mut cipher = StandIn::new(5);
        let stream: Vec<u8> = plain.iter().flat_map(|p| made(&mut cipher, p)).collect();
        assert_eq!(receive(&stream), (vec![], Err(*want)));
    }
    let mut cipher = StandIn::new(5);
    let stream = [&full[..], &rest(left), &[2]].map(|p| made(&mut cipher, p));
    let (got, end) = receive(&stream.concat());
    assert_eq!((got[0].len(), end), (MAX_MESSAGE, Ok(())));
    for length in 0..=TAG as u8 {
        assert_eq!(receive(&[0, length]), (vec![], Err(Short)));
    }
}

/// Even less than the stand-in, for a gigabyte.
struct Zeros;

impl Seal for Zeros {
    fn seal(&mut self, buffer: &mut Vec<u8>) -> Option<()> {
        buffer.extend([0; TAG]);
        Some(())
    }
}

impl Open for Zeros {
    fn open(&mut self, buffer: &mut Vec<u8>) -> Option<()> {
        buffer.truncate(buffer.len() - TAG);
        Some(())
    }
}

#[test]
fn a_session_is_used_up_before_the_other_side_minds() {
    let mut s = Sender::new(Zeros).unwrap();
    let mut r = Receiver::new(Zeros).unwrap();
    let message = vec![1; MAX_MESSAGE];
    let mut sent = 0;
    let mut stream = Vec::new();
    let used = loop {
        stream.clear();
        let result = s.send(&message, |b| {
            stream.extend_from_slice(b);
            true
        });
        if result.is_err() {
            break result;
        }
        sent += stream.len() as u64;
        let mut rest = &stream[..];
        while !rest.is_empty() {
            r.receive(&mut rest).unwrap();
        }
    };
    assert_eq!(used, Err(LinkError::Used));
    assert!(stream.is_empty() && MAX_BYTES - sent < 2 * MAX_MESSAGE as u64);
    s.close(|b| {
        stream.extend_from_slice(b);
        true
    })
    .unwrap();
    assert_eq!(r.receive(&mut &stream[..]), Ok(None));
    assert_eq!(r.end(), Ok(()));
}

#[test]
fn a_write_that_fails_ends_the_session() {
    for good in 0..4 {
        let mut s = sender();
        let mut left = good;
        let r = s.send(&[1; MAX_MESSAGE], |_| {
            left -= 1;
            left >= 0
        });
        assert_eq!(r, Err(LinkError::CutOff));
        assert_eq!(s.send(b"x", |_| true), Err(LinkError::Ended));
    }
}

#[test]
fn how_the_network_cuts_the_stream_does_not_matter() {
    let cases: u32 = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000);
    let mut state = 0x505_u64;
    let mut below = |n: usize| {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as usize % n
    };
    for _ in 0..cases {
        let mut data = vec![below(256) as u8];
        for _ in 0..below(6) {
            // Mostly right: a length, a kind, some bytes and a tag.
            let n = below(30);
            let length = 1 + n + TAG - usize::from(below(20) == 0);
            data.extend((length as u16).to_be_bytes());
            data.push(below(3) as u8 + u8::from(below(20) == 0));
            data.extend(vec![9; n + TAG]);
        }
        fuzz::run(&data);
    }
}
