//! Which sources make the generator ready, and what it does before.

use fzkml_abi::EntropyState::{NotReady, Ready, TestDeterministic, Unavailable};
use fzkml_entropy::{Entropy, Instruction, WORDS};

const SEED: Option<[u8; 32]> = Some([7; 32]);

/// A good source: other words each time, from `start` on.
fn good(start: u64) -> impl FnMut(Instruction) -> Option<u64> {
    let mut n = start;
    move |_| {
        n += 1;
        Some(n.wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }
}

fn never(_: Instruction) -> Option<u64> {
    None
}

fn output(e: &mut Entropy) -> [u8; 32] {
    let mut out = [0; 32];
    assert!(e.fill(&mut out, never));
    out
}

#[track_caller]
fn refuses(e: &mut Entropy) {
    let mut out = [0xAA; 32];
    assert!(!e.fill(&mut out, good(0)));
    assert_eq!(out, [0xAA; 32]);
}

#[test]
fn prefers_rdseed() {
    assert_eq!(Instruction::choose(true, true), Some(Instruction::Seed));
    assert_eq!(Instruction::choose(true, false), Some(Instruction::Seed));
    assert_eq!(Instruction::choose(false, true), Some(Instruction::Rand));
    assert_eq!(Instruction::choose(false, false), None);
}

#[test]
fn without_a_source_it_never_is_ready() {
    let mut e = Entropy::new(None, None);
    for _ in 0..3 {
        assert_eq!(e.poll(1, good(0)), Unavailable);
        refuses(&mut e);
    }
    assert_eq!(e.to_string(), "Unavailable none");
}

#[test]
fn the_cpu_must_give_every_word() {
    let mut e = Entropy::new(Some(Instruction::Rand), None);
    assert_eq!(e.state(), NotReady);
    refuses(&mut e);
    let mut source = good(0);
    // One word at each attempt.
    for _ in 1..WORDS {
        let mut left = 1;
        let state = e.poll(1, |i| {
            assert_eq!(i, Instruction::Rand);
            left -= 1;
            if left == 0 { source(i) } else { None }
        });
        assert_eq!(state, NotReady);
        assert_eq!(e.to_string(), "NotReady none");
        refuses(&mut e);
    }
    assert_eq!(e.poll(1, &mut source), Ready);
    assert_eq!(e.to_string(), "Ready rdrand");
    // Ready stays, whatever the source does now.
    assert_eq!(e.poll(1, never), Ready);
    assert_ne!(output(&mut e), output(&mut e));
}

#[test]
fn a_broken_source_gives_nothing() {
    for stuck in [0, 1, u64::MAX] {
        let mut e = Entropy::new(Some(Instruction::Seed), None);
        for _ in 0..10 {
            assert_eq!(e.poll(1, |_| Some(stuck)), NotReady);
        }
        refuses(&mut e);
    }
    // It breaks just before the end: what came before does not count.
    let mut e = Entropy::new(Some(Instruction::Seed), None);
    let mut n = 0;
    let state = e.poll(1, |_| {
        n += 1;
        (n <= WORDS as u64 + 1).then(|| n.min(WORDS as u64 - 1))
    });
    assert_eq!(state, NotReady);
    // And what comes when it works again does.
    assert_eq!(e.poll(1, good(0)), Ready);
}

#[test]
fn a_firmware_seed_is_enough_and_is_mixed_in() {
    let mut e = Entropy::new(None, SEED);
    assert_eq!(e.state(), NotReady);
    refuses(&mut e);
    assert_eq!(e.poll(1, never), Ready);
    assert_eq!(e.to_string(), "Ready firmware");
    // With a CPU that does not deliver, too.
    let mut f = Entropy::new(Some(Instruction::Seed), SEED);
    assert_eq!(f.poll(1, never), Ready);
    assert_eq!(f.to_string(), "Ready firmware");
    assert_eq!(output(&mut e), output(&mut f));

    let ready = |firmware, start, tag| {
        let mut e = Entropy::new(Some(Instruction::Seed), firmware);
        assert_eq!(e.poll(tag, good(start)), Ready);
        (e.to_string(), output(&mut e))
    };
    let (name, first) = ready(SEED, 0, 1);
    assert_eq!(name, "Ready rdseed+firmware");
    assert_eq!(ready(SEED, 0, 1).1, first);
    // Each input matters.
    assert_ne!(ready(Some([8; 32]), 0, 1).1, first);
    assert_ne!(ready(None, 0, 1).1, first);
    assert_ne!(ready(SEED, 9, 1).1, first);
    assert_ne!(ready(SEED, 0, 2).1, first);
}

#[test]
fn requests_mix_in_what_the_cpu_has() {
    let new = || {
        let mut e = Entropy::new(Some(Instruction::Seed), None);
        e.poll(1, good(0));
        e
    };
    let (mut a, mut b) = (new(), new());
    let mut out = [[0; 32]; 2];
    assert!(a.fill(&mut out[0], good(5)) && b.fill(&mut out[1], good(6)));
    assert_ne!(out[0], out[1]);
    assert_ne!(output(&mut a), output(&mut b));
}

#[test]
fn the_test_generator_repeats_and_says_what_it_is() {
    let (mut a, mut b) = (Entropy::deterministic(), Entropy::deterministic());
    assert_eq!(a.poll(1, good(0)), TestDeterministic);
    assert_eq!(b.poll(2, good(9)), TestDeterministic);
    assert_eq!(a.to_string(), "TestDeterministic fixed-seed");
    let mut out = [[0; 32]; 2];
    assert!(a.fill(&mut out[0], good(5)) && b.fill(&mut out[1], good(6)));
    assert_eq!(out[0], out[1]);
    assert_eq!(output(&mut a), output(&mut b));
    assert_ne!(output(&mut a), out[0]);
}
