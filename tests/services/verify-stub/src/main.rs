//! `verify-stub` (KOS-315): `verifyd` with a stub for a verifier, so that the
//! protocol and the memory can be tested without one. **It verifies nothing.**
//! Its "digest" mixes every byte of the envelope, by which `verify-client`
//! sees that the service read exactly what it wrote.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

use fzkml_runtime::{Context, Slot, service};
use fzkml_verifyd::{Code, MAX_ENVELOPE, Usage, Verdict, serve};

service!(main, heap = 4 << 10);

const ENDPOINT: Slot = Slot(16);
/// The first of the empty slots.
const BUFFERS: Slot = Slot(17);

fn main(mut cx: Context) -> u64 {
    let stack = cx.stack();
    let why = serve(&mut cx.ipc, &mut cx.memory, ENDPOINT, BUFFERS, |envelope| {
        Some(Verdict {
            rejected: match envelope {
                e if e.len() > MAX_ENVELOPE => Code::new("envelope-oversized"),
                [b'!', ..] => Code::new("stale-parent"),
                _ => None,
            },
            digest: mix(envelope),
            usage: Usage {
                heap: 0,
                stack: stack.peak() as u64,
                nanoseconds: 0,
            },
        })
    });
    cx.log.record(format_args!("verify-stub: {why:?}"));
    1
}

fn mix(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, b) in bytes.iter().enumerate() {
        out[i % 32] = out[i % 32].rotate_left(3) ^ b;
    }
    out
}
