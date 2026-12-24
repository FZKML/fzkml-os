//! Which files are open.

use crate::fs::Node;
use crate::{MAX_CLIENTS, MAX_HANDLES, MAX_OPEN};

/// Set in the badge of every handle, and of no client.
const HANDLE: u64 = 1 << 63;

/// An open file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Open {
    /// Who opened it, and is charged for it.
    pub client: u64,
    /// Which mount it is in.
    pub mount: usize,
    /// Which file it is.
    pub node: Node,
}

/// Why nothing more can be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Full {
    /// This client has [`MAX_OPEN`] files open.
    Client,
    /// All [`MAX_HANDLES`] are in use, or all badges.
    All,
}

/// The open files, each with the badge of its capability.
#[derive(Debug)]
pub struct Handles {
    open: [Option<(u64, Open)>; MAX_HANDLES],
    next: u64,
}

const _: () = assert!((MAX_CLIENTS as u64) < HANDLE);

impl Handles {
    /// None. The badges start from `now`, the nanoseconds since the machine
    /// started. An earlier run of this service began earlier and opened fewer
    /// files than nanoseconds went by, so it used none of the badges to come.
    #[must_use]
    pub fn new(now: u64) -> Handles {
        Handles {
            open: [None; MAX_HANDLES],
            next: now,
        }
    }

    /// Add one, and get its badge.
    pub fn add(&mut self, open: Open) -> Result<u64, Full> {
        let of_client = |o: &&Option<(u64, Open)>| o.is_some_and(|(_, o)| o.client == open.client);
        if self.open.iter().filter(of_client).count() >= MAX_OPEN {
            return Err(Full::Client);
        }
        let place = self.open.iter_mut().find(|o| o.is_none());
        let place = place.ok_or(Full::All)?;
        if self.next >= HANDLE {
            return Err(Full::All);
        }
        let badge = HANDLE | self.next;
        self.next += 1;
        *place = Some((badge, open));
        Ok(badge)
    }

    /// The open file whose capability has this badge.
    #[must_use]
    pub fn get(&self, badge: u64) -> Option<&Open> {
        let mut all = self.open.iter().flatten();
        all.find(|(b, _)| *b == badge).map(|(_, o)| o)
    }

    /// Close the file whose capability has this badge. Whether there was one.
    pub fn remove(&mut self, badge: u64) -> bool {
        self.retain(|b, _| b != badge)
    }

    /// Close all that this client opened.
    pub fn forget(&mut self, client: u64) {
        self.retain(|_, o| o.client != client);
    }

    /// Whether the badge is one of a handle, open or not.
    #[must_use]
    pub fn is_handle(badge: u64) -> bool {
        badge & HANDLE != 0
    }

    fn retain(&mut self, keep: impl Fn(u64, &Open) -> bool) -> bool {
        let mut any = false;
        for place in &mut self.open {
            if place.as_ref().is_some_and(|(b, o)| !keep(*b, o)) {
                *place = None;
                any = true;
            }
        }
        any
    }
}
