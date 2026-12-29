//! `model-runtime` (KOS-605): runs models for the other services. `fzkml-models`
//! has the rules and the messages. This reads the listed models through `vfs`, once,
//! when it starts.
//!
//! It holds its list, a capability to the files it was granted, and the endpoint it
//! answers on. It has no key and no network, and starts nobody.
//!
//! A model that cannot be used is logged and refused. The others are not affected.
//! It should never end. The statuses say why it did.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

extern crate alloc;

use alloc::vec::Vec;

use fzkml_model_format::Limits;
use fzkml_models::{List, Loaded, Server, serve};
use fzkml_runtime::{Context, Slot, service};
use fzkml_vfs::Files;

// All models, their plans, and the working memory of one run.
service!(main, heap = 256 << 10);

/// The endpoint, to receive.
const ENDPOINT: Slot = Slot(16);
/// The models.
const LIST: Slot = Slot(17);
/// To `vfs`.
const FILES: Slot = Slot(18);
const EMPTY: Slot = Slot(19);

const SECONDS_10: u64 = 10_000_000_000;

const NO_LIST: u64 = 0xE0;
const BAD_LIST: u64 = 0xE1;
const NO_FILES: u64 = 0xE2;
const NO_REQUESTS: u64 = 0xE3;

fn main(mut cx: Context) -> u64 {
    let why = run(&mut cx);
    cx.log
        .record(format_args!("model-runtime: ended with {why:#x}"));
    why
}

fn run(cx: &mut Context) -> u64 {
    let Ok(list) = cx.memory.input(LIST) else {
        return NO_LIST;
    };
    let list = match List::parse(list) {
        Ok(l) => l,
        Err(e) => {
            cx.log
                .record(format_args!("model-runtime: list: line {}", e.0));
            return BAD_LIST;
        }
    };
    let Ok(files) = Files::begin(&mut cx.ipc, FILES, SECONDS_10) else {
        return NO_FILES;
    };
    let bytes: Vec<_> = list
        .entries()
        .map(|entry| file(cx, &files, entry.path))
        .collect();
    let models: Vec<_> = list
        .entries()
        .zip(&bytes)
        .map(|(entry, file)| {
            let model = Loaded::new(&entry, file.as_deref());
            let n = entry.number;
            if let Some(why) = model.unusable() {
                cx.log
                    .record(format_args!("model-runtime: model {n} refused: {why:?}"));
            } else if let Some((memory, steps)) = model.needs() {
                cx.log.record(format_args!(
                    "model-runtime: model {n} memory={memory} steps={steps}"
                ));
            }
            model
        })
        .collect();
    serve(cx, &Server::new(&models), ENDPOINT);
    NO_REQUESTS
}

/// A whole file, if there is one and memory for it.
fn file(cx: &mut Context, files: &Files, path: &str) -> Option<Vec<u8>> {
    let file = files.open(&mut cx.ipc, path, EMPTY).ok()?;
    let len = usize::try_from(file.len()).ok();
    let len = len.filter(|&l| l <= Limits::V1.file);
    let mut bytes = Vec::new();
    let read = len.and_then(|len| {
        bytes.try_reserve_exact(len).ok()?;
        bytes.resize(len, 0);
        let read = file.read(&mut cx.ipc, 0, &mut bytes).ok()?;
        (read == len).then_some(())
    });
    // This empties the slot for the next one.
    file.close(&mut cx.ipc).ok()?;
    read.map(|()| bytes)
}
