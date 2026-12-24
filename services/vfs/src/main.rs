//! `vfs` (KOS-407): read-only files for the other services. `fzkml-vfs` has the
//! rules and the messages. This gives them an archive to serve, as `boot/`, and
//! the list of who may open what.
//!
//! The archive has the format of the initramfs, and comes in a region of the
//! manifest, as does the list. FAT32 for the ESP waits for a block device
//! (KOS-404).
//!
//! It should never end. The statuses say why it did.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

use fzkml_runtime::{Context, Slot, service, sys};
use fzkml_vfs::{Grants, Mount, Path, Server, serve};

service!(main, heap = 4 << 10);

/// The endpoint, to receive, to send handles and to make them.
const ENDPOINT: Slot = Slot(16);
/// The archive.
const ARCHIVE: Slot = Slot(17);
/// Who may open what.
const GRANTS: Slot = Slot(18);
const EMPTY: Slot = Slot(19);

const NO_INPUT: u64 = 0xE0;
const BAD_ARCHIVE: u64 = 0xE1;
const BAD_GRANTS: u64 = 0xE2;
const NO_REQUESTS: u64 = 0xE3;

fn main(mut cx: Context) -> u64 {
    let why = run(&mut cx);
    cx.log.record(format_args!("vfs: ended with {why:#x}"));
    why
}

fn run(cx: &mut Context) -> u64 {
    let (Ok(archive), Ok(grants)) = (cx.memory.input(ARCHIVE), cx.memory.input(GRANTS)) else {
        return NO_INPUT;
    };
    let Ok(archive) = fzkml_cpio::parse(archive) else {
        return BAD_ARCHIVE;
    };
    let grants = match Grants::parse(grants) {
        Ok(g) => g,
        Err(e) => {
            cx.log.record(format_args!("vfs: grants: line {}", e.0));
            return BAD_GRANTS;
        }
    };
    let Some(at) = Path::new(b"boot") else {
        return BAD_ARCHIVE;
    };
    let mounts = [Mount { at, fs: &archive }];
    let mut server = Server::new(&mounts, grants, sys::time_monotonic());
    serve(cx, &mut server, ENDPOINT, EMPTY);
    NO_REQUESTS
}
