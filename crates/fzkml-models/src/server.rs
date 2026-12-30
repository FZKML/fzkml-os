//! The service's side.

use fzkml_graph::{GraphError, Limits, Plan, RunError, Session};
use fzkml_model_format::{self as format, FormatError, Kind, Trust};
use fzkml_runtime::abi::{Error, TIMEOUT_NEVER};
use fzkml_runtime::ipc::Message;
use fzkml_runtime::{Context, Slot, sys};

use crate::list::Entry;
use crate::message::{About, MAX_VALUES, Refusal, Reply, Request, Values};

/// Why a model cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unusable {
    /// Its file could not be had.
    File,
    /// It is not the file that is listed, or not a good one.
    Format(FormatError),
    /// Its graph is wrong, or needs more than it may.
    Graph(GraphError),
    /// It has more inputs or outputs than fit in a message.
    Ends,
}

/// A model that can run.
#[derive(Debug)]
struct Ready<'a> {
    plan: Plan<'a>,
    about: About,
    micros: u32,
}

/// A model of the list, usable or not.
#[derive(Debug)]
pub struct Loaded<'a> {
    number: u64,
    ready: Result<Ready<'a>, Unusable>,
}

impl<'a> Loaded<'a> {
    /// Check and plan a model, from its file. `None` if that could not be had.
    #[must_use]
    pub fn new(entry: &Entry<'_>, file: Option<&'a [u8]>) -> Loaded<'a> {
        Loaded {
            number: entry.number,
            ready: ready(entry, file),
        }
    }

    /// Why it cannot be used, if so.
    #[must_use]
    pub fn unusable(&self) -> Option<Unusable> {
        self.ready.as_ref().err().copied()
    }

    /// Bytes of working memory and steps of a run, if it can run.
    #[must_use]
    pub fn needs(&self) -> Option<(u64, u64)> {
        let r = self.ready.as_ref().ok()?;
        Some((r.plan.memory(), r.plan.steps()))
    }
}

fn ready<'a>(entry: &Entry<'_>, file: Option<&'a [u8]>) -> Result<Ready<'a>, Unusable> {
    let file = file.ok_or(Unusable::File)?;
    let trust = Trust::Digest(entry.digest);
    let package = format::read(file, &format::Limits::V1, trust).map_err(Unusable::Format)?;
    let limits = Limits {
        memory: entry.memory,
        steps: entry.steps,
    };
    let plan = Plan::new(package, &limits).map_err(Unusable::Graph)?;
    let (Some(input), Some(output)) = (
        package.tensors().nth(package.input),
        package.tensors().nth(package.output),
    ) else {
        return Err(Unusable::Ends);
    };
    let Kind::Input { min, max } = input.kind else {
        return Err(Unusable::Ends);
    };
    let about = About {
        digest: package.digest,
        inputs: input.shape.elements(),
        outputs: output.shape.elements(),
        min,
        max,
    };
    if about.inputs > MAX_VALUES || about.outputs > MAX_VALUES {
        return Err(Unusable::Ends);
    }
    Ok(Ready {
        plan,
        about,
        micros: entry.micros,
    })
}

/// Answers requests. It keeps nothing of them.
#[derive(Debug)]
pub struct Server<'m, 'a>(&'m [Loaded<'a>]);

impl<'m, 'a> Server<'m, 'a> {
    /// For these models.
    #[must_use]
    pub fn new(models: &'m [Loaded<'a>]) -> Self {
        Server(models)
    }

    /// Answer one request. `now` is a clock that never goes back, in nanoseconds.
    pub fn answer(&self, request: &Message, now: impl Fn() -> u64) -> Reply {
        self.try_answer(request, now).unwrap_or_else(Reply::Refused)
    }

    fn try_answer(&self, m: &Message, now: impl Fn() -> u64) -> Result<Reply, Refusal> {
        let request = Request::read(m).ok_or(Refusal::BadRequest)?;
        let model = self.0.iter().find(|l| l.number == m.badge());
        let ready = &model.ok_or(Refusal::NoModel)?.ready;
        let ready = ready.as_ref().map_err(|_| Refusal::Unusable)?;
        let input = match request {
            Request::About => return Ok(Reply::About(ready.about)),
            Request::Run(input) => input,
        };
        let end = now().saturating_add(u64::from(ready.micros) * 1000);
        let mut session = Session::new(&ready.plan).ok_or(Refusal::NoMemory)?;
        let output = session
            .run(input.as_ref(), || now() >= end)
            .map_err(|e| match e {
                RunError::InputLength => Refusal::InputLength,
                RunError::InputRange(_) => Refusal::InputRange,
                RunError::Stopped(_) => Refusal::TimeLimit,
                RunError::Op(..) => Refusal::Failed,
            })
            .and_then(|out| Values::new(out).ok_or(Refusal::Failed));
        // Also after a run that was stopped.
        session.clear();
        output.map(Reply::Output)
    }
}

/// Answer the calls that come through `endpoint` until that fails, and say why.
/// The capability needs `RECEIVE` and nothing more.
pub fn serve(cx: &mut Context, server: &Server<'_, '_>, endpoint: Slot) -> Error {
    loop {
        let request = match cx.ipc.recv(endpoint, TIMEOUT_NEVER) {
            Ok(m) => m,
            Err(e) => return e,
        };
        if request.wants_reply() {
            let reply = server.answer(&request, sys::time_monotonic);
            // If the client has gone, this fails and concerns nobody.
            let _ = cx.ipc.reply(&reply.write());
        }
    }
}
