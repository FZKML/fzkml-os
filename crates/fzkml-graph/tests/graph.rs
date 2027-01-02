//! Plans and runs against the Python reference, and graphs that must be refused.

use fzkml_graph::{Fault, GraphError, Limits, Plan, Range, RunError, Session, fuzz};
use fzkml_model_format::{self as format, HEADER, OP, Package, TENSOR, TRAILER, Trust};
use sha2::{Digest, Sha256};

const GLYPHS: &[u8] = include_bytes!("vectors/glyphs-v0.fzmodel");
const CASES: &str = include_str!("vectors/glyphs-v0.txt");
const LIMITS: Limits = Limits {
    memory: 1 << 20,
    steps: 1 << 20,
};

fn package(file: &[u8]) -> Package<'_> {
    let digest = Sha256::digest(&file[..file.len() - TRAILER]).into();
    format::read(file, &format::Limits::V1, Trust::Digest(digest)).unwrap()
}

fn numbers(text: &str) -> Vec<i32> {
    text.split(' ').map(|v| v.parse().unwrap()).collect()
}

/// A tensor of a test model.
enum T {
    Const(&'static [u32], u32, Vec<i32>),
    In(&'static [u32], u32, i32, i32),
    Out(&'static [u32], u32),
}

const NONE: u32 = u32::MAX;

/// A model as a file: input first, output last.
fn model(tensors: &[T], ops: &[[u32; 6]]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut table = Vec::new();
    for t in tensors {
        let (kind, dims, scale, min, max) = match t {
            T::Const(d, s, _) => (0, d, s, 0, 0),
            T::In(d, s, min, max) => (1, d, s, *min, *max),
            T::Out(d, s) => (2, d, s, 0, 0),
        };
        table.extend([kind, dims.len() as u8, 0, 0]);
        table.extend(scale.to_le_bytes());
        for i in 0..4 {
            table.extend(dims.get(i).copied().unwrap_or(0).to_le_bytes());
        }
        let at = if kind == 0 { data.len() as u64 } else { 0 };
        table.extend(at.to_le_bytes());
        table.extend([min, max].iter().flat_map(|v: &i32| v.to_le_bytes()));
        if let T::Const(_, _, v) = t {
            data.extend(v.iter().flat_map(|v| v.to_le_bytes()));
        }
    }
    let words = |w: &[u32]| w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>();
    let mut out = b"FZMODEL1\x01\0\0\0\0\0\0\0fzkos-int-1\0\0\0\0\0".to_vec();
    out.extend(words(&[tensors.len() as u32, ops.len() as u32]));
    out.extend((data.len() as u64).to_le_bytes());
    out.extend((1u64 << 20).to_le_bytes());
    out.extend(words(&[0, tensors.len() as u32 - 1]));
    assert_eq!(out.len(), HEADER);
    out.extend(table);
    ops.iter().for_each(|o| out.extend(words(o)));
    assert_eq!(out.len(), HEADER + tensors.len() * TENSOR + ops.len() * OP);
    out.extend(data);
    out.extend([0; TRAILER]);
    out
}

fn refused(tensors: &[T], ops: &[[u32; 6]]) -> GraphError {
    Plan::new(package(&model(tensors, ops)), &LIMITS)
        .map(|_| ())
        .unwrap_err()
}

#[test]
fn every_case_of_the_reference() {
    let plan = Plan::new(package(GLYPHS), &LIMITS).unwrap();
    // Two layers of 32 at once, and the first one's input before that.
    assert_eq!(plan.memory(), 4 * (64 + 32));
    assert_eq!(plan.steps(), 64 * 32 + 32 + 32 + 32 * 10);
    let mut session = Session::new(&plan).unwrap();
    let mut count = 0;
    for line in CASES.lines() {
        let (input, want) = line.split_once('|').unwrap();
        let got = session.run(&numbers(input), || false).unwrap();
        assert_eq!(got, numbers(want));
        // What the plan says of the values holds.
        let r = plan.range(8).unwrap();
        assert!(got.iter().all(|v| (r.min..=r.max).contains(v)));
        count += 1;
    }
    assert_eq!(count, 32);
}

#[test]
fn a_run_checks_its_input_and_stops_when_told() {
    let plan = Plan::new(package(GLYPHS), &LIMITS).unwrap();
    let mut s = Session::new(&plan).unwrap();
    let mut x = [3; 64];
    let good = s.run(&x, || false).unwrap().to_vec();
    assert_eq!(s.run(&x[..63], || false), Err(RunError::InputLength));
    assert_eq!(s.run(&[0; 65], || false), Err(RunError::InputLength));
    for bad in [-1, 17, i32::MIN, i32::MAX] {
        x[63] = bad;
        assert_eq!(s.run(&x, || false), Err(RunError::InputRange(63)));
    }
    x[63] = 3;
    for n in 0..4 {
        let mut asked = 0;
        let stop = || {
            asked += 1;
            asked > n
        };
        assert_eq!(s.run(&x, stop), Err(RunError::Stopped(n)));
    }
    // None of that is in the next result.
    assert_eq!(s.run(&x, || false).unwrap(), good);
    s.clear();
    assert_eq!(s.run(&x, || false).unwrap(), good);
}

#[test]
fn limits_are_checked_before_a_run() {
    let p = package(GLYPHS);
    let plan = |memory, steps| Plan::new(p, &Limits { memory, steps }).map(|_| ());
    assert_eq!(plan(384, 2432), Ok(()));
    assert_eq!(plan(383, 2432), Err(GraphError::Memory(384)));
    assert_eq!(plan(384, 2431), Err(GraphError::Steps(2432)));
    // The package's own word counts too.
    let mut file = GLYPHS.to_vec();
    file[48..56].copy_from_slice(&383u64.to_le_bytes());
    let r = Plan::new(package(&file), &LIMITS).map(|_| ());
    assert_eq!(r, Err(GraphError::Memory(384)));
}

/// `x · [w] + [b]`, for one value from `min` to `max`.
fn product(min: i32, max: i32, w: i32, b: i32) -> Vec<u8> {
    let tensors = [
        T::In(&[1, 1], 0, min, max),
        T::Const(&[1, 1], 0, vec![w]),
        T::Const(&[1], 0, vec![b]),
        T::Out(&[1, 1], 0),
    ];
    model(&tensors, &[[1, 0, 1, 2, 3, 0]])
}

#[test]
fn a_graph_that_could_overflow_is_refused_and_no_other() {
    // The bounds are reached exactly, and one more is too much.
    for (min, max, w, b, want) in [
        (0, 1 << 20, 2047, 1048575, Some((1048575, i32::MAX))),
        (0, 1 << 20, 2047, 1048576, None),
        (-(1 << 20), 0, 2048, 0, Some((i32::MIN, 0))),
        (-(1 << 20), 0, 2048, -1, None),
        (-3, 5, -7, 1, Some((-34, 22))),
        (i32::MIN, i32::MAX, 1, 0, Some((i32::MIN, i32::MAX))),
        (i32::MIN, 0, -1, 0, None),
        (i32::MIN, 0, -1, -1, Some((-1, i32::MAX))),
    ] {
        let file = product(min, max, w, b);
        let plan = Plan::new(package(&file), &LIMITS);
        let Some((least, most)) = want else {
            let e = plan.map(|_| ()).unwrap_err();
            assert_eq!(e, GraphError::Op(0, Fault::Overflow), "{min} {max} {w} {b}");
            continue;
        };
        let plan = plan.unwrap();
        let r = Range {
            min: least,
            max: most,
        };
        assert_eq!(plan.range(3), Some(r));
        // Both ends are values that really occur.
        let mut s = Session::new(&plan).unwrap();
        let mut ends = [min, max].map(|x| s.run(&[x], || false).unwrap()[0]);
        ends.sort_unstable();
        assert_eq!(ends, [least, most]);
    }
}

#[test]
fn a_sum_beyond_64_bits_on_the_way_is_refused() {
    // The result is always 0, but adding from the left reaches 4 * 2^62.
    let mut w = vec![i32::MIN; 4];
    w.extend([i32::MAX; 4]);
    let tensors = [
        T::In(&[1, 8], 0, i32::MIN, i32::MIN),
        T::Const(&[8, 1], 0, w),
        T::Const(&[1], 0, vec![0]),
        T::Out(&[1, 1], 0),
    ];
    let e = refused(&tensors, &[[1, 0, 1, 2, 3, 0]]);
    assert_eq!(e, GraphError::Op(0, Fault::Overflow));
}

#[test]
fn operations_have_to_make_sense_together() {
    use Fault::{Order, Output, Scale, Shape};
    let x = || T::In(&[2, 3], 4, -5, 5);
    let relu = |x, out| [3, x, NONE, NONE, out, 0];
    let rescale = |x, out, shift| [2, x, NONE, NONE, out, shift];
    let argmax = |x, out| [4, x, NONE, NONE, out, 0];
    let same = || T::Out(&[2, 3], 4);
    let op = GraphError::Op;

    // Order: read before written, itself, written twice, or over the input.
    let two = [x(), same(), same()];
    assert_eq!(refused(&two, &[relu(1, 2), relu(0, 1)]), op(0, Order));
    assert_eq!(refused(&two, &[relu(1, 1), relu(1, 2)]), op(0, Order));
    assert_eq!(refused(&two, &[relu(0, 1), relu(0, 1)]), op(1, Output));
    assert_eq!(refused(&two, &[relu(0, 0), relu(0, 2)]), op(0, Output));
    // Something nobody writes, or nobody reads.
    assert_eq!(refused(&two, &[relu(0, 2)]), GraphError::Unused(1));
    let ops = [relu(0, 1), relu(0, 2)];
    assert_eq!(refused(&two, &ops), GraphError::Unused(1));
    let ends_in_constant = [x(), same(), T::Const(&[1], 0, vec![1])];
    assert_eq!(
        refused(&ends_in_constant, &[relu(0, 1)]),
        GraphError::Unused(1)
    );
    let only_constant = [x(), T::Const(&[1], 0, vec![1])];
    assert_eq!(refused(&only_constant, &[relu(1, 0)]), op(0, Output));

    // Shapes and scales.
    let one = |t| [x(), t];
    let refused_one = |t, o| refused(&one(t), &[o]);
    assert_eq!(refused_one(T::Out(&[3, 2], 4), relu(0, 1)), op(0, Shape));
    assert_eq!(refused_one(T::Out(&[6], 4), relu(0, 1)), op(0, Shape));
    assert_eq!(refused_one(T::Out(&[2, 3], 3), relu(0, 1)), op(0, Scale));
    let r = refused_one(T::Out(&[2, 3], 1), rescale(0, 1, 4));
    assert_eq!(r, op(0, Scale));
    assert_eq!(refused_one(T::Out(&[2, 1], 0), argmax(0, 1)), op(0, Shape));
    assert_eq!(refused_one(T::Out(&[3], 0), argmax(0, 1)), op(0, Shape));
    assert_eq!(refused_one(T::Out(&[2], 4), argmax(0, 1)), op(0, Scale));

    let layer = |w: T, b: T, out: T| refused(&[x(), w, b, out], &[[1, 0, 1, 2, 3, 0]]);
    let w = |d, s| T::Const(d, s, vec![1; d.iter().product::<u32>() as usize]);
    let out = || T::Out(&[2, 4], 6);
    assert_eq!(layer(w(&[4, 3], 2), w(&[4], 6), out()), op(0, Shape));
    assert_eq!(layer(w(&[3, 4], 2), w(&[3], 6), out()), op(0, Shape));
    assert_eq!(layer(w(&[3, 4], 2), w(&[4, 1], 6), out()), op(0, Shape));
    assert_eq!(layer(w(&[3, 4], 2), w(&[4], 5), out()), op(0, Scale));
    assert_eq!(layer(w(&[3, 4], 3), w(&[4], 7), out()), op(0, Scale));
    // A product of two results.
    let t = [x(), T::Out(&[2, 3], 4), w(&[3], 8), T::Out(&[2, 3], 8)];
    let ops = [relu(0, 1), [1, 0, 1, 2, 3, 0]];
    assert_eq!(refused(&t, &ops), op(1, Shape));
    // And one that is right, so that the others fail for their own reason.
    let good = [x(), w(&[3, 4], 2), w(&[4], 6), out()];
    let file = model(&good, &[[1, 0, 1, 2, 3, 0]]);
    assert!(Plan::new(package(&file), &LIMITS).is_ok());
}

#[test]
fn memory_is_shared_but_never_while_it_is_needed() {
    // Eight steps in a row need two tensors at a time. A branch that is read at
    // the end keeps its place.
    let mut tensors = vec![T::In(&[1, 10], 0, -9, 9)];
    let mut ops = Vec::new();
    for i in 0..8u32 {
        tensors.push(T::Out(&[1, 10], 0));
        ops.push([3, i, NONE, NONE, i + 1, 0]);
    }
    let file = model(&tensors, &ops);
    let plan = Plan::new(package(&file), &LIMITS).unwrap();
    assert_eq!(plan.memory(), 4 * 20);
    let x = [-9, 1, -1, 0, 9, 5, -5, 2, 0, -2];
    let mut s = Session::new(&plan).unwrap();
    let want = x.map(|v: i32| v.max(0));
    assert_eq!(s.run(&x, || false).unwrap(), want);
}

#[test]
fn the_fuzz_target_holds_on_changed_files() {
    let cases: u64 = std::env::var("FZKML_PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    let mut state = 0x604_u64;
    let mut below = |n: usize| {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as usize % n
    };
    let small = include_bytes!("corpus/small.fzmodel");
    fuzz::run(small);
    let mut planned = 0;
    for _ in 0..cases {
        let mut v = small.to_vec();
        for _ in 0..1 + below(3) {
            // Mostly weights and ranges: a change elsewhere is refused early.
            let at = if below(2) == 0 {
                v.len() - TRAILER - 1 - below(36)
            } else {
                below(v.len())
            };
            v[at] = [v[at] ^ (1 << below(8)), 0x7F, 0x80, below(256) as u8][below(4)];
        }
        fuzz::run(&v);
        let digest = Sha256::digest(&v[..v.len() - TRAILER]).into();
        let p = format::read(&v, &format::Limits::V1, Trust::Digest(digest));
        planned += u32::from(p.is_ok_and(|p| Plan::new(p, &LIMITS).is_ok()));
    }
    // Both happen often enough to mean something.
    let cases = cases as u32;
    assert!(
        (cases / 20..cases / 20 * 19).contains(&planned),
        "{planned}"
    );
}
