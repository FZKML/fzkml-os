//! `files-client` (KOS-407): opens files it may open and files it may not, and
//! gives a handle away. As its argument says, it is one of
//!
//! - `client`, which does most of it and exits with 0 if every answer is the
//!   expected one, else with the number of what failed;
//! - `other`, which holds nothing but the handles it is given;
//! - `again`, which opens as many files as it may and fails with all of them open.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

use fzkml_runtime::abi::{Right, TIMEOUT_NEVER};
use fzkml_runtime::ipc::{Message, Transfer};
use fzkml_runtime::sys::{self, Place};
use fzkml_runtime::{Context, Slot, service};
use fzkml_vfs::message::Bytes;
use fzkml_vfs::{ClientError, File, Files, MAX_OPEN, OPEN, Refusal, Reply, Request};

service!(main, heap = 256 << 10);

/// Where handles go.
const EMPTY: u32 = 24;
const SECONDS_10: u64 = 10_000_000_000;

fn main(mut cx: Context) -> u64 {
    let result = match cx.start.args() {
        b"client" => client(&mut cx),
        b"other" => other(&mut cx),
        b"again" => again(&mut cx),
        _ => Err(99),
    };
    result.err().unwrap_or(0)
}

/// All of `boot`, only `boot/etc/short`, and a badge that is no client's.
const ALL: Slot = Slot(16);
const SHORT: Slot = Slot(17);
const NOBODY: Slot = Slot(18);
/// To `other`.
const HANDOVER: Slot = Slot(19);
/// What is in `boot/etc/long`, from the manifest.
const EXPECTED: Slot = Slot(20);
/// From `again`.
const RUNS: Slot = Slot(21);

fn client(cx: &mut Context) -> Result<(), u64> {
    let refused = |why| ClientError::Refused(why);
    let expected = cx.memory.input(EXPECTED).map_err(|_| 1u64)?;
    let files = begin(cx, ALL, 2)?;
    let one = begin(cx, SHORT, 3)?;
    check(
        4,
        Files::begin(&mut cx.ipc, NOBODY, SECONDS_10).err() == Some(refused(Refusal::NoClient)),
    )?;

    // The whole file, in as many messages as it takes.
    let long = open(cx, &files, "boot/etc/long", 0, 10)?;
    let bytes = whole(cx, &long, 11)?;
    let (same, rest) = expected.split_at_checked(bytes.len()).ok_or(12u64)?;
    check(13, bytes.len() > 1000 && bytes == same)?;
    check(14, rest.iter().all(|&b| b == 0))?;

    // With the capability for one file: that one, by its one name.
    let short = open(cx, &one, "boot/etc/short", 1, 20)?;
    for (n, path, why) in [
        (21, "boot/etc/long", Refusal::NotGranted),
        (22, "boot/etc/none", Refusal::NotGranted),
        (23, "boot/etc", Refusal::NotGranted),
        (24, "boot/etc/short/x", Refusal::NotFound),
    ] {
        let e = one.open(&mut cx.ipc, path, Slot(EMPTY + 2)).err();
        check(n, e == Some(refused(why)))?;
    }
    // One that the client's side would not send.
    let around = Bytes::new(b"boot/etc/short/../long").ok_or(25u64)?;
    let around = Request::Open(around).write();
    check(
        25,
        ask(cx, SHORT, &around) == Some(Reply::Refused(Refusal::BadPath)),
    )?;
    // A handle opens nothing, and nobody can make one.
    let path = Request::Open(Bytes::new(b"boot/etc/long").ok_or(26u64)?).write();
    let handle = Slot(EMPTY + 1);
    check(
        26,
        ask(cx, handle, &path) == Some(Reply::Refused(Refusal::BadRequest)),
    )?;
    let to = Place::Own(Slot(EMPTY + 2));
    for from in [ALL, handle] {
        let made = sys::cap_mint_badge(from, to, Right::Send.bit(), 1 << 63);
        check(
            27,
            made.is_err() && sys::cap_copy(from, to, Right::Send.bit()).is_err(),
        )?;
    }

    // Handles that do not arrive are closed again.
    for _ in 0..2 * MAX_OPEN {
        cx.ipc.offer(&[]).map_err(|_| 30u64)?;
        check(
            31,
            ask(cx, ALL, &path) == Some(Reply::Refused(Refusal::NoSlot)),
        )?;
    }
    let mut more: Vec<File> = Vec::new();
    for i in 1..MAX_OPEN as u32 {
        more.push(open(cx, &files, "boot/etc/short", 1 + i, 32)?);
    }
    let last = Slot(EMPTY + 1 + MAX_OPEN as u32);
    let e = files.open(&mut cx.ipc, "boot/etc/short", last).err();
    check(33, e == Some(refused(Refusal::TooMany)))?;
    for f in more {
        f.close(&mut cx.ipc).map_err(|_| 34u64)?;
    }
    short.close(&mut cx.ipc).map_err(|_| 35u64)?;

    // `other` can read what it is given, for as long as it is open.
    let mut give = Message::new(1, &[long.len()]).map_err(|_| 40u64)?;
    give.attach(Slot(EMPTY), Transfer::Move)
        .map_err(|_| 40u64)?;
    let m = cx
        .ipc
        .call(HANDOVER, &give, SECONDS_10)
        .map_err(|_| 41u64)?;
    check(42, m.words() == [sum(&bytes)])?;
    begin(cx, ALL, 43)?;
    let closed = Message::new(2, &[]).map_err(|_| 44u64)?;
    let m = cx
        .ipc
        .call(HANDOVER, &closed, SECONDS_10)
        .map_err(|_| 45u64)?;
    check(46, m.words() == [1])?;

    // Every run of `again` could open all its files. The last one waits for an
    // answer, so that it does not end before this does.
    for run in 0..3 {
        let m = cx.ipc.recv(RUNS, SECONDS_10).map_err(|_| 50u64)?;
        check(51, m.words() == [MAX_OPEN as u64])?;
        if run < 2 {
            cx.ipc.reply(&m).map_err(|_| 52u64)?;
        }
    }
    Ok(())
}

fn other(cx: &mut Context) -> Result<(), u64> {
    const FROM: Slot = Slot(16);
    let handle = Slot(EMPTY);
    cx.ipc.offer(&[handle]).map_err(|_| 1u64)?;
    let m = cx.ipc.recv(FROM, TIMEOUT_NEVER).map_err(|_| 2u64)?;
    let &[len] = m.words() else { return Err(3) };
    let file = File::from_handle(handle, len, SECONDS_10);
    let bytes = whole(cx, &file, 4)?;
    let answer = Message::new(1, &[sum(&bytes)]).map_err(|_| 4u64)?;
    cx.ipc.reply(&answer).map_err(|_| 5u64)?;
    cx.ipc.recv(FROM, TIMEOUT_NEVER).map_err(|_| 6u64)?;
    let gone = file.read(&mut cx.ipc, 0, &mut [0; 8]);
    let gone = gone == Err(ClientError::Refused(Refusal::Closed));
    let m = Message::new(1, &[gone.into()]).map_err(|_| 7u64)?;
    cx.ipc.reply(&m).map_err(|_| 8u64)?;
    cx.ipc.recv(FROM, TIMEOUT_NEVER).map_err(|_| 9u64)?;
    Ok(())
}

fn again(cx: &mut Context) -> Result<(), u64> {
    const FILES: Slot = Slot(16);
    const TELL: Slot = Slot(17);
    let files = begin(cx, FILES, 1)?;
    let mut n = 0;
    while files
        .open(&mut cx.ipc, "boot/etc/short", Slot(EMPTY + n))
        .is_ok()
    {
        n += 1;
    }
    let m = Message::new(1, &[n.into()]).map_err(|_| 2u64)?;
    cx.ipc.call(TELL, &m, TIMEOUT_NEVER).map_err(|_| 3u64)?;
    Err(7)
}

fn begin(cx: &mut Context, endpoint: Slot, n: u64) -> Result<Files, u64> {
    Files::begin(&mut cx.ipc, endpoint, SECONDS_10).map_err(|_| n)
}

fn open(cx: &mut Context, files: &Files, path: &str, at: u32, n: u64) -> Result<File, u64> {
    files
        .open(&mut cx.ipc, path, Slot(EMPTY + at))
        .map_err(|_| n)
}

fn whole(cx: &mut Context, file: &File, n: u64) -> Result<Vec<u8>, u64> {
    let len = usize::try_from(file.len()).map_err(|_| n)?;
    // One more, to see that the file ends.
    let mut bytes = vec![0; len + 1];
    let read = file.read(&mut cx.ipc, 0, &mut bytes).map_err(|_| n)?;
    bytes.truncate(len);
    check(n, read == len).map(|()| bytes)
}

fn ask(cx: &mut Context, to: Slot, m: &Message) -> Option<Reply> {
    debug_assert!(m.label() == OPEN);
    Reply::read(&cx.ipc.call(to, m, SECONDS_10).ok()?)
}

fn sum(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |s: u64, &b| s.rotate_left(5) ^ u64::from(b))
}

fn check(n: u64, good: bool) -> Result<(), u64> {
    if good { Ok(()) } else { Err(n) }
}
