//! An `init` for the tests of `fzkml-runtime` (KOS-309): starts `echo` and
//! three times `hello` from the initramfs, as separate processes that share
//! one endpoint, and checks how they end. The second `hello` runs out of heap
//! in a way that ends it. Both may write to the log.
//!
//! It exits with 0x309 if all is as it should be, else with the number of the
//! check that failed. The real `init` is KOS-310's.
#![no_std]
#![no_main]

#[cfg(not(target_os = "none"))]
extern crate std;

use fzkml_runtime::abi::{Error, ExitCause, ObjectType, ProcessState, Right, TIMEOUT_POLL};
use fzkml_runtime::ipc::{Message, Report, Transfer};
use fzkml_runtime::spawn::{CHILD_SLOTS, Child, Grant, Running, SpawnError};
use fzkml_runtime::sys::{self, Place};
use fzkml_runtime::{Context, PANIC_STATUS, Slot, service, slots};

service!(main, heap = 4 << 10);

const REPORTS: Slot = Slot(20);
const SERVICE: Slot = Slot(21);
/// `REPORTS`, with the child's number as the badge.
const REPORT_BADGED: [Slot; 2] = [Slot(22), Slot(23)];
const CHILDREN: u32 = 32;
const ECHO: u32 = 0;
const HELLO: u32 = 1;
const SECONDS_10: u64 = 10_000_000_000;

fn main(mut cx: Context) -> u64 {
    match run(&mut cx) {
        Ok(()) => 0x309,
        Err(check) => check,
    }
}

fn run(cx: &mut Context) -> Result<(), u64> {
    let files = cx.initramfs.ok_or(1u64)?;
    let files = fzkml_cpio::parse(files).map_err(|_| 2u64)?;
    let echo = files.get("echo").ok_or(3u64)?.data;
    let hello = files.get("hello").ok_or(4u64)?.data;
    for slot in [REPORTS, SERVICE] {
        sys::obj_create(slots::PROCESS, ObjectType::Endpoint, slot, 0).map_err(|_| 5u64)?;
    }
    let rights = Right::Send.bit() | Right::Copy.bit();
    for (n, slot) in REPORT_BADGED.into_iter().enumerate() {
        sys::cap_mint_badge(REPORTS, Place::Own(slot), rights, n as u64 + 1).map_err(|_| 6u64)?;
    }

    // What is refused leaves nothing behind: the same slots serve again.
    let refused =
        |r: Result<Running, SpawnError>, e| r.is_err_and(|got| got == SpawnError::Kernel(e));
    if !refused(spawn(cx, HELLO, hello, 64 << 10, b""), Error::QuotaExceeded) {
        return Err(7);
    }
    if !matches!(
        spawn(cx, HELLO, b"text", 1 << 20, b""),
        Err(SpawnError::Image(_))
    ) {
        return Err(8);
    }

    let server = spawn(cx, ECHO, echo, 1 << 20, b"").map_err(|_| 9u64)?;
    for (n, args) in [&b""[..], b"oom", b""].into_iter().enumerate() {
        let check = 10 * (n as u64 + 1);
        let client = spawn(cx, HELLO, hello, 1 << 20, args).map_err(|_| check)?;
        let m = loop {
            let m = cx.ipc.recv(REPORTS, SECONDS_10).map_err(|_| check + 1)?;
            // The two refused above may have left one that says so.
            if !matches!(
                m.report(),
                Some(Report::Exit {
                    cause: ExitCause::Destroyed,
                    ..
                })
            ) {
                break m;
            }
        };
        if m.badge() != u64::from(HELLO) + 1 {
            return Err(check + 2);
        }
        let ended = match m.report() {
            Some(Report::Exit {
                cause: ExitCause::Exited,
                status,
            }) => status,
            _ => return Err(check + 3),
        };
        // `hello` says how many 8 KiB pieces its heap held.
        let good = match args {
            b"oom" => ended == PANIC_STATUS,
            _ => ended >> 16 == 0x4F4B && (16..32).contains(&(ended & 0xFFFF)),
        };
        if !good {
            return Err(check + 4);
        }
        let status = sys::proc_status(client.process()).map_err(|_| check + 5)?;
        if status.state != ProcessState::Dead || status.exit != ended {
            return Err(check + 6);
        }
        client.destroy();
        let echo = sys::proc_status(server.process()).map_err(|_| check + 7)?;
        if echo.state != ProcessState::Running {
            return Err(check + 8);
        }
    }
    keeps_what_it_depends_on(cx, server.process())?;
    server.destroy();
    let last = cx.ipc.recv(REPORTS, TIMEOUT_POLL).map_err(|_| 40u64)?;
    let destroyed = Report::Exit {
        cause: ExitCause::Destroyed,
        status: 0,
    };
    if last.badge() != u64::from(ECHO) + 1 || last.report() != Some(destroyed) {
        return Err(41);
    }
    Ok(())
}

/// Code without `unsafe`, like this, cannot take away what references in this
/// process point to: not by moving a capability to where it gets deleted, and
/// not by letting somebody else write.
fn keeps_what_it_depends_on(cx: &mut Context, child: Slot) -> Result<(), u64> {
    const EMPTY: Slot = Slot(24);
    const OWN: Slot = Slot(25);
    const LENT: Slot = Slot(26);
    const ARCHIVE: Slot = slots::FIRST_FREE;
    let write = Right::Write.bit();
    // `destroy` deletes what is in the child's slot.
    for from in [child, ARCHIVE, slots::PROCESS, slots::ADDRESS_SPACE] {
        if sys::cap_move(from, Place::Own(EMPTY)) != Err(Error::WrongType) {
            return Err(50);
        }
    }
    let mut loan = cx.memory.loan(OWN, LENT, 1).map_err(|_| 51u64)?;
    if sys::cap_copy(OWN, Place::Own(EMPTY), write) != Err(Error::InsufficientRights)
        || sys::cap_mint_window(OWN, Place::Own(EMPTY), write, 0, 1)
            != Err(Error::InsufficientRights)
    {
        return Err(52);
    }
    for (slot, how, refused) in [
        (ARCHIVE, Transfer::Move, Error::WrongType),
        (child, Transfer::Move, Error::WrongType),
        (OWN, Transfer::Move, Error::WrongType),
        (OWN, Transfer::Copy, Error::InsufficientRights),
    ] {
        let mut m = Message::new(0, &[]).map_err(|_| 53u64)?;
        m.attach(slot, how).map_err(|_| 53u64)?;
        if cx.ipc.send(SERVICE, &m, TIMEOUT_POLL) != Err(refused) {
            return Err(54);
        }
    }
    // Nor can it write its own loan behind the back of a reference.
    if cx.memory.borrow(OWN).map(|_| ()) != Err(Error::InvalidArgument) {
        return Err(61);
    }
    // A loan still leaves its slot, and comes back.
    let mut m = Message::new(0, &[]).map_err(|_| 55u64)?;
    loan.lend(&mut m).map_err(|_| 55u64)?;
    let mut borrowed = cx.memory.borrow(LENT).map_err(|_| 62u64)?;
    if borrowed.replace(OWN) != Err(Error::InvalidArgument) {
        return Err(63);
    }
    sys::cap_move(LENT, Place::Own(EMPTY)).map_err(|_| 56u64)?;
    if loan.take_back().map_err(|_| 57u64)?.iter().any(|&b| b != 0)
        || sys::cap_identify(EMPTY).is_ok()
    {
        return Err(58);
    }
    // It is all still there.
    let files = fzkml_cpio::parse(cx.initramfs.ok_or(59u64)?).map_err(|_| 59u64)?;
    files.get("echo").map(|_| ()).ok_or(60)
}

fn spawn(
    cx: &mut Context,
    n: u32,
    image: &[u8],
    quota: u64,
    args: &[u8],
) -> Result<Running, SpawnError> {
    let right = if n == ECHO {
        Right::Receive
    } else {
        Right::Send
    };
    cx.spawner.spawn(&Child {
        image,
        at: Slot(CHILDREN + n * CHILD_SLOTS),
        reports: REPORT_BADGED[n as usize],
        quota,
        table_slots: 32,
        grants: &[
            Grant {
                from: slots::LOG,
                to: slots::LOG,
                kind: ObjectType::KernelLog,
                rights: Right::Write.bit(),
                role: 0,
                badge: 0,
            },
            Grant {
                from: SERVICE,
                to: slots::FIRST_FREE,
                kind: ObjectType::Endpoint,
                rights: right.bit(),
                role: 0,
                badge: 0,
            },
        ],
        args,
    })
}
