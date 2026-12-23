//! `witness` (KOS-310): sees `crash` come three times, which is what the test
//! manifest allows it, and not a fourth time. All the while `echo` has to
//! answer. It exits with 0x310 if so, else with the number of what failed.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

use fzkml_runtime::abi::Error;
use fzkml_runtime::ipc::Message;
use fzkml_runtime::{Context, Slot, service};

service!(main, heap = 4 << 10);

const ECHO: Slot = Slot(16);
const CRASHES: Slot = Slot(17);
/// The badge the manifest gives `crash`.
const CRASH: u64 = 9;
const RUNS: u64 = 3;
const SECOND: u64 = 1_000_000_000;
const MILLISECOND: u64 = 1_000_000;

fn main(mut cx: Context) -> u64 {
    let mut calls = 0;
    for run in 1..=RUNS {
        // Between two crashes, `echo` answers.
        let m = loop {
            if !answered(&mut cx, &mut calls) {
                return 10 * run;
            }
            match cx.ipc.recv(CRASHES, MILLISECOND) {
                Ok(m) => break m,
                Err(Error::Timeout) if calls < 10_000 => {}
                Err(_) => return 10 * run + 1,
            }
        };
        if m.badge() != CRASH || cx.ipc.reply(&m).is_err() {
            return 10 * run + 2;
        }
    }
    // Half a second is far longer than a restart takes.
    for _ in 0..100 {
        if !answered(&mut cx, &mut calls) {
            return 40;
        }
        if cx.ipc.recv(CRASHES, 5 * MILLISECOND).err() != Some(Error::Timeout) {
            return 41;
        }
    }
    0x310
}

/// Whether `echo` sends the number of this call back.
fn answered(cx: &mut Context, calls: &mut u64) -> bool {
    *calls += 1;
    let Ok(m) = Message::new(2, &[*calls]) else {
        return false;
    };
    let answer = cx.ipc.call(ECHO, &m, SECOND);
    answer.is_ok_and(|a| a.label() == 2 && a.words() == [*calls])
}
