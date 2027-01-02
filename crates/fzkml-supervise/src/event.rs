//! What `init` writes to the log: one line for each thing that happens to a
//! service. A line is `FZKML-INIT`, the event, and `key=value` pairs, all
//! separated by single spaces. The keys of an event and their order are fixed.
//!
//! On the console the kernel puts `user: ` before it, as before all that
//! programs log. It does not say which program: any service that was given the
//! log can write such lines too.

use core::fmt;

use fzkml_abi::FAULT_WORDS;

use crate::ManifestError;

/// How each line starts.
pub const PREFIX: &str = "FZKML-INIT";

/// What happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event<'a> {
    /// The manifest is good.
    Manifest {
        /// How many services it has.
        services: usize,
    },
    /// The manifest is refused, and nothing is started.
    Invalid {
        /// Where and why.
        error: ManifestError,
    },
    /// A run starts.
    Start {
        /// Which service.
        service: &'a str,
        /// Which run, from 1.
        run: u32,
        /// How many restarts are left after it.
        left: u32,
    },
    /// A run could not be started. This is for good.
    Refused {
        /// Which service.
        service: &'a str,
        /// Which run.
        run: u32,
    },
    /// A run ended with a CPU exception.
    Fault {
        /// Which service.
        service: &'a str,
        /// Which run.
        run: u32,
        /// The words of the kernel's report (ADR 0008).
        words: [u64; FAULT_WORDS],
    },
    /// A run ended itself.
    Exit {
        /// Which service.
        service: &'a str,
        /// Which run.
        run: u32,
        /// With what.
        status: u64,
    },
    /// A run was ended by something else.
    Killed {
        /// Which service.
        service: &'a str,
        /// Which run.
        run: u32,
    },
    /// The service is not needed any more.
    Finished {
        /// Which service.
        service: &'a str,
    },
    /// The service failed and is not started again.
    GaveUp {
        /// Which service.
        service: &'a str,
        /// After how many runs.
        runs: u32,
    },
    /// `init` is about to end.
    Stop {
        /// With what.
        status: u64,
    },
}

impl fmt::Display for Event<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{PREFIX} ")?;
        match *self {
            Event::Manifest { services } => write!(f, "manifest services={services}"),
            Event::Invalid { error } => {
                write!(f, "invalid line={} problem={:?}", error.line, error.problem)
            }
            Event::Start { service, run, left } => {
                write!(f, "start service={service} run={run} left={left}")
            }
            Event::Refused { service, run } => write!(f, "refused service={service} run={run}"),
            Event::Fault {
                service,
                run,
                words: [_, vector, error, rip, address, thread],
            } => write!(
                f,
                "fault service={service} run={run} vector={vector} error={error:#x} \
                 rip={rip:#x} address={address:#x} thread={thread}"
            ),
            Event::Exit {
                service,
                run,
                status,
            } => write!(f, "exit service={service} run={run} status={status}"),
            Event::Killed { service, run } => write!(f, "killed service={service} run={run}"),
            Event::Finished { service } => write!(f, "finished service={service}"),
            Event::GaveUp { service, runs } => write!(f, "gave-up service={service} runs={runs}"),
            Event::Stop { status } => write!(f, "stop status={status}"),
        }
    }
}
