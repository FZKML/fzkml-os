//! The four operators of `fzkos-int-1`, as plain loops. This is the reference
//! for any faster backend, so it is written to be read.

use crate::Values;

/// Why an operator gave up. What it wrote before is no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpError {
    /// The lengths do not belong together.
    Shape,
    /// A value does not fit.
    Overflow,
    /// The shift is over 62.
    Shift,
}

/// `v / 2^shift`, rounded to nearest, a tie to the even neighbour. `None` for a
/// shift over 62.
#[must_use]
pub fn round_shift(v: i64, shift: u32) -> Option<i64> {
    if shift == 0 {
        return Some(v);
    }
    let unit = 1i64.checked_shl(shift).filter(|&u| u > 0)?;
    // Rounded down, so the rest is never negative.
    let (down, rest) = (v >> shift, v & (unit - 1));
    let half = unit / 2;
    let up = rest > half || (rest == half && down & 1 == 1);
    Some(down + i64::from(up))
}

/// `out = x · weights + bias` for each row of `x`. `weights` has a row for each
/// of the inputs, so `inputs` × `outputs` elements; `bias` has `outputs`.
pub fn matmul<X, W, B>(
    x: &X,
    weights: &W,
    bias: &B,
    inputs: usize,
    out: &mut [i32],
) -> Result<(), OpError>
where
    X: Values + ?Sized,
    W: Values + ?Sized,
    B: Values + ?Sized,
{
    let outputs = bias.count();
    if inputs == 0
        || outputs == 0
        || !x.count().is_multiple_of(inputs)
        || inputs.checked_mul(outputs) != Some(weights.count())
        || (x.count() / inputs).checked_mul(outputs) != Some(out.len())
    {
        return Err(OpError::Shape);
    }
    for (row, out) in out.chunks_exact_mut(outputs).enumerate() {
        for (j, out) in out.iter_mut().enumerate() {
            let mut sum = i64::from(bias.at(j).ok_or(OpError::Shape)?);
            for k in 0..inputs {
                let a = x.at(row * inputs + k).ok_or(OpError::Shape)?;
                let w = weights.at(k * outputs + j).ok_or(OpError::Shape)?;
                sum = sum
                    .checked_add(i64::from(a) * i64::from(w))
                    .ok_or(OpError::Overflow)?;
            }
            *out = i32::try_from(sum).map_err(|_| OpError::Overflow)?;
        }
    }
    Ok(())
}

/// Every element through [`round_shift`].
pub fn rescale<X: Values + ?Sized>(x: &X, shift: u32, out: &mut [i32]) -> Result<(), OpError> {
    each(x, out, |v| {
        let v = round_shift(v.into(), shift).ok_or(OpError::Shift)?;
        i32::try_from(v).map_err(|_| OpError::Overflow)
    })
}

/// Every element, but 0 for a negative one.
pub fn relu<X: Values + ?Sized>(x: &X, out: &mut [i32]) -> Result<(), OpError> {
    each(x, out, |v| Ok(v.max(0)))
}

/// For each row of `width` elements, the index of the largest one, the lowest
/// index if there are several.
pub fn argmax<X: Values + ?Sized>(x: &X, width: usize, out: &mut [i32]) -> Result<(), OpError> {
    if width == 0 || width.checked_mul(out.len()) != Some(x.count()) {
        return Err(OpError::Shape);
    }
    for (row, out) in out.iter_mut().enumerate() {
        let mut best = (0, i32::MIN);
        for i in 0..width {
            let v = x.at(row * width + i).ok_or(OpError::Shape)?;
            if v > best.1 {
                best = (i, v);
            }
        }
        *out = i32::try_from(best.0).map_err(|_| OpError::Overflow)?;
    }
    Ok(())
}

fn each<X: Values + ?Sized>(
    x: &X,
    out: &mut [i32],
    f: impl Fn(i32) -> Result<i32, OpError>,
) -> Result<(), OpError> {
    if x.count() != out.len() {
        return Err(OpError::Shape);
    }
    for (i, out) in out.iter_mut().enumerate() {
        *out = f(x.at(i).ok_or(OpError::Shape)?)?;
    }
    Ok(())
}
