//! KOS-304: the dispatcher against ADR 0008, "Syscall convention".

use fzkml_abi::{EntropyState, Error, Syscall};
use fzkml_syscall::Registers;
use fzkml_syscall::fuzz::{Model, WRITABLE, call, run};

fn regs(nr: u64, a: [u64; 6]) -> Registers {
    Registers {
        rax: nr,
        rdi: a[0],
        rsi: a[1],
        rdx: a[2],
        r10: a[3],
        r8: a[4],
        r9: a[5],
    }
}

fn status(m: &mut Model, nr: u64, a: [u64; 6]) -> Error {
    Error::from_code(call(m, regs(nr, a)).rax).unwrap()
}

#[test]
fn unknown_numbers_fail_and_change_nothing() {
    let mut m = Model::new(EntropyState::Ready, Ok([7; 4]));
    let known: Vec<u64> = Syscall::ALL.iter().map(|s| s.code()).collect();
    for nr in (0..=300).chain([1 << 32, (1 << 32) | 72, u64::MAX]) {
        let s = status(&mut m, nr, [1, 2, 3, 4, 5, 6]);
        assert_eq!(s == Error::InvalidSyscall, !known.contains(&nr), "{nr}");
    }
}

#[test]
fn unused_and_too_wide_arguments_fail_first() {
    let mut m = Model::new(EntropyState::Ready, Ok([7; 4]));
    for &s in Syscall::ALL {
        for i in 0..6 {
            let mut a = [0; 6];
            let bits = if i < s.arg_count() { s.arg_bits(i) } else { 0 };
            if bits == 64 {
                continue;
            }
            a[i] = 1 << bits;
            assert_eq!(
                status(&mut m, s.code(), a),
                Error::InvalidArgument,
                "{} a{i}",
                s.name()
            );
        }
    }
}

#[test]
fn results_are_written_on_success_only() {
    let r = regs(Syscall::LogRead.code(), [1, 2, 3, 4, 0, 0]);
    let after = call(&mut Model::new(EntropyState::Ready, Ok([7, 8, 9, 10])), r);
    assert_eq!(after, regs(0, [7, 8, 3, 4, 0, 0]));
    let after = call(
        &mut Model::new(EntropyState::Ready, Err(Error::EmptySlot)),
        r,
    );
    assert_eq!(after, regs(5, [0, 0, 3, 4, 0, 0]));
}

#[test]
fn entropy_checks_length_then_memory_then_state() {
    let nr = Syscall::EntropyGet.code();
    let mut m = Model::new(EntropyState::NotReady, Ok([0; 4]));
    let mut get = |state, addr, len| {
        m.entropy = state;
        let s = status(&mut m, nr, [addr, len, 0, 0, 0, 0]);
        (s, m.effects)
    };
    use EntropyState::{NotReady, Ready, TestDeterministic, Unavailable};
    let ok = WRITABLE.start;
    assert_eq!(get(NotReady, 0, 257), (Error::InvalidArgument, 0));
    assert_eq!(get(Ready, 0, u64::MAX), (Error::InvalidArgument, 0));
    for bad in [0, ok - 1, WRITABLE.end - 255, u64::MAX - 10, 1 << 63] {
        assert_eq!(get(Ready, bad, 256), (Error::InvalidAddress, 0));
        assert_eq!(get(NotReady, bad, 256), (Error::InvalidAddress, 0));
    }
    assert_eq!(get(NotReady, ok, 256), (Error::NotReady, 0));
    assert_eq!(get(Unavailable, ok, 256), (Error::NotReady, 0));
    assert_eq!(get(Ready, ok, 256), (Error::Ok, 2));
    assert_eq!(get(TestDeterministic, WRITABLE.end - 1, 1), (Error::Ok, 2));
}

/// The fuzz target's body on pseudo-random input, so that the properties are
/// checked in every test run and not only when fuzzing.
#[test]
fn fuzz_target_on_random_input() {
    let calls = if cfg!(miri) { 200 } else { 200_000 };
    let mut x = 0x9E37_79B9_7F4A_7C15_u64;
    let data: Vec<u8> = (0..calls * 58)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect();
    run(&data);
    run(&[]);
    run(&data[..57]);
}

#[test]
fn fuzz_corpus() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus");
    let mut n = 0;
    for f in std::fs::read_dir(dir).unwrap() {
        run(&std::fs::read(f.unwrap().path()).unwrap());
        n += 1;
    }
    assert!(n > 0, "the corpus is empty");
}
