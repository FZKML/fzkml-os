use alloc::vec::Vec;

use fzkml_model_format::{Action, Kind, Package, Tensor};
use fzkml_tensor::{Values, round_shift};

/// What the service allows, whatever the package declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Bytes of working memory.
    pub memory: u64,
    /// Steps of a run: products, and elements any other operation reads.
    pub steps: u64,
}

/// What is wrong with an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// It reads a tensor that does not exist yet.
    Order,
    /// It writes a tensor that another one has written, or that is no result.
    Output,
    /// The shapes do not belong together.
    Shape,
    /// The scales do not belong together.
    Scale,
    /// For some allowed input, a value could be out of range.
    Overflow,
}

/// Why there is no plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphError {
    /// This operation is wrong.
    Op(usize, Fault),
    /// The model's output is no result of an operation.
    Output,
    /// This tensor is never written, or nothing reads it.
    Unused(usize),
    /// A run needs this many bytes, more than the package declares or the
    /// service allows.
    Memory(u64),
    /// A run takes this many steps, more than the service allows.
    Steps(u64),
    /// There is no memory for the plan itself.
    NoMemory,
}

/// The values a tensor can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    /// The least.
    pub min: i32,
    /// The greatest.
    pub max: i32,
}

impl Range {
    fn new(min: i64, max: i64) -> Option<Range> {
        Some(Range {
            min: i32::try_from(min).ok()?,
            max: i32::try_from(max).ok()?,
        })
    }
}

/// A tensor's place in working memory, in elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) at: usize,
    pub(crate) len: usize,
    /// The first operation during which it exists, and the last.
    from: usize,
    to: usize,
}

/// A graph that can run.
#[derive(Debug)]
pub struct Plan<'a> {
    pub(crate) package: Package<'a>,
    pub(crate) tensors: Vec<Tensor<'a>>,
    ranges: Vec<Option<Range>>,
    pub(crate) places: Vec<Option<Place>>,
    elements: usize,
    steps: u64,
}

impl<'a> Plan<'a> {
    /// Check `package` and plan its run. The package's own limit on working memory
    /// holds as well as `limits`.
    pub fn new(package: Package<'a>, limits: &Limits) -> Result<Plan<'a>, GraphError> {
        // At most 65,535 tensors, and as a rule 256.
        let count = package.tensors().len();
        let mut tensors = reserved(count)?;
        tensors.extend(package.tensors());
        let mut plan = Plan {
            ranges: filled(count)?,
            places: filled(count)?,
            package,
            tensors,
            elements: 0,
            steps: 0,
        };
        let mut read = filled(count)?;
        plan.check(&mut read)?;
        if plan.steps > limits.steps {
            return Err(GraphError::Steps(plan.steps));
        }
        plan.place(&read)?;
        let bytes = plan.memory();
        if bytes > limits.memory.min(package.working_memory) {
            return Err(GraphError::Memory(bytes));
        }
        Ok(plan)
    }

    /// Bytes of working memory a run needs, all of it at once.
    #[must_use]
    pub fn memory(&self) -> u64 {
        4 * self.elements as u64
    }

    /// Elements of working memory.
    pub(crate) fn elements(&self) -> usize {
        self.elements
    }

    /// Steps of a run, whatever the input.
    #[must_use]
    pub fn steps(&self) -> u64 {
        self.steps
    }

    /// The values tensor `i` can have. `None` if there is no such tensor.
    #[must_use]
    pub fn range(&self, i: usize) -> Option<Range> {
        *self.ranges.get(i)?
    }

    /// Every rule but the limits: order, shapes, scales, values. `read` gets the
    /// last operation that reads each tensor.
    fn check(&mut self, read: &mut [Option<usize>]) -> Result<(), GraphError> {
        for (i, t) in self.tensors.iter().enumerate() {
            self.ranges[i] =
                match t.kind {
                    // Its values are looked at where they are used.
                    Kind::Constant(values) => values
                        .iter()
                        .map(|v| Range { min: v, max: v })
                        .reduce(|a, b| Range {
                            min: a.min.min(b.min),
                            max: a.max.max(b.max),
                        }),
                    Kind::Input { min, max } => Some(Range { min, max }),
                    Kind::Computed => None,
                };
        }
        for (n, op) in self.package.ops().enumerate() {
            let fault = |f| GraphError::Op(n, f);
            let out = self.tensors[op.out];
            if out.kind != Kind::Computed || self.ranges[op.out].is_some() {
                return Err(fault(Fault::Output));
            }
            let (x, others) = match op.action {
                Action::MatMul { x, weights, bias } => (x, Some([weights, bias])),
                Action::Rescale { x, .. } | Action::Relu { x } | Action::ArgMax { x } => (x, None),
            };
            for i in [x].into_iter().chain(others.into_iter().flatten()) {
                if self.ranges[i].is_none() {
                    return Err(fault(Fault::Order));
                }
                read[i] = Some(n);
            }
            let (range, steps) = self.apply(op.action, x, &out).map_err(fault)?;
            self.ranges[op.out] = Some(range);
            // At most 2^44 for each of at most 65,535 operations.
            self.steps += steps;
        }
        for (i, read) in read.iter_mut().enumerate() {
            if i == self.package.output {
                if self.tensors[i].kind != Kind::Computed {
                    return Err(GraphError::Output);
                }
                // It stays until the end.
                *read = Some(self.package.ops().len());
            }
            if read.is_none() || self.ranges[i].is_none() {
                return Err(GraphError::Unused(i));
            }
        }
        Ok(())
    }

    /// What `out` can be, and the steps.
    fn apply(&self, action: Action, x: usize, out: &Tensor<'_>) -> Result<(Range, u64), Fault> {
        let range = self.ranges[x].ok_or(Fault::Order)?;
        let x = &self.tensors[x];
        let elements = x.shape.elements() as u64;
        let need = |ok: bool, f: Fault| if ok { Ok(()) } else { Err(f) };
        match action {
            Action::MatMul { weights, bias, .. } => {
                let (w, b) = (&self.tensors[weights], &self.tensors[bias]);
                let (&[rows, inputs], &[k, outputs], &[m], &[r, c]) = (
                    x.shape.dims(),
                    w.shape.dims(),
                    b.shape.dims(),
                    out.shape.dims(),
                ) else {
                    return Err(Fault::Shape);
                };
                need(
                    (k, m, r, c) == (inputs, outputs, rows, outputs),
                    Fault::Shape,
                )?;
                let scale = x.scale + w.scale;
                need(b.scale == scale && out.scale == scale, Fault::Scale)?;
                let (Kind::Constant(w), Kind::Constant(b)) = (w.kind, b.kind) else {
                    // Version 1 has no product of two results.
                    return Err(Fault::Shape);
                };
                let range = product(range, &w, &b, inputs).ok_or(Fault::Overflow)?;
                Ok((range, elements * outputs as u64))
            }
            Action::Rescale { shift, .. } => {
                need(out.shape == x.shape, Fault::Shape)?;
                need(out.scale + shift == x.scale, Fault::Scale)?;
                let round = |v: i32| round_shift(v.into(), shift);
                // Rounding keeps the order of values.
                let range = round(range.min).zip(round(range.max));
                let range = range.and_then(|(min, max)| Range::new(min, max));
                Ok((range.ok_or(Fault::Overflow)?, elements))
            }
            Action::Relu { .. } => {
                need(out.shape == x.shape, Fault::Shape)?;
                need(out.scale == x.scale, Fault::Scale)?;
                let (min, max) = (range.min.max(0), range.max.max(0));
                Ok((Range { min, max }, elements))
            }
            Action::ArgMax { .. } => {
                let (&[rows, width], &[r]) = (x.shape.dims(), out.shape.dims()) else {
                    return Err(Fault::Shape);
                };
                need(r == rows, Fault::Shape)?;
                need(out.scale == 0, Fault::Scale)?;
                let range = Range::new(0, width as i64 - 1).ok_or(Fault::Overflow)?;
                Ok((range, elements))
            }
        }
    }

    /// Give each tensor that is no constant a place, the first one that is free
    /// for as long as it exists.
    fn place(&mut self, read: &[Option<usize>]) -> Result<(), GraphError> {
        let mut taken: Vec<Place> = reserved(self.tensors.len())?;
        let mut free: Vec<usize> = reserved(self.tensors.len() + 1)?;
        let written = |i: usize| self.package.ops().position(|o| o.out == i);
        for (i, t) in self.tensors.iter().enumerate() {
            if matches!(t.kind, Kind::Constant(_)) {
                continue;
            }
            let len = t.shape.elements();
            let (from, to) = (written(i).unwrap_or(0), read[i].unwrap_or(0));
            let meets = |p: &&Place| p.from <= to && from <= p.to;
            // The best place starts at 0 or where another one ends.
            free.clear();
            free.push(0);
            free.extend(taken.iter().filter(meets).map(|p| p.at + p.len));
            free.sort_unstable();
            let fits = |&&at: &&usize| {
                let mut others = taken.iter().filter(meets);
                others.all(|p| at + len <= p.at || p.at + p.len <= at)
            };
            // Behind all of them, it always fits.
            let at = free.iter().find(fits).copied().unwrap_or(0);
            let place = Place { at, len, from, to };
            // At most 65,535 tensors of at most 2^22 elements: far below 2^64.
            self.elements = self.elements.max(at + len);
            self.places[i] = Some(place);
            taken.push(place);
        }
        Ok(())
    }
}

/// The range of all elements of `x · w + b`. `None` if one could be out of range,
/// or a sum on the way there out of 64 bits, in whatever order it is added.
fn product<W: Values, B: Values>(x: Range, w: &W, b: &B, inputs: usize) -> Option<Range> {
    let outputs = b.count();
    let (mut least, mut most) = (i64::MAX, i64::MIN);
    for j in 0..outputs {
        let bias = i64::from(b.at(j)?);
        let (mut min, mut max, mut size) = (bias, bias, bias.unsigned_abs());
        for k in 0..inputs {
            let w = i64::from(w.at(k * outputs + j)?);
            let (p, q) = (w * i64::from(x.min), w * i64::from(x.max));
            size = size.checked_add(p.unsigned_abs().max(q.unsigned_abs()))?;
            i64::try_from(size).ok()?;
            // No more than `size`.
            min += p.min(q);
            max += p.max(q);
        }
        least = least.min(min);
        most = most.max(max);
    }
    Range::new(least, most)
}

fn reserved<T>(n: usize) -> Result<Vec<T>, GraphError> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| GraphError::NoMemory)?;
    Ok(v)
}

fn filled<T: Clone>(n: usize) -> Result<Vec<Option<T>>, GraphError> {
    let mut v = reserved(n)?;
    v.resize(n, None);
    Ok(v)
}
