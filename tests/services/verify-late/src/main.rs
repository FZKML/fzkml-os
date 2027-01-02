//! `verify-late` (KOS-315): hands an envelope in, gets its verdict, and then
//! writes to it again, which must fault this process and nobody else. When it
//! dies it holds a second buffer, which its next run must not miss.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

use fzkml_runtime::ipc::Message;
use fzkml_runtime::{Context, Slot, service};
use fzkml_verifyd::{Client, ClientError};

service!(main, heap = 4 << 10);

const VERIFY: Slot = Slot(16);
const CLIENT: Slot = Slot(17);
const EMPTY: Slot = Slot(24);
const SECONDS_10: u64 = 10_000_000_000;

fn main(mut cx: Context) -> u64 {
    match run(&mut cx) {
        // It should not have got here.
        Ok(()) => 1,
        Err(_) => 2,
    }
}

fn run(cx: &mut Context) -> Result<(), ClientError> {
    let mut c = Client::new(VERIFY, EMPTY, SECONDS_10);
    c.open(&mut cx.ipc, &mut cx.memory)?;
    let mut again = Client::new(VERIFY, Slot(EMPTY.0 + 1), SECONDS_10);
    let buffer = c.open(&mut cx.ipc, &mut cx.memory)?;
    let _ = buffer.write(0, b"an envelope");

    // The same badge, so this takes the first buffer away.
    let other = again.open(&mut cx.ipc, &mut cx.memory)?;
    let _ = other.write(0, b"an envelope");
    let good = again.check(&mut cx.ipc, 11)?.rejected.is_none();
    again.open(&mut cx.ipc, &mut cx.memory)?;

    if let Ok(m) = Message::new(1, &[good.into()]) {
        cx.ipc.call(CLIENT, &m, SECONDS_10)?;
    }
    if let Some(mut gone) = c.into_buffer() {
        let _ = gone.write(0, b"another one");
    }
    Ok(())
}
