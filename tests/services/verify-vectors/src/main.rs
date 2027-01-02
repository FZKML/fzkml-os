//! `verify-vectors` (KOS-316): hands every file of an archive to `verifyd`, in
//! order, and logs one line for each verdict, by which it is compared with the
//! hosted verifier's, and one for what it took. It exits with 0 if every file
//! got a verdict, whichever it was.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

use fzkml_runtime::{Context, Slot, service};
use fzkml_verifyd::message::Line;
use fzkml_verifyd::{Client, Usage};

service!(main, heap = 4 << 10);

const VERIFYD: Slot = Slot(16);
const VECTORS: Slot = Slot(17);
const EMPTY: Slot = Slot(24);
const MINUTE: u64 = 60_000_000_000;

fn main(mut cx: Context) -> u64 {
    let Ok(bytes) = cx.memory.input(VECTORS) else {
        return 2;
    };
    let Ok(vectors) = fzkml_cpio::parse(bytes) else {
        return 3;
    };
    let mut verifyd = Client::new(VERIFYD, EMPTY, MINUTE);
    for f in vectors.files() {
        let name = f.name;
        let verdict = match verifyd.verify(&mut cx.ipc, &mut cx.memory, f.data) {
            Ok(v) => v,
            Err(e) => {
                cx.log.record(format_args!("no verdict: {name} {e:?}"));
                return 4;
            }
        };
        let line = Line {
            name,
            verdict: &verdict,
        };
        cx.log.record(format_args!("{line}"));
        let Usage {
            heap,
            stack,
            nanoseconds,
        } = verdict.usage;
        cx.log.record(format_args!(
            "fzkml-usage {name} heap={heap} stack={stack} ns={nanoseconds}"
        ));
    }
    0
}
