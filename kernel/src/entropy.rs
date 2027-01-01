//! Random numbers for user space (KOS-311; ADR 0008, "Entropy"). The
//! generator and the rules for its readiness are `fzkml-entropy`'s; this
//! gives it the CPU's instructions and the firmware's seed.
//!
//! The feature `deterministic-entropy` makes a kernel for tests that gives
//! the same numbers on every boot. That is decided when the kernel is built:
//! nothing a kernel is booted with can turn it on. It says so in its banner.

use fzkml_abi::EntropyState;
use fzkml_boot_info::{BootInfo, ENTROPY_FIRMWARE_SEED};
use fzkml_entropy::{Entropy, Instruction};
use fzkml_sync::SpinLock;

use crate::{clock, cpu, kprintln};

// The release profile is what images are made from. This also covers a build
// that turns on every feature.
#[cfg(all(feature = "deterministic-entropy", not(debug_assertions)))]
compile_error!("deterministic-entropy is for tests: it cannot be in a release build (KOS-311)");

/// What the banner says after the version.
pub(crate) const BANNER: &str = if cfg!(feature = "deterministic-entropy") {
    " DETERMINISTIC TEST ENTROPY, NOT FOR KEYS"
} else {
    ""
};

static ENTROPY: SpinLock<Entropy> = SpinLock::new(Entropy::new(None, None));

/// Find the sources, and seed the generator if they deliver.
pub(crate) fn init(info: &BootInfo<'_>) {
    let h = info.header();
    let seed = h.entropy_flags.get() & ENTROPY_FIRMWARE_SEED != 0;
    let (rdseed, rdrand) = cpu::random_instructions();
    let entropy = Entropy::new(
        Instruction::choose(rdseed, rdrand),
        seed.then_some(h.entropy_seed),
    );
    #[cfg(feature = "deterministic-entropy")]
    let entropy = {
        let _unused = entropy;
        Entropy::deterministic()
    };
    *ENTROPY.lock() = entropy;
    if state() != EntropyState::Ready {
        report();
    }
}

/// The state, after another try if the CPU has not given enough so far.
pub(crate) fn state() -> EntropyState {
    let (before, now) = {
        let mut e = ENTROPY.lock();
        (e.state(), e.poll(clock::rdtsc(), cpu::random_word))
    };
    if before != now {
        report();
    }
    now
}

/// The harness puts this line into the evidence record.
fn report() {
    let e = ENTROPY.lock();
    kprintln!("fzkml-entropy: {}", *e);
}

/// Fill `out`, or do nothing and return false if there is no generator.
pub(crate) fn fill(out: &mut [u8]) -> bool {
    ENTROPY.lock().fill(out, cpu::random_word)
}
