//! `crash` (KOS-310): has `echo` answer it, tells `witness` that it is about
//! to fault, and overflows its stack.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

use core::hint::black_box;

use fzkml_runtime::ipc::Message;
use fzkml_runtime::{Context, Slot, service};

service!(main, heap = 4 << 10);

const ECHO: Slot = Slot(16);
const WITNESS: Slot = Slot(17);
const SECONDS_10: u64 = 10_000_000_000;

fn main(mut cx: Context) -> u64 {
    let Ok(m) = Message::new(1, &[0xC4A5]) else {
        return 1;
    };
    for ep in [ECHO, WITNESS] {
        if cx.ipc.call(ep, &m, SECONDS_10).is_err() {
            return 2;
        }
    }
    deeper(1)
}

/// Uses the stack until there is none.
#[inline(never)]
fn deeper(n: u64) -> u64 {
    let frame = black_box([n; 32]);
    if n == u64::MAX {
        return 0;
    }
    deeper(n + 1).wrapping_add(frame[(n % 32) as usize])
}
