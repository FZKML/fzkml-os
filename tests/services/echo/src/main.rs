//! `echo` (KOS-309): answers every call with the same label and words, until
//! its endpoint goes.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

use fzkml_runtime::abi::{ObjectType, TIMEOUT_NEVER};
use fzkml_runtime::{Context, service};

service!(main, heap = 64 << 10);

fn main(mut cx: Context) -> u64 {
    let Some(ep) = cx.start.find(ObjectType::Endpoint, 0) else {
        return 1;
    };
    cx.log.record(format_args!("echo: ready"));
    let mut next = cx.ipc.recv(ep, TIMEOUT_NEVER);
    while let Ok(m) = next {
        next = if m.wants_reply() {
            // The words fit: they came in a message.
            cx.ipc.reply_recv(&m, ep, TIMEOUT_NEVER)
        } else {
            cx.ipc.recv(ep, TIMEOUT_NEVER)
        };
    }
    2
}
