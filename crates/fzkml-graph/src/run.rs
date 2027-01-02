use alloc::vec::Vec;

use fzkml_model_format::{Action, Kind};
use fzkml_tensor::{OpError, Packed, Values, argmax, matmul, relu, rescale};

use crate::Plan;

/// Why a run has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunError {
    /// The input has another number of elements than the model takes.
    InputLength,
    /// This element of the input is outside the range the model declares.
    InputRange(usize),
    /// The caller said stop before this operation.
    Stopped(usize),
    /// This operation failed, which the plan rules out.
    Op(usize, OpError),
}

/// A plan with the memory it needs.
#[derive(Debug)]
pub struct Session<'p, 'a> {
    plan: &'p Plan<'a>,
    memory: Vec<i32>,
}

/// An operation's input: from the file or from working memory.
enum Source<'a, 'm> {
    File(Packed<'a>),
    Memory(&'m [i32]),
}

impl Values for Source<'_, '_> {
    fn count(&self) -> usize {
        match self {
            Source::File(v) => v.count(),
            Source::Memory(v) => v.len(),
        }
    }
    fn at(&self, i: usize) -> Option<i32> {
        match self {
            Source::File(v) => v.at(i),
            Source::Memory(v) => v.get(i).copied(),
        }
    }
}

impl<'p, 'a> Session<'p, 'a> {
    /// Reserve exactly [`Plan::memory`] bytes. `None` if there is no memory.
    #[must_use]
    pub fn new(plan: &'p Plan<'a>) -> Option<Self> {
        let mut memory = Vec::new();
        memory.try_reserve_exact(plan.elements()).ok()?;
        memory.resize(plan.elements(), 0);
        Some(Session { plan, memory })
    }

    /// Compute the output for `input`. Between operations, `stop` is asked.
    ///
    /// Nothing of an earlier run can be seen in the result, or left behind by
    /// [`Session::clear`].
    pub fn run(
        &mut self,
        input: &[i32],
        mut stop: impl FnMut() -> bool,
    ) -> Result<&[i32], RunError> {
        let plan = self.plan;
        let Kind::Input { min, max } = plan.tensors[plan.package.input].kind else {
            return Err(RunError::InputLength);
        };
        let to = self
            .slot(plan.package.input)
            .filter(|to| to.len() == input.len())
            .ok_or(RunError::InputLength)?;
        if let Some(i) = input.iter().position(|v| !(min..=max).contains(v)) {
            return Err(RunError::InputRange(i));
        }
        to.copy_from_slice(input);
        for (n, op) in plan.package.ops().enumerate() {
            if stop() {
                return Err(RunError::Stopped(n));
            }
            self.step(op.action, op.out)
                .map_err(|e| RunError::Op(n, e))?;
        }
        let out = self.slot(plan.package.output);
        out.map(|out| &*out).ok_or(RunError::InputLength)
    }

    /// Forget the last input and all that was computed from it.
    ///
    /// The compiler is asked not to drop these writes when the memory is freed next.
    /// That is a request and no guarantee, which safe code cannot have.
    pub fn clear(&mut self) {
        self.memory.fill(0);
        core::hint::black_box(&self.memory);
    }

    fn slot(&mut self, tensor: usize) -> Option<&mut [i32]> {
        let p = self.plan.places[tensor]?;
        self.memory.get_mut(p.at..p.at + p.len)
    }

    fn step(&mut self, action: Action, out: usize) -> Result<(), OpError> {
        let plan = self.plan;
        let (Action::MatMul { x, .. }
        | Action::Rescale { x, .. }
        | Action::Relu { x }
        | Action::ArgMax { x }) = action;
        let to = plan.places[out].ok_or(OpError::Shape)?;
        let to = to.at..to.at + to.len;
        // The plan keeps them apart. If it did not, this would fail.
        let (x_values, out) = match (plan.tensors[x].kind, plan.places[x]) {
            (Kind::Constant(v), _) => (
                Source::File(v),
                self.memory.get_mut(to).ok_or(OpError::Shape)?,
            ),
            (_, Some(from)) => {
                let from = from.at..from.at + from.len;
                let both = self.memory.get_disjoint_mut([from, to]);
                let [from, to] = both.map_err(|_| OpError::Shape)?;
                (Source::Memory(from), to)
            }
            _ => return Err(OpError::Shape),
        };
        let width = plan.tensors[x].shape.dims().last().copied().unwrap_or(0);
        match action {
            Action::MatMul { weights, bias, .. } => {
                let constant = |i: usize| match plan.tensors[i].kind {
                    Kind::Constant(v) => Ok(v),
                    _ => Err(OpError::Shape),
                };
                matmul(&x_values, &constant(weights)?, &constant(bias)?, width, out)
            }
            Action::Rescale { shift, .. } => rescale(&x_values, shift, out),
            Action::Relu { .. } => relu(&x_values, out),
            Action::ArgMax { .. } => argmax(&x_values, width, out),
        }
    }
}
