//! `hello` (KOS-309): has `echo` answer it, asks for more memory than its heap
//! holds, and has `echo` answer again. With the argument `oom` it then
//! allocates in a way that cannot report failure, which ends it.
#![no_std]
#![no_main]

extern crate alloc;
#[cfg(not(target_os = "none"))]
extern crate std;

use alloc::boxed::Box;
use alloc::vec::Vec;

use fzkml_runtime::abi::ObjectType;
use fzkml_runtime::ipc::Message;
use fzkml_runtime::{Context, Slot, service};

const HEAP: usize = 256 << 10;
const SECOND: u64 = 1_000_000_000;

service!(main, heap = HEAP);

fn main(mut cx: Context) -> u64 {
    let Some(ep) = cx.start.find(ObjectType::Endpoint, 0) else {
        return 1;
    };
    if !answered(&mut cx, ep, "hello from another process") {
        return 2;
    }
    // Fill the heap in pieces, until it refuses one.
    let mut held: Vec<Box<[u8]>> = Vec::new();
    let refused = loop {
        let mut piece = Vec::new();
        if held.try_reserve(1).is_err() || piece.try_reserve_exact(8 << 10).is_err() {
            break true;
        }
        piece.resize(8 << 10, held.len() as u8);
        held.push(piece.into_boxed_slice());
        if held.len() * (8 << 10) > HEAP {
            break false;
        }
    };
    if !refused || held.len() < 16 {
        return 3;
    }
    // Nothing overlaps.
    if !held
        .iter()
        .enumerate()
        .all(|(i, p)| p.iter().all(|&b| b == i as u8))
    {
        return 4;
    }
    if !answered(&mut cx, ep, "still here") {
        return 5;
    }
    let pieces = held.len();
    drop(held);
    // All of it is free again.
    if Vec::<u8>::new().try_reserve_exact(HEAP / 2).is_err() {
        return 6;
    }
    if cx.start.args() == b"oom" {
        let v: Vec<u8> = Vec::with_capacity(2 * HEAP);
        return v.capacity() as u64;
    }
    0x4F4B_0000 | pieces as u64
}

/// Whether `echo` sends `text` back.
fn answered(cx: &mut Context, ep: Slot, text: &str) -> bool {
    let words: Vec<u64> = text.bytes().map(u64::from).collect();
    let Ok(m) = Message::new(7, &words) else {
        return false;
    };
    let answer = cx.ipc.call(ep, &m, SECOND);
    answer.is_ok_and(|a| a.label() == 7 && a.words() == words && !a.wants_reply())
}
