//! `verifyd` (KOS-315): checks contribution envelopes for its clients, against the
//! profile, the round and the keys in the archive the manifest gives it. It holds
//! no secret and remembers nothing: whoever uses a verdict must also refuse an
//! expired credential and a serial that was used before.
#![no_std]
#![no_main]
extern crate alloc;
#[cfg(not(target_os = "none"))]
extern crate std;

use alloc::vec::Vec;
use fzkml_cpio::Archive;
use fzkml_runtime::{Context, Slot, service};
use fzkml_verifier::{ContractError, KeySource, verify_envelope};
use fzkml_verifyd::{Code, Usage, Verdict, serve};
use sha2::{Digest, Sha256};

service!(main, heap = 4 << 20);

const ENDPOINT: Slot = Slot(16);
const INPUTS: Slot = Slot(17);
const BUFFERS: Slot = Slot(18);

struct Keys<'a>(&'a Archive<'a>);
impl KeySource for Keys<'_> {
    fn registry(&self) -> fzkml_verifier::Result<Vec<u8>> {
        self.key_file("registry.json")
    }
    fn key_file(&self, name: &str) -> fzkml_verifier::Result<Vec<u8>> {
        // Names come from the registry. No entry of the archive has `..`.
        let path = alloc::format!("keys/{name}");
        let file = self.0.get(&path).ok_or(ContractError("key-file-io"))?;
        Ok(file.data.to_vec())
    }
}

fn main(mut cx: Context) -> u64 {
    let Ok(bytes) = cx.memory.input(INPUTS) else {
        return 2;
    };
    let Ok(files) = fzkml_cpio::parse(bytes) else {
        return 3;
    };
    let (Some(profile), Some(round)) = (files.get("profile.json"), files.get("round.json")) else {
        return 4;
    };
    let stack = cx.stack();
    let why = serve(&mut cx.ipc, &mut cx.memory, ENDPOINT, BUFFERS, |envelope| {
        let result = verify_envelope(profile.data, &Keys(&files), round.data, envelope);
        // As `fzkml-verify contribution` prints it.
        let (text, rejected) = match &result {
            Ok(accepted) => (serde_json::to_vec(accepted).ok()?, None),
            Err(ContractError("key-file-io")) => return None,
            Err(e) => (
                alloc::format!("{{\"accepted\":false,\"code\":\"{}\"}}", e.0).into_bytes(),
                Some(Code::new(e.0)?),
            ),
        };
        Some(Verdict {
            rejected,
            digest: Sha256::digest(&text).into(),
            usage: Usage {
                heap: FZKML_SERVICE_HEAP.stats().peak as u64,
                stack: stack.peak() as u64,
                nanoseconds: 0,
            },
        })
    });
    cx.log.record(format_args!("verifyd: {why:?}"));
    1
}
