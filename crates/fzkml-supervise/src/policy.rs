//! When a service is started again.

/// What the manifest says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// It runs once.
    Never,
    /// After a failure, at most this many times until the machine stops.
    /// There is no time after which failures are forgiven, so a service that
    /// fails for ever is always given up.
    OnFailure(u32),
}

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// A CPU exception.
    Fault,
    /// It ended itself, with this status.
    Exit(u64),
    /// Something else ended it.
    Killed,
}

impl End {
    /// Everything but the exit status 0.
    #[must_use]
    pub const fn is_failure(self) -> bool {
        !matches!(self, End::Exit(0))
    }
}

/// What follows from an end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Start it again.
    Restart,
    /// It has done what it was for.
    Finished,
    /// It failed, and is not started again.
    GiveUp,
}

/// The runs of one service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Runs {
    run: u32,
    left: u32,
}

impl Runs {
    /// Before the first run.
    #[must_use]
    pub const fn new(restart: Restart) -> Runs {
        let left = match restart {
            Restart::Never => 0,
            Restart::OnFailure(times) => times,
        };
        Runs { run: 1, left }
    }

    /// The number of the current run, from 1.
    #[must_use]
    pub const fn run(&self) -> u32 {
        self.run
    }

    /// How many restarts are left.
    #[must_use]
    pub const fn left(&self) -> u32 {
        self.left
    }

    /// The current run has ended. After [`Decision::Restart`] the next one is
    /// current.
    pub fn ended(&mut self, end: End) -> Decision {
        if !end.is_failure() {
            return Decision::Finished;
        }
        // The number is part of what tells the reports of one run from those
        // of another, so it never comes twice.
        let (Some(left), Some(run)) = (self.left.checked_sub(1), self.run.checked_add(1)) else {
            return Decision::GiveUp;
        };
        *self = Runs { run, left };
        Decision::Restart
    }
}
