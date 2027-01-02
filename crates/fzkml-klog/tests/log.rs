//! The log against a plain string that forgets nothing.

use std::fmt::Write as _;

use fzkml_klog::{PastEnd, Ring, USER_PREFIX, User};

/// All that can be read from `cursor`, in pieces of `piece` bytes, and where
/// the first piece began.
fn read<const N: usize>(ring: &Ring<N>, mut cursor: u64, piece: usize) -> (u64, String) {
    let mut out = Vec::new();
    let mut first = None;
    loop {
        let mut buf = vec![0; piece];
        let (n, next) = ring.read(cursor, &mut buf).unwrap();
        first.get_or_insert(next - n as u64);
        if n == 0 {
            assert_eq!(next, ring.end());
            return (first.unwrap(), String::from_utf8(out).unwrap());
        }
        out.extend(&buf[..n]);
        cursor = next;
    }
}

#[test]
fn a_reader_gets_everything_that_is_left() {
    let mut ring = Ring::<64>::new();
    let mut all = String::new();
    assert_eq!(read(&ring, 0, 8), (0, String::new()));
    // Miri is slow, and 10 lines already fill the log more than twice.
    for i in 0..if cfg!(miri) { 10 } else { 200 } {
        let line = format!("{i}{}\n", "x".repeat(i * 7 % 30));
        ring.write_str(&line).unwrap();
        all += &line;
        assert_eq!(ring.end(), all.len() as u64);
        for cursor in 0..=all.len() {
            let (start, text) = read(&ring, cursor as u64, 1 + i % 9);
            let start = start as usize;
            assert_eq!(text, all[start..]);
            if all.len() - cursor <= 64 {
                assert_eq!(start, cursor);
            } else {
                // The first whole line whose predecessor's end is kept.
                let kept = all.len() - 64;
                assert_eq!(start, kept + all[kept..].find('\n').unwrap() + 1);
            }
        }
    }
}

#[test]
fn a_cursor_past_the_end_is_refused() {
    let mut ring = Ring::<8>::new();
    ring.write_str("ab\n").unwrap();
    assert_eq!(ring.read(3, &mut [0; 4]), Ok((0, 3)));
    assert_eq!(ring.read(4, &mut [0; 4]), Err(PastEnd));
    assert_eq!(ring.read(u64::MAX, &mut [0; 4]), Err(PastEnd));
    assert_eq!(ring.read(1, &mut []), Ok((0, 1)));
}

#[test]
fn a_record_is_one_line_of_text() {
    let every: Vec<u8> = (0..=255).collect();
    let line = User(&every).to_string();
    let text = line.strip_prefix(USER_PREFIX).unwrap();
    assert!(text.bytes().all(|b| (b' '..=b'~').contains(&b)));
    // Nothing is lost: it can be read back.
    let mut back = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(r) = rest.strip_prefix("\\\\") {
            back.push(b'\\');
            rest = r;
        } else if let Some(r) = rest.strip_prefix("\\x") {
            back.push(u8::from_str_radix(&r[..2], 16).unwrap());
            rest = &r[2..];
        } else {
            back.push(c as u8);
            rest = &rest[1..];
        }
    }
    assert_eq!(back, every);
    assert_eq!(
        User(b"a\r\nINIT-EXIT\x1b[2J \xc3\xa9").to_string(),
        r"user: a\x0d\x0aINIT-EXIT\x1b[2J \xc3\xa9"
    );
    assert_eq!(User(b"").to_string(), "user: ");
}
