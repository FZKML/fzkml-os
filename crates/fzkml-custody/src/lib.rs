//! The rules of key custody (KOS-409, ADR 0015): who may use which key, for what,
//! and how one key takes another's place. **There is no cryptography here:** keys
//! are made and used by a [`Vault`], which the service supplies.
//!
//! - A caller never names a key. It is a [`Role`], by the badge of its capability,
//!   and has the one key of that role.
//! - A key signs only statements of its role: [`Role::domains`]. The vault gets the
//!   domain and the body, never a digest somebody else made.
//! - No answer contains a private key, and nothing here can give one out.
//!
//! # Replacing the authority's key
//!
//! The ledger says which key is the authority's, and it is in another store than
//! the keys. No crash may leave the two apart for good:
//!
//! 1. [`Custody::prepare`] makes the new key, **which is stored before anything
//!    else happens.** Only the hand-over record can be signed with it.
//! 2. The ledger commits that record, signed with both keys.
//! 3. [`Custody::settle`] is told which key the ledger names, and drops the other.
//!    It is also the first thing after every start, so it does not matter
//!    whether the crash came before or after step 2.
#![no_std]
#![forbid(unsafe_code)]

/// A public key.
pub type Public = [u8; 32];
/// An Ed25519 signature.
pub type Signature = [u8; 64];

/// The statement by which the authority's key hands over to the next.
pub const ROTATION: &str = "authority-rotation-v1";
/// Longest body to sign, the longest message of the protocol.
pub const MAX_BODY: usize = 65_536;

/// Whose key it is. A process has at most one role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Keeps the ledger.
    Authority,
    /// Collects what the others sign.
    Coordinator,
    /// One of the recipients, from 1.
    Recipient(u8),
    /// One of the clients, from 1.
    Client(u8),
}

/// Recipients and clients of pilot-a1.
pub const MEMBERS: u8 = 3;

impl Role {
    /// All of them. A role's badge is its place here, from 1.
    pub const ALL: [Role; 8] = [
        Role::Authority,
        Role::Coordinator,
        Role::Recipient(1),
        Role::Recipient(2),
        Role::Recipient(3),
        Role::Client(1),
        Role::Client(2),
        Role::Client(3),
    ];

    /// The role that calls with this badge.
    #[must_use]
    pub fn from_badge(badge: u64) -> Option<Role> {
        let place = usize::try_from(badge).ok()?.checked_sub(1)?;
        Role::ALL.get(place).copied()
    }

    fn place(self) -> Option<usize> {
        Role::ALL.iter().position(|&r| r == self)
    }

    /// What this role signs, by the names upstream gives these statements
    /// (FZKML/fzkml at 8eb7f1d). The issuer and the operator are not here: their
    /// keys belong to people, and stay off this machine.
    #[must_use]
    pub fn domains(self) -> &'static [&'static str] {
        match self {
            Role::Authority => &[
                "ledger-checkpoint-v1",
                "release-certificate-v1",
                "release-permit-v1",
                "revocation-list-v1",
                "run-manifest-v1",
                "skip-certificate-v1",
                ROTATION,
            ],
            Role::Coordinator => &["run-hello-v1"],
            Role::Recipient(_) => &[
                "aggregate-share-v1",
                "recipient-availability-v1",
                "recipient-encryption-key-v1",
                "run-hello-v1",
            ],
            Role::Client(_) => &["run-hello-v1", "signed-contribution-v1"],
        }
    }
}

/// Why nothing was signed or changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The role has no key.
    NoKey,
    /// The role has one already.
    HasKey,
    /// The role does not sign this.
    NotItsStatement,
    /// The body is longer than [`MAX_BODY`].
    TooLong,
    /// Another key is about to take over, or the ledger has not been asked since
    /// the start. Until that is settled, only the hand-over is signed.
    Unsettled,
    /// Nothing is about to take over.
    NothingPrepared,
    /// The key that should be replaced is not the current one.
    NotCurrent,
    /// The ledger names a key that is not held. Nothing was dropped.
    UnknownKey,
    /// The vault could not do it, for example because there is no randomness yet.
    Vault,
}

/// What makes, keeps and uses private keys.
pub trait Vault {
    /// A private key. **Dropping it erases it,** from memory and from the store.
    type Secret;
    /// Make a key from the system's randomness and store it. It is durable when
    /// this returns. `None` if there is no randomness, or it cannot be stored.
    fn make(&mut self, role: Role) -> Option<(Self::Secret, Public)>;
    /// Sign a body in a domain.
    fn sign(&mut self, with: &Self::Secret, domain: &str, body: &[u8]) -> Option<Signature>;
}

struct Key<S> {
    secret: S,
    public: Public,
}

struct Held<S> {
    current: Key<S>,
    /// For the authority: the key that is about to take over.
    next: Option<Key<S>>,
}

/// The keys, and what may be done with them.
pub struct Custody<V: Vault> {
    vault: V,
    held: [Option<Held<V::Secret>>; Role::ALL.len()],
    /// The ledger has said since the start whose key it knows.
    settled: bool,
}

impl<V: Vault> core::fmt::Debug for Custody<V> {
    /// Without the keys.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Custody").finish_non_exhaustive()
    }
}

impl<V: Vault> Custody<V> {
    /// Without keys.
    #[must_use]
    pub fn new(vault: V) -> Self {
        Custody {
            vault,
            held: [const { None }; Role::ALL.len()],
            settled: true,
        }
    }

    /// Put back a key that was stored. The authority may have two. It signs nothing
    /// until [`Custody::settle`] has said which the ledger names.
    pub fn restore(
        &mut self,
        role: Role,
        secret: V::Secret,
        public: Public,
    ) -> Result<(), Refusal> {
        let place = role.place().ok_or(Refusal::NoKey)?;
        let key = Key { secret, public };
        match &mut self.held[place] {
            None => {
                self.held[place] = Some(Held {
                    current: key,
                    next: None,
                });
            }
            Some(held) if role == Role::Authority && held.next.is_none() => {
                held.next = Some(key);
            }
            Some(_) => return Err(Refusal::HasKey),
        }
        if role == Role::Authority {
            self.settled = false;
        }
        Ok(())
    }

    /// Make a role's first key. Not again: replacing one is for
    /// [`Custody::prepare`], and for the other roles a matter of a new enrolment.
    pub fn create(&mut self, role: Role) -> Result<Public, Refusal> {
        let place = role.place().ok_or(Refusal::NoKey)?;
        if self.held[place].is_some() {
            return Err(Refusal::HasKey);
        }
        let (secret, public) = self.vault.make(role).ok_or(Refusal::Vault)?;
        self.held[place] = Some(Held {
            current: Key { secret, public },
            next: None,
        });
        Ok(public)
    }

    /// The public key of a role: the current one.
    pub fn public(&self, role: Role) -> Result<Public, Refusal> {
        self.held(role).map(|h| h.current.public)
    }

    /// Sign as a role.
    pub fn sign(&mut self, role: Role, domain: &str, body: &[u8]) -> Result<Signature, Refusal> {
        // The hand-over is signed with both keys, so not here.
        if domain == ROTATION || !role.domains().contains(&domain) {
            return Err(Refusal::NotItsStatement);
        }
        if body.len() > MAX_BODY {
            return Err(Refusal::TooLong);
        }
        // Either key could be the wrong one.
        if role == Role::Authority && !self.settled {
            return Err(Refusal::Unsettled);
        }
        let place = role.place().ok_or(Refusal::NoKey)?;
        let held = self.held[place].as_ref().ok_or(Refusal::NoKey)?;
        let signed = self.vault.sign(&held.current.secret, domain, body);
        signed.ok_or(Refusal::Vault)
    }

    /// Make the key that takes over from the authority's `current` one. Asked again
    /// before it is settled, this gives the same one.
    pub fn prepare(&mut self, current: Public) -> Result<Public, Refusal> {
        let held = self.held[0].as_mut().ok_or(Refusal::NoKey)?;
        if held.current.public != current {
            return Err(Refusal::NotCurrent);
        }
        if let Some(next) = &held.next {
            return Ok(next.public);
        }
        let made = self.vault.make(Role::Authority);
        let (secret, public) = made.ok_or(Refusal::Vault)?;
        held.next = Some(Key { secret, public });
        self.settled = false;
        Ok(public)
    }

    /// Sign the hand-over, with the current key and then with the next.
    pub fn hand_over(&mut self, body: &[u8]) -> Result<[Signature; 2], Refusal> {
        if body.len() > MAX_BODY {
            return Err(Refusal::TooLong);
        }
        let held = self.held[0].as_ref().ok_or(Refusal::NoKey)?;
        let next = held.next.as_ref().ok_or(Refusal::NothingPrepared)?;
        let old = self.vault.sign(&held.current.secret, ROTATION, body);
        let new = self.vault.sign(&next.secret, ROTATION, body);
        old.zip(new).map(|(o, n)| [o, n]).ok_or(Refusal::Vault)
    }

    /// The ledger names this key as the authority's. Any other of the authority's
    /// is erased.
    pub fn settle(&mut self, named: Public) -> Result<(), Refusal> {
        let place = &mut self.held[0];
        let held = place.as_mut().ok_or(Refusal::NoKey)?;
        if held.current.public == named {
            held.next = None;
        } else if let Some(next) = held.next.take_if(|n| n.public == named) {
            held.current = next;
        } else {
            return Err(Refusal::UnknownKey);
        }
        self.settled = true;
        Ok(())
    }

    fn held(&self, role: Role) -> Result<&Held<V::Secret>, Refusal> {
        let place = role.place().ok_or(Refusal::NoKey)?;
        self.held[place].as_ref().ok_or(Refusal::NoKey)
    }
}
