//! `init` (KOS-310): starts the services of the manifest `etc/services` in the
//! initramfs, each with exactly the capabilities listed there, and starts
//! those that fail again while their budget lasts. `fzkml-supervise` has the
//! manifest's rules, the restart policy and the lines this writes to the log.
//!
//! The objects that services share belong to `init`. When a service fails, its
//! peers keep their capabilities, and what they send waits for the next run.
//!
//! `init` should never end: then the machine stops (ADR 0008). It does when no
//! service is left, or when the manifest's `main` service has ended. The status
//! is `main`'s, or 0 if every service finished, or 1. The statuses from 0xE0
//! say that it could not begin.
//!
//! What v0 does not do: notice a service that hangs, wait before a restart,
//! give device capabilities, or answer services (slot 5 stays empty).
#![no_std]
#![no_main]

extern crate alloc;
#[cfg(not(target_os = "none"))]
extern crate std;

use alloc::vec::Vec;

use fzkml_cpio::Archive;
use fzkml_runtime::abi::{ExitCause, ObjectType, Right, TIMEOUT_NEVER};
use fzkml_runtime::ipc::Report;
use fzkml_runtime::spawn::{self, CHILD_SLOTS, Child, Running};
use fzkml_runtime::sys::{self, Place};
use fzkml_runtime::{Context, Slot, service, slots};
use fzkml_supervise::manifest::{self, MAX_OBJECTS, MAX_SERVICES, Service, Source};
use fzkml_supervise::{Decision, End, Event, Runs};

service!(main, heap = 256 << 10);

const MANIFEST: &str = "etc/services";

const NO_ARCHIVE: u64 = 0xE0;
const BAD_ARCHIVE: u64 = 0xE1;
const NO_MANIFEST: u64 = 0xE2;
const BAD_MANIFEST: u64 = 0xE3;
const NO_OBJECTS: u64 = 0xE4;
const NO_REPORTS: u64 = 0xE5;

// The slots, of which there are 1024.
const REPORTS: Slot = Slot(20);
const OBJECTS: u32 = 32;
/// For each service: `REPORTS` with the badge of the run, then the child's.
const SERVICES: u32 = OBJECTS + MAX_OBJECTS as u32;
const PER_SERVICE: u32 = 1 + CHILD_SLOTS;
const _: () = assert!(SERVICES + MAX_SERVICES as u32 * PER_SERVICE <= 1024);

struct Supervised<'a> {
    service: &'a Service<'a>,
    /// The first of its slots.
    at: u32,
    runs: Runs,
    child: Option<Running>,
}

fn main(mut cx: Context) -> u64 {
    let status = run(&mut cx).unwrap_or_else(|status| status);
    cx.log.record(format_args!("{}", Event::Stop { status }));
    status
}

fn run(cx: &mut Context) -> Result<u64, u64> {
    let archive = cx.initramfs.ok_or(NO_ARCHIVE)?;
    let archive = fzkml_cpio::parse(archive).map_err(|_| BAD_ARCHIVE)?;
    let text = archive.get(MANIFEST).ok_or(NO_MANIFEST)?.data;
    let manifest = manifest::parse(text).map_err(|error| {
        cx.log.record(format_args!("{}", Event::Invalid { error }));
        BAD_MANIFEST
    })?;
    let services = manifest.services.len();
    cx.log
        .record(format_args!("{}", Event::Manifest { services }));

    sys::obj_create(slots::PROCESS, ObjectType::Endpoint, REPORTS, 0).map_err(|_| NO_OBJECTS)?;
    for (slot, o) in (OBJECTS..).zip(&manifest.objects) {
        if o.kind == ObjectType::MemoryRegion {
            let contents = archive.get(o.file).ok_or(NO_OBJECTS)?.data;
            cx.spawner.region(Slot(slot), contents)
        } else {
            sys::obj_create(slots::PROCESS, o.kind, Slot(slot), 0)
        }
        .map_err(|_| NO_OBJECTS)?;
    }
    let mut all: Vec<Supervised<'_>> = (SERVICES..)
        .step_by(PER_SERVICE as usize)
        .zip(&manifest.services)
        .map(|(at, service)| Supervised {
            service,
            at,
            runs: Runs::new(service.restart),
            child: None,
        })
        .collect();

    let mut failed = false;
    for (i, s) in all.iter_mut().enumerate() {
        if !s.start(cx, &archive) {
            failed = true;
            if manifest.main == Some(i) {
                return Ok(1);
            }
        }
    }
    while all.iter().any(|s| s.child.is_some()) {
        let m = cx
            .ipc
            .recv(REPORTS, TIMEOUT_NEVER)
            .map_err(|_| NO_REPORTS)?;
        let Some(i) = all
            .iter()
            .position(|s| s.child.is_some() && s.badge() == m.badge())
        else {
            continue;
        };
        let s = &mut all[i];
        let Some(end) = m.report().map(|r| s.ended(cx, r)) else {
            continue;
        };
        if s.next(cx, &archive, end) {
            continue;
        }
        failed |= end.is_failure();
        if manifest.main == Some(i) {
            for s in all.iter_mut().rev() {
                s.stop();
            }
            return Ok(match end {
                End::Exit(status) => status,
                End::Fault | End::Killed => 1,
            });
        }
    }
    Ok(failed.into())
}

impl Supervised<'_> {
    /// What the kernel's reports about the current run come with. No other run
    /// of any service has the same.
    fn badge(&self) -> u64 {
        u64::from(self.at) << 32 | u64::from(self.runs.run())
    }

    /// Start the current run. If that fails, it would again: the image, the
    /// manifest and the memory are the same.
    fn start(&mut self, cx: &mut Context, archive: &Archive<'_>) -> bool {
        let (service, run) = (self.service.name, self.runs.run());
        let left = self.runs.left();
        // First, so that it comes before all the service writes.
        let event = Event::Start { service, run, left };
        cx.log.record(format_args!("{event}"));
        self.child = self.spawn(cx, archive);
        if self.child.is_none() {
            let event = Event::Refused { service, run };
            cx.log.record(format_args!("{event}"));
        }
        self.child.is_some()
    }

    fn spawn(&self, cx: &mut Context, archive: &Archive<'_>) -> Option<Running> {
        let s = self.service;
        let image = archive.get(s.file)?.data;
        let grants: Vec<spawn::Grant> = s
            .grants
            .iter()
            .map(|g| {
                let (from, kind) = match g.source {
                    Source::Log => (slots::LOG, ObjectType::KernelLog),
                    // Where `spawn` puts them.
                    Source::Process => (Slot(self.at + 1), ObjectType::Process),
                    Source::Space => (Slot(self.at + 2), ObjectType::AddressSpace),
                    // The kernel knows the type; this is for StartInfo.
                    Source::Object(i) => {
                        let from = Slot(OBJECTS + i as u32);
                        (from, sys::cap_identify(from).ok()?.kind)
                    }
                };
                Some(spawn::Grant {
                    from,
                    to: Slot(g.slot),
                    kind,
                    rights: g.rights,
                    role: 0,
                    badge: g.badge,
                })
            })
            .collect::<Option<_>>()?;
        let reports = Slot(self.at);
        let rights = Right::Send.bit() | Right::Copy.bit();
        sys::cap_mint_badge(REPORTS, Place::Own(reports), rights, self.badge()).ok()?;
        let child = cx.spawner.spawn(&Child {
            image,
            at: Slot(self.at + 1),
            reports,
            quota: s.memory,
            table_slots: s.slots,
            grants: &grants,
            args: s.args.as_bytes(),
        });
        if child.is_err() {
            // It was just made.
            let _ = sys::release(reports);
        }
        child.ok()
    }

    /// The current run has ended: say how, and remove what is left of it.
    fn ended(&mut self, cx: &Context, report: Report) -> End {
        let (service, run) = (self.service.name, self.runs.run());
        let (end, event) = match report {
            Report::Fault(words) => (
                End::Fault,
                Event::Fault {
                    service,
                    run,
                    words,
                },
            ),
            Report::Exit {
                cause: ExitCause::Exited,
                status,
            } => (
                End::Exit(status),
                Event::Exit {
                    service,
                    run,
                    status,
                },
            ),
            Report::Exit { .. } => (End::Killed, Event::Killed { service, run }),
        };
        cx.log.record(format_args!("{event}"));
        self.stop();
        end
    }

    /// End the current run, if there is one. No report of it comes after this.
    fn stop(&mut self) {
        if let Some(child) = self.child.take() {
            let _ = sys::release(Slot(self.at));
            child.destroy();
        }
    }

    /// Do what follows from the end of a run. Returns whether there is
    /// another.
    fn next(&mut self, cx: &mut Context, archive: &Archive<'_>, end: End) -> bool {
        let service = self.service.name;
        let event = match self.runs.ended(end) {
            Decision::Restart if self.start(cx, archive) => return true,
            Decision::Finished => Event::Finished { service },
            Decision::Restart | Decision::GiveUp => Event::GaveUp {
                service,
                runs: self.runs.run(),
            },
        };
        cx.log.record(format_args!("{event}"));
        false
    }
}
