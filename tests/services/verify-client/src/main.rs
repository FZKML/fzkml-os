//! `verify-client` (KOS-315): asks `verify-stub` as it should, and as it should
//! not. In between, `verify-late` faults twice, which must not concern the
//! service. It exits with 0 if every answer is the expected one, else with the
//! number of what failed.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

extern crate alloc;

use alloc::vec::Vec;

use fzkml_runtime::abi::Error;
use fzkml_runtime::ipc::Message;
use fzkml_runtime::{Context, Slot, service};
use fzkml_verifyd::{
    Client, ClientError, MAX_ENVELOPE, MAX_SEEN, Refusal, Reply, Request, Usage, Verdict,
};

service!(main, heap = 256 << 10);

/// Two clients' capabilities, with badges 1 and 2.
const ONE: Slot = Slot(16);
const TWO: Slot = Slot(17);
/// One with a badge that is no client's.
const NOBODY: Slot = Slot(18);
/// Where `verify-late` says that it is about to fault.
const LATE: Slot = Slot(19);
/// A file, to read.
const FILE: Slot = Slot(20);
/// Where buffers go.
const EMPTY: Slot = Slot(24);
const RUNS: u64 = 2;
const SECOND: u64 = 1_000_000_000;
const MILLISECOND: u64 = 1_000_000;

fn main(mut cx: Context) -> u64 {
    match test(&mut cx) {
        Ok(()) => 0,
        Err(n) => n,
    }
}

fn test(cx: &mut Context) -> Result<(), u64> {
    let refused = |r| Err(ClientError::Refused(r));

    // What the manifest gives to read is the file, zeroes behind it, and
    // nothing to write to.
    let file = cx.memory.input(FILE).map_err(|_| 1u64)?;
    check(2, file.starts_with(b"fzkml-services 1\n"))?;
    check(3, file.len() % 4096 == 0 && file.last() == Some(&0))?;

    // Not as it should be.
    let mut one = Client::new(ONE, EMPTY, 10 * SECOND);
    let mut nobody = Client::new(NOBODY, EMPTY, 10 * SECOND);
    let early = one.check(&mut cx.ipc, 1);
    check(10, early == refused(Refusal::NotOpen))?;
    let stranger = nobody.verify(&mut cx.ipc, &mut cx.memory, b"x");
    check(11, stranger == refused(Refusal::NoClient))?;
    for (n, (label, words)) in [
        (0, &[][..]),
        (77, &[1, 2, 3]),
        (1, &[1]),
        (2, &[]),
        (2, &[MAX_SEEN as u64 + 1]),
        (2, &[u64::MAX]),
    ]
    .into_iter()
    .enumerate()
    {
        let bad = Message::new(label, words).map_err(|_| 12u64)?;
        check(20 + n as u64, call(cx, &bad) == Some(Refusal::BadRequest))?;
    }
    // A buffer nobody has room for.
    cx.ipc.offer(&[]).map_err(|_| 13u64)?;
    let open = Request::Open.write();
    check(14, call(cx, &open) == Some(Refusal::NoSlot))?;

    // As it should be: every length around a page's and the limit's.
    let long: Vec<u8> = (0..MAX_SEEN + 1000).map(|i| (i % 253) as u8).collect();
    for len in [
        0,
        1,
        4095,
        4096,
        4097,
        MAX_ENVELOPE - 1,
        MAX_ENVELOPE,
        MAX_SEEN,
        MAX_SEEN + 1000,
    ] {
        let v = one
            .verify(&mut cx.ipc, &mut cx.memory, &long[..len])
            .map_err(|_| 30u64)?;
        let code = (len > MAX_ENVELOPE).then_some("envelope-oversized");
        check(31, is(&v, code, &long[..len.min(MAX_SEEN)]))?;
        let Usage { stack, .. } = v.usage;
        check(32, stack > 0 && stack < 64 << 10)?;
    }
    let v = one.verify(&mut cx.ipc, &mut cx.memory, b"!no");
    check(33, v.is_ok_and(|v| is(&v, Some("stale-parent"), b"!no")))?;

    // Two at once, each with its own, and the last answer is not repeated.
    let mut two = Client::new(TWO, Slot(EMPTY.0 + 1), 10 * SECOND);
    for (n, c, text) in [(40, &mut one, b"first."), (41, &mut two, b"second")] {
        let b = c.open(&mut cx.ipc, &mut cx.memory).map_err(|_| n)?;
        check(n, b.write(0, text).is_ok())?;
    }
    for (n, c, text) in [(42, &mut one, b"first."), (43, &mut two, b"second")] {
        let v = c.check(&mut cx.ipc, text.len());
        check(n, v.is_ok_and(|v| is(&v, None, text)))?;
        check(n, c.check(&mut cx.ipc, 1) == refused(Refusal::NotOpen))?;
    }

    // `verify-late` does what faults, twice, and gets an answer before.
    for run in 0..RUNS {
        let mut left = 10_000;
        let m = loop {
            answered(cx, &mut one, 50)?;
            match cx.ipc.recv(LATE, MILLISECOND) {
                Ok(m) => break m,
                Err(Error::Timeout) if left > 0 => left -= 1,
                Err(_) => return Err(51 + run),
            }
        };
        check(53, m.words() == [1])?;
        cx.ipc.reply(&m).map_err(|_| 54u64)?;
    }
    // Long after, all is as before, and nothing has run out.
    for _ in 0..200 {
        answered(cx, &mut one, 60)?;
        answered(cx, &mut two, 61)?;
        let late = cx.ipc.recv(LATE, 2 * MILLISECOND);
        check(62, late.err() == Some(Error::Timeout))?;
    }
    Ok(())
}

fn answered(cx: &mut Context, c: &mut Client, n: u64) -> Result<(), u64> {
    let v = c.verify(&mut cx.ipc, &mut cx.memory, b"still there?");
    check(n, v.is_ok_and(|v| is(&v, None, b"still there?")))
}

fn check(n: u64, ok: bool) -> Result<(), u64> {
    if ok { Ok(()) } else { Err(n) }
}

/// Call through the first client's capability, and get refused.
fn call(cx: &mut Context, m: &Message) -> Option<Refusal> {
    match Reply::read(&cx.ipc.call(ONE, m, 10 * SECOND).ok()?)? {
        Reply::Refused(why) => Some(why),
        _ => None,
    }
}

/// Whether the service read exactly `bytes`, and said this of them.
fn is(v: &Verdict, code: Option<&str>, bytes: &[u8]) -> bool {
    v.rejected.as_ref().map(|c| c.as_str()) == code && v.digest == mix(bytes)
}

/// As `verify-stub` does.
fn mix(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, b) in bytes.iter().enumerate() {
        out[i % 32] = out[i % 32].rotate_left(3) ^ b;
    }
    out
}
