//! The kernel's random generator, and when it may be used (KOS-311; ADR 0008,
//! "Entropy").
//!
//! [`Entropy`] gives nothing until a source has given it enough: the CPU's
//! `RDSEED`, or `RDRAND` if it has no `RDSEED`, and the seed the firmware
//! passed on, if any. Then it is [`EntropyState::Ready`] for good. The
//! generator is HMAC_DRBG with SHA-256.
//!
//! [`Entropy::deterministic`] is for tests, and says so in its state. Nothing
//! here ever turns the one into the other.
//!
//! `no_std`, no `alloc` and no `unsafe` code.
#![cfg_attr(not(test), no_std)]

mod drbg;

use core::fmt;

use drbg::Drbg;
use fzkml_abi::EntropyState;

/// What the CPU must have given before the generator is ready: 256 bits
/// (ADR 0008, A8), and 128 more that serve as its nonce.
pub const WORDS: usize = 6;
/// Words mixed into each request when the CPU has them.
const EXTRA_WORDS: usize = 4;
/// The seed of [`Entropy::deterministic`], here for everybody to see.
pub const TEST_SEED: &[u8] = b"FZKML OS TEST ENTROPY, NOT FOR KEYS (KOS-311)";

/// An instruction that gives random words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instruction {
    /// `RDSEED`.
    Seed,
    /// `RDRAND`.
    Rand,
}

impl Instruction {
    /// The one to use on a CPU that has these.
    #[must_use]
    pub fn choose(rdseed: bool, rdrand: bool) -> Option<Self> {
        match (rdseed, rdrand) {
            (true, _) => Some(Self::Seed),
            (false, true) => Some(Self::Rand),
            (false, false) => None,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Seed => "rdseed",
            Self::Rand => "rdrand",
        }
    }
}

/// The words of the CPU so far.
struct Words {
    words: [u64; WORDS],
    len: usize,
    last: u64,
}

impl Words {
    /// Take `word`, unless it shows that the source is broken. Then nothing
    /// it gave before counts either. The CPUs that broke repeated one value,
    /// mostly all ones. A good source does this once in 2^62 words.
    fn add(&mut self, word: u64) {
        if word == self.last || word == 0 || word == u64::MAX {
            self.len = 0;
        } else if let Some(free) = self.words.get_mut(self.len) {
            *free = word;
            self.len += 1;
        }
        self.last = word;
    }

    fn bytes(&self) -> [u8; WORDS * 8] {
        let mut out = [0; WORDS * 8];
        for (to, word) in out.as_chunks_mut().0.iter_mut().zip(self.words) {
            *to = word.to_le_bytes();
        }
        out
    }
}

/// The generator and its state.
pub struct Entropy {
    state: EntropyState,
    instruction: Option<Instruction>,
    firmware: Option<[u8; 32]>,
    /// Whether the CPU gave [`WORDS`] words for the seed.
    seeded_by_cpu: bool,
    words: Words,
    drbg: Option<Drbg>,
}

impl fmt::Debug for Entropy {
    /// Without what it holds.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Entropy({self})")
    }
}

impl fmt::Display for Entropy {
    /// The state, and what it was seeded from: `Ready rdseed+firmware`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cpu = self.instruction.filter(|_| self.seeded_by_cpu);
        let from = match (self.state, cpu, self.firmware) {
            (EntropyState::TestDeterministic, ..) => "fixed-seed",
            (_, Some(i), None) => i.name(),
            (_, Some(Instruction::Seed), Some(_)) => "rdseed+firmware",
            (_, Some(Instruction::Rand), Some(_)) => "rdrand+firmware",
            (EntropyState::Ready, None, _) => "firmware",
            (_, None, _) => "none",
        };
        write!(f, "{} {from}", self.state.name())
    }
}

impl Entropy {
    /// With these sources, [`EntropyState::Unavailable`] if there are none.
    #[must_use]
    pub const fn new(instruction: Option<Instruction>, firmware: Option<[u8; 32]>) -> Self {
        Self {
            state: match (instruction, firmware) {
                (None, None) => EntropyState::Unavailable,
                _ => EntropyState::NotReady,
            },
            instruction,
            firmware,
            seeded_by_cpu: false,
            words: Words {
                words: [0; WORDS],
                len: 0,
                last: 0,
            },
            drbg: None,
        }
    }

    /// The same output on every boot, for tests.
    #[must_use]
    pub fn deterministic() -> Self {
        Self {
            state: EntropyState::TestDeterministic,
            drbg: Some(Drbg::new(&[TEST_SEED])),
            ..Self::new(None, None)
        }
    }

    /// The state now.
    #[must_use]
    pub const fn state(&self) -> EntropyState {
        self.state
    }

    /// If it is not ready, ask `word` for what is missing. `word` executes
    /// the instruction, and has `None` when that fails. `tag` need not be
    /// secret: it only tells this boot from others.
    pub fn poll(
        &mut self,
        tag: u64,
        mut word: impl FnMut(Instruction) -> Option<u64>,
    ) -> EntropyState {
        if self.state != EntropyState::NotReady {
            return self.state;
        }
        if let Some(i) = self.instruction {
            // Twice what it takes, so that a broken source ends this too.
            for _ in 0..2 * WORDS {
                if self.words.len == WORDS {
                    break;
                }
                let Some(w) = word(i) else { break };
                self.words.add(w);
            }
            self.seeded_by_cpu = self.words.len == WORDS;
        }
        if self.seeded_by_cpu || self.firmware.is_some() {
            // Fewer words than it takes do no harm next to a firmware seed.
            let firmware = self.firmware.as_ref().map_or(&[][..], |s| s);
            let seed: [&[u8]; 3] = [&self.words.bytes(), firmware, &tag.to_le_bytes()];
            self.drbg = Some(Drbg::new(&seed));
            self.words.words = [0; WORDS];
            self.firmware = self.firmware.map(|_| [0; 32]);
            self.state = EntropyState::Ready;
        }
        self.state
    }

    /// Fill `out` and return true, or do nothing and return false if there
    /// is no generator. `word` is as in [`Entropy::poll`]; what it gives now
    /// is mixed in, but not needed.
    #[must_use]
    pub fn fill(
        &mut self,
        out: &mut [u8],
        mut word: impl FnMut(Instruction) -> Option<u64>,
    ) -> bool {
        let Some(drbg) = &mut self.drbg else {
            return false;
        };
        let mut more = [0; EXTRA_WORDS * 8];
        let mut len = 0;
        if let Some(i) = self.instruction {
            for to in more.as_chunks_mut().0 {
                let Some(w) = word(i) else { break };
                *to = w.to_le_bytes();
                len += to.len();
            }
        }
        drbg.fill(out, &more[..len]);
        true
    }
}
