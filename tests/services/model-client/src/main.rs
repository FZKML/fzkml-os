//! `model-client` (KOS-605): runs a model through `model-runtime` and compares the
//! outputs with those of the Python reference. It exits with 0 if every answer is
//! the expected one, else with the number of what failed.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

extern crate alloc;

use alloc::vec::Vec;

use fzkml_models::{ClientError, MAX_VALUES, Model, Refusal, Reply};
use fzkml_runtime::ipc::Message;
use fzkml_runtime::{Context, Slot, service};

service!(main, heap = 64 << 10);

/// To the model.
const MODEL: Slot = Slot(16);
/// The same file, but the list allows less memory, fewer steps, another digest, no
/// time.
const LITTLE_MEMORY: Slot = Slot(17);
const FEW_STEPS: Slot = Slot(18);
const OTHER_DIGEST: Slot = Slot(19);
const NO_TIME: Slot = Slot(20);
/// A number that is no model's.
const NOBODY: Slot = Slot(21);
/// `glyphs-v0.txt`: a line for each input, with what the reference computed.
const CASES: Slot = Slot(22);

const SECONDS_10: u64 = 10_000_000_000;
/// Runs that are stopped. If each left its memory behind, the service's heap would be
/// used up several times.
const STOPPED: u32 = 3000;

fn main(mut cx: Context) -> u64 {
    run(&mut cx).err().unwrap_or(0)
}

fn run(cx: &mut Context) -> Result<(), u64> {
    let refused = |why| Some(ClientError::Refused(why));
    let cases = cx.memory.input(CASES).map_err(|_| 1u64)?;
    let cases = core::str::from_utf8(cases).map_err(|_| 2u64)?;
    let cases = cases.trim_end_matches('\0');
    let model = Model::new(MODEL, SECONDS_10);
    let about = model.about(&mut cx.ipc).map_err(|_| 3u64)?;
    check(4, (about.inputs, about.outputs) == (64, 10))?;
    check(5, (about.min, about.max) == (0, 16))?;
    let compared = compare(cx, &model, cases, 6)?;
    check(7, compared == 32)?;

    for (n, slot) in [(10, LITTLE_MEMORY), (11, FEW_STEPS), (12, OTHER_DIGEST)] {
        let e = Model::new(slot, SECONDS_10).run(&mut cx.ipc, &[0; 64]);
        check(n, e.err() == refused(Refusal::Unusable))?;
    }
    let nobody = Model::new(NOBODY, SECONDS_10).about(&mut cx.ipc);
    check(13, nobody.err() == refused(Refusal::NoModel))?;
    for (n, input, why) in [
        (14, &[0; 63][..], Refusal::InputLength),
        (15, &[0; 65], Refusal::InputLength),
        (16, &[17; 64], Refusal::InputRange),
        (17, &[-1; 64], Refusal::InputRange),
        (18, &[0; MAX_VALUES], Refusal::InputLength),
    ] {
        let e = model.run(&mut cx.ipc, input).err();
        check(n, e == refused(why))?;
    }
    // One that the client's side would not send.
    let odd = Message::new(2, &[64, 0]).map_err(|_| 19u64)?;
    let answer = cx.ipc.call(MODEL, &odd, SECONDS_10).map_err(|_| 19u64)?;
    let bad = Some(Reply::Refused(Refusal::BadRequest));
    check(19, Reply::read(&answer) == bad)?;

    let slow = Model::new(NO_TIME, SECONDS_10);
    for _ in 0..STOPPED {
        let e = slow.run(&mut cx.ipc, &[1; 64]).err();
        check(20, e == refused(Refusal::TimeLimit))?;
    }
    check(21, compare(cx, &model, cases, 22)? == 32)
}

/// Run every case, and say how many there were.
fn compare(cx: &mut Context, model: &Model, cases: &str, n: u64) -> Result<u32, u64> {
    let mut count = 0;
    for line in cases.lines() {
        let (input, expected) = line.split_once('|').ok_or(n)?;
        let output = model.run(&mut cx.ipc, &numbers(input).ok_or(n)?);
        let output = output.map_err(|_| n)?;
        check(n, output.as_ref() == numbers(expected).ok_or(n)?)?;
        count += 1;
    }
    Ok(count)
}

fn numbers(text: &str) -> Option<Vec<i32>> {
    text.split(' ').map(|v| v.parse().ok()).collect()
}

fn check(n: u64, good: bool) -> Result<(), u64> {
    if good { Ok(()) } else { Err(n) }
}
