//! What has to hold for any bytes. Shared by the fuzz target and the tests.

use alloc::{borrow::ToOwned, string::String, vec::Vec};

use fzkml_abi::Right;
use fzkml_supervise::manifest::Source;

use crate::{HEADER, Judge, TRAILER, field, read};

/// Accepts every signature, so that the fuzzer gets past it.
struct Anyone;

impl Judge for Anyone {
    fn accepts(&self, _: &[u8; 32], _: &[u8; 32], _: &[u8; 64]) -> bool {
        true
    }
}

/// Read `data` as it is, and again with the manifest's length made to fit. Without
/// the second, whatever adds or removes a byte in the manifest gets no further than
/// the lengths. Returns whether one of the two was accepted.
pub fn run(data: &[u8]) -> bool {
    if check(data) {
        return true;
    }
    if data.len() < HEADER + TRAILER {
        return false;
    }
    let body = (data.len() - HEADER - TRAILER) as u64;
    let contents = u64::from_le_bytes(field(data, 16));
    body.checked_sub(contents).is_some_and(|length| {
        let mut data = data.to_vec();
        data[8..12].copy_from_slice(&(length as u32).to_le_bytes());
        check(&data)
    })
}

/// If `data` is accepted, every file is there, and nothing in it is what no package
/// gets.
fn check(data: &[u8]) -> bool {
    let Ok(p) = read(data, 1 << 20, &Anyone) else {
        return false;
    };
    assert!(data.len() > HEADER + TRAILER && p.version > 0);
    assert!(p.services.main.is_none());
    for s in &p.services.services {
        assert!(p.contents.get(s.file).is_some());
        for g in &s.grants {
            match g.source {
                Source::Log => assert_eq!(g.rights, Right::Write.bit()),
                Source::Object(i) if p.uses.contains(&p.services.objects[i].name) => {
                    assert_eq!((g.rights, g.badge), (Right::Send.bit(), 0));
                }
                _ => {}
            }
        }
    }
    true
}

/// Words that mean something in a manifest.
const WORDS: [&str; 16] = [
    "verifyd", "inner", "table", "log", "send", "receive", "grant", "read", "write", "16", "17",
    "badge", "7", "uses", "watch", "0",
];

/// `data` with one word of its manifest replaced, or one line twice. Changing single
/// bytes hardly ever makes one word into another.
#[must_use]
pub fn change(data: &[u8], seed: u32) -> Option<Vec<u8>> {
    let header = data.first_chunk::<HEADER>()?;
    let length = u32::from_le_bytes(field(header, 8)) as usize;
    let (text, rest) = data[HEADER..].split_at_checked(length)?;
    let mut lines: Vec<&str> = core::str::from_utf8(text).ok()?.lines().collect();
    if lines.is_empty() {
        return None;
    }
    let mut state = u64::from(seed) + 1;
    let mut below = |n: usize| {
        state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
        (state >> 33) as usize % n
    };
    let at = below(lines.len());
    let mut line: String = lines[at].to_owned();
    if below(4) == 0 {
        lines.insert(below(lines.len()), &line);
    } else {
        let mut words: Vec<&str> = lines[at].split(' ').collect();
        let which = below(words.len());
        words[which] = WORDS[below(WORDS.len())];
        line = words.join(" ");
        lines[at] = &line;
    }
    let mut text = lines.join("\n");
    text.push('\n');
    let mut out = header.to_vec();
    out[8..12].copy_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    out.extend_from_slice(rest);
    Some(out)
}
