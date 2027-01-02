//! The operators against vectors that `tools/ai/make_vectors.py` made with the
//! Python reference, and the rules that vectors cannot show.

use fzkml_tensor::{
    MAX_ELEMENTS, OpError, Packed, Shape, ShapeError, Tensor, TensorError, Values, argmax, matmul,
    relu, rescale, round_shift,
};

const VECTORS: &str = include_str!("vectors/ops.txt");

fn numbers(text: &str) -> Vec<i32> {
    text.split(' ').map(|v| v.parse().unwrap()).collect()
}

#[test]
fn every_vector_of_the_reference() {
    let mut seen = [0; 4];
    for line in VECTORS.lines() {
        let [name, number, inputs, want] = line.split('|').collect::<Vec<_>>()[..] else {
            panic!("{line}");
        };
        let number: usize = number.parse().unwrap();
        let inputs: Vec<_> = inputs.split(';').map(numbers).collect();
        // The same from memory and as it would be in a file, at an odd address.
        let bytes: Vec<Vec<u8>> = inputs
            .iter()
            .map(|v| {
                [0].into_iter()
                    .chain(v.iter().flat_map(|v| v.to_le_bytes()))
                    .collect()
            })
            .collect();
        let packed: Vec<_> = bytes
            .iter()
            .map(|b| Packed::new(&b[1..]).unwrap())
            .collect();
        let x = &inputs[0][..];
        let (which, got) = match name {
            "rescale" => {
                let mut out = vec![7; x.len()];
                (0, rescale(x, number as u32, &mut out).map(|()| out))
            }
            "relu" => {
                let mut out = vec![7; x.len()];
                (1, relu(&packed[0], &mut out).map(|()| out))
            }
            "argmax" => {
                let mut out = vec![7; x.len() / number];
                (2, argmax(x, number, &mut out).map(|()| out))
            }
            "matmul" => {
                let (w, b) = (&inputs[1][..], &inputs[2][..]);
                let mut out = vec![7; x.len() / number * b.len()];
                let r = matmul(x, w, b, number, &mut out).map(|()| out.clone());
                let mut again = out.clone();
                let from_file = matmul(&packed[0], &packed[1], &packed[2], number, &mut again);
                assert_eq!(from_file.map(|()| again), r, "{line}");
                (3, r)
            }
            _ => panic!("{line}"),
        };
        seen[which] += 1;
        let want = (want != "!")
            .then(|| numbers(want))
            .ok_or(OpError::Overflow);
        assert_eq!(got, want, "{line}");
    }
    assert_eq!(seen, [42, 1, 5, 68]);
}

#[test]
fn rounding_is_what_its_definition_says() {
    // For every value near zero: no neighbour is closer, and a tie is even.
    for shift in 1..=8 {
        let unit = 1i64 << shift;
        for v in -2000..=2000i64 {
            let r = round_shift(v, shift).unwrap();
            let off = (v - r * unit).abs();
            assert!(2 * off <= unit, "{v} {shift}");
            assert!(2 * off < unit || r % 2 == 0, "{v} {shift}");
        }
    }
    assert_eq!(round_shift(i64::MIN, 0), Some(i64::MIN));
    assert_eq!(round_shift(i64::MIN, 62), Some(-2));
    assert_eq!(round_shift(i64::MAX, 62), Some(2));
    assert_eq!(round_shift(1, 63), None);
    assert_eq!(round_shift(1, u32::MAX), None);
    let mut out = [0];
    assert_eq!(rescale(&[1][..], 63, &mut out), Err(OpError::Shift));
}

#[test]
fn lengths_that_do_not_belong_together_are_refused() {
    let v = [0; 12];
    let mut out = [0; 12];
    for (x, w, b, k, o) in [
        (4, 4, 2, 0, 4),
        (4, 4, 0, 2, 4),
        (5, 4, 2, 2, 4),
        (4, 5, 2, 2, 4),
        (4, 4, 2, 2, 5),
        (4, 4, 2, usize::MAX, 4),
    ] {
        let r = matmul(&v[..x], &v[..w], &v[..b], k, &mut out[..o]);
        assert_eq!(r, Err(OpError::Shape), "{x} {w} {b} {k} {o}");
    }
    assert_eq!(matmul(&v[..4], &v[..4], &v[..2], 2, &mut out[..4]), Ok(()));
    assert_eq!(relu(&v[..3], &mut out[..4]), Err(OpError::Shape));
    assert_eq!(rescale(&v[..3], 1, &mut out[..2]), Err(OpError::Shape));
    for (x, width, o) in [(4, 0, 0), (4, 3, 1), (4, 2, 1), (4, usize::MAX, 2)] {
        let r = argmax(&v[..x], width, &mut out[..o]);
        assert_eq!(r, Err(OpError::Shape), "{x} {width} {o}");
    }
}

#[test]
fn shapes_and_tensors_are_bounded() {
    assert_eq!(Shape::new(&[]), Err(ShapeError::Rank));
    assert_eq!(Shape::new(&[1; 5]), Err(ShapeError::Rank));
    assert_eq!(Shape::new(&[3, 0]), Err(ShapeError::Empty));
    assert_eq!(Shape::new(&[MAX_ELEMENTS + 1]), Err(ShapeError::TooLarge));
    assert_eq!(Shape::new(&[1 << 32; 4]), Err(ShapeError::TooLarge));
    assert_eq!(
        Shape::new(&[MAX_ELEMENTS]).unwrap().elements(),
        MAX_ELEMENTS
    );
    let s = Shape::new(&[2, 3]).unwrap();
    assert_eq!((s.dims(), s.elements()), (&[2, 3][..], 6));
    assert_ne!(s, Shape::new(&[2, 3, 1]).unwrap());
    assert_eq!(Tensor::zeroed(s, 5), Err(TensorError::OverLimit));
    let mut t = Tensor::zeroed(s, 6).unwrap();
    t.data_mut()[5] = 4;
    assert_eq!((t.shape(), t.data()), (&s, &[0, 0, 0, 0, 0, 4][..]));
    assert_eq!(Packed::new(&[0; 5]), None);
    assert_eq!(Packed::new(&[1, 0, 0, 0]).unwrap().at(1), None);
}
