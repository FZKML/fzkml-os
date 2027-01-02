//! The reader against files the Python writer made, and against files that are
//! wrong in one place each.

use std::cell::RefCell;

use fzkml_model_format::{
    Action, FormatError, HEADER, Judge, Kind, Limits, OP, TENSOR, TRAILER, Trust, fuzz, read,
};
use sha2::{Digest, Sha256};

const GLYPHS: &[u8] = include_bytes!("../../fzkml-graph/tests/vectors/glyphs-v0.fzmodel");

fn digest(file: &[u8]) -> [u8; 32] {
    Sha256::digest(&file[..file.len() - TRAILER]).into()
}

/// Read a file by its own digest, so that the later checks are reached.
fn check(file: &[u8]) -> Result<(), FormatError> {
    read(file, &Limits::V1, Trust::Digest(digest(file))).map(|_| ())
}

fn with(at: usize, bytes: &[u8]) -> Vec<u8> {
    let mut v = GLYPHS.to_vec();
    v[at..at + bytes.len()].copy_from_slice(bytes);
    v
}

fn tensor(i: usize, at: usize) -> usize {
    HEADER + i * TENSOR + at
}

fn op(i: usize, at: usize) -> usize {
    tensor(9, 0) + i * OP + at
}

#[test]
fn a_file_of_the_python_writer() {
    let p = read(GLYPHS, &Limits::V1, Trust::Digest(digest(GLYPHS))).unwrap();
    assert_eq!((p.input, p.output, p.working_memory), (0, 8, 4096));
    let t: Vec<_> = p.tensors().collect();
    assert_eq!(t.len(), 9);
    assert_eq!(t[0].kind, Kind::Input { min: 0, max: 16 });
    assert_eq!((t[1].shape.dims(), t[1].scale), (&[64, 32][..], 4));
    assert_eq!(t[8].kind, Kind::Computed);
    let constants: usize = t
        .iter()
        .filter_map(|t| match t.kind {
            Kind::Constant(v) => Some(v.iter().count()),
            _ => None,
        })
        .sum();
    assert_eq!(constants, 2410);
    let ops: Vec<_> = p.ops().map(|o| (o.action, o.out)).collect();
    let product = |x, weights, bias| Action::MatMul { x, weights, bias };
    let want = [
        (product(0, 1, 2), 3),
        (Action::Rescale { x: 3, shift: 4 }, 4),
        (Action::Relu { x: 4 }, 5),
        (product(5, 6, 7), 8),
    ];
    assert_eq!(ops, want);
}

#[test]
fn every_field_is_checked() {
    use FormatError as E;
    let none = &u32::MAX.to_le_bytes();
    let cases: &[(usize, &[u8], E)] = &[
        (0, b"G", E::Magic),
        (8, &[2], E::Version),
        (16, b"x", E::Version),
        (31, &[1], E::Version),
        (12, &[1], E::Reserved),
        (32, &[0], E::Count),
        (32, &[1, 1], E::Count),
        (32, none, E::Count),
        (36, &[0], E::Count),
        (36, &[1, 1], E::Count),
        (48, &[1, 0, 0, 4], E::WorkingMemory),
        (55, &[1], E::WorkingMemory),
        (32, &[10], E::Size),
        (36, &[3], E::Size),
        (40, &[0], E::Size),
        (47, &[0xFF], E::Size),
        (56, &[9], E::Ends),
        (60, none, E::Ends),
        (60, &[0], E::Ends),
        // The header names another tensor as the input than the one that is.
        (56, &[3], E::Tensor(0)),
        // Tensors: kind, dimensions, zeroes, scale, sizes, place, range.
        (tensor(3, 0), &[3], E::Tensor(3)),
        (tensor(3, 0), &[1], E::Tensor(3)),
        (tensor(3, 0), &[0], E::Tensor(3)),
        (tensor(3, 1), &[0], E::Tensor(3)),
        (tensor(3, 1), &[5], E::Tensor(3)),
        (tensor(3, 2), &[1], E::Tensor(3)),
        (tensor(3, 4), &[32], E::Tensor(3)),
        (tensor(3, 8), &[0], E::Tensor(3)),
        (tensor(3, 16), &[1], E::Tensor(3)),
        (tensor(3, 8), &[0xFF; 8], E::Tensor(3)),
        (tensor(3, 24), &[1], E::Tensor(3)),
        (tensor(3, 32), &[1], E::Tensor(3)),
        (tensor(1, 24), &[4], E::Tensor(1)),
        (tensor(2, 24), &[0, 0], E::Tensor(2)),
        (tensor(2, 24), &[0xFF; 8], E::Tensor(2)),
        (tensor(7, 8), &[11], E::Tensor(7)),
        (tensor(1, 36), &[1], E::Tensor(1)),
        (tensor(0, 32), &[17], E::Tensor(0)),
        (tensor(0, 24), &[4], E::Tensor(0)),
        // One element less leaves four bytes.
        (tensor(7, 8), &[9], E::Data),
        // Operations: code, inputs, unused inputs, output, number.
        (op(0, 0), &[0], E::Op(0)),
        (op(0, 0), &[5], E::Op(0)),
        (op(0, 4), &[9], E::Op(0)),
        (op(0, 8), none, E::Op(0)),
        (op(0, 12), none, E::Op(0)),
        (op(0, 20), &[1], E::Op(0)),
        (op(1, 4), none, E::Op(1)),
        (op(1, 8), &[0; 4], E::Op(1)),
        (op(1, 16), &[9], E::Op(1)),
        (op(1, 20), &[0], E::Op(1)),
        (op(1, 20), &[32], E::Op(1)),
        (op(2, 20), &[1], E::Op(2)),
    ];
    for &(at, bytes, want) in cases {
        assert_eq!(check(&with(at, bytes)), Err(want), "{bytes:?} at {at}");
    }
}

#[test]
fn sizes_are_exact_and_limits_hold() {
    use FormatError as E;
    for n in 0..HEADER + TRAILER {
        let r = read(&GLYPHS[..n], &Limits::V1, Trust::Digest([0; 32]));
        assert_eq!(r.err(), Some(E::Truncated));
    }
    for n in [HEADER + TRAILER, GLYPHS.len() - 1] {
        assert_eq!(check(&GLYPHS[..n]), Err(E::Size), "{n}");
    }
    assert_eq!(check(&[GLYPHS, &[0]].concat()), Err(E::Size));

    let trust = || Trust::Digest(digest(GLYPHS));
    let exact = Limits {
        file: GLYPHS.len(),
        tensors: 9,
        ops: 4,
        working_memory: 4096,
    };
    assert!(read(GLYPHS, &exact, trust()).is_ok());
    #[rustfmt::skip]
    let less = [
        (Limits { file: exact.file - 1, ..exact }, E::TooLarge),
        (Limits { tensors: 8, ..exact }, E::Count),
        (Limits { ops: 3, ..exact }, E::Count),
        (Limits { working_memory: 4095, ..exact }, E::WorkingMemory),
    ];
    for (limits, want) in less {
        assert_eq!(read(GLYPHS, &limits, trust()).err(), Some(want));
    }
}

/// Knows one signature, and remembers what it was asked.
struct Known(RefCell<Vec<[u8; 32]>>);

impl Judge for Known {
    fn accepts(&self, key_id: &[u8; 32], digest: &[u8; 32], signature: &[u8; 64]) -> bool {
        self.0.borrow_mut().push(*digest);
        *key_id == [1; 32] && *signature == [2; 64]
    }
}

#[test]
fn a_file_needs_a_reason_to_be_believed() {
    use FormatError as E;
    let judge = Known(RefCell::default());
    let good = [&GLYPHS[..GLYPHS.len() - TRAILER], &[1; 32], &[2; 64]].concat();
    let d = digest(GLYPHS);
    let limits = &Limits::V1;
    assert_eq!(
        read(&good, limits, Trust::Signature(&judge))
            .unwrap()
            .digest,
        d
    );
    assert!(read(&good, limits, Trust::Both(d, &judge)).is_ok());
    assert_eq!(judge.0.take(), [d, d]);

    let unsigned = |t| read(GLYPHS, limits, t).err();
    assert_eq!(unsigned(Trust::Signature(&judge)), Some(E::Signature));
    assert_eq!(unsigned(Trust::Both(d, &judge)), Some(E::Signature));
    assert_eq!(unsigned(Trust::Digest([0; 32])), Some(E::Digest));
    judge.0.take();
    // The digest decides first, and either decides before the tables are read.
    assert_eq!(unsigned(Trust::Both([0; 32], &judge)), Some(E::Digest));
    assert_eq!(judge.0.take(), [[0; 32]; 0]);
    let bad = with(tensor(3, 0), &[9]);
    assert_eq!(read(&bad, limits, Trust::Digest(d)).err(), Some(E::Digest));
    assert_eq!(
        read(&bad, limits, Trust::Signature(&judge)).err(),
        Some(E::Signature)
    );
    // Every bit before the trailer is in the digest.
    for at in (0..GLYPHS.len() - TRAILER).step_by(97) {
        let bad = with(at, &[GLYPHS[at] ^ 1]);
        assert_ne!(digest(&bad), d, "{at}");
    }
}

#[test]
fn the_fuzz_target_holds_on_changed_files() {
    let cases: u64 = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    let mut state = 0x603_u64;
    let mut below = |n: usize| {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as usize % n
    };
    let small = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../fzkml-graph/tests/corpus/small.fzmodel"
    ))
    .unwrap();
    fuzz::run(&small);
    let mut accepted = 0;
    for _ in 0..cases {
        let mut v = small.clone();
        for _ in 0..1 + below(3) {
            let at = below(v.len());
            match below(5) {
                0 => v[at] ^= 1 << below(8),
                1 => v[at] = [0, 1, 2, 4, 0xFF][below(5)],
                2 => {
                    let from = below(v.len());
                    let n = below(40).min(v.len() - from).min(v.len() - at);
                    v.copy_within(from..from + n, at);
                }
                3 => v.truncate(at.max(1)),
                _ => v.insert(at, below(256) as u8),
            }
        }
        fuzz::run(&v);
        accepted += u32::from(v.len() > TRAILER && check(&v).is_ok());
    }
    assert!(accepted > 0, "no change left a file valid");
}
