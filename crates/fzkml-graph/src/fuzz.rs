//! What has to hold for any bytes. Shared by the fuzz target and the tests.

use alloc::vec::Vec;

use fzkml_model_format::{Kind, fuzz};

use crate::{Limits, Plan, Session};

/// Read, plan and run `data`. If there is a plan, no allowed input makes an
/// operation fail or gives a value outside the range the plan promised.
pub fn run(data: &[u8]) {
    let limits = Limits {
        memory: 1 << 16,
        steps: 1 << 16,
    };
    let Some(package) = fuzz::run(data) else {
        return;
    };
    let Ok(plan) = Plan::new(package, &limits) else {
        return;
    };
    assert!(plan.memory() <= limits.memory.min(package.working_memory));
    let mut tensors = package.tensors();
    let Some((n, min, max)) = tensors.nth(package.input).and_then(|t| match t.kind {
        Kind::Input { min, max } => Some((t.shape.elements(), min, max)),
        _ => None,
    }) else {
        panic!("a plan without an input");
    };
    let promised = plan.range(package.output);
    let mut session = Session::new(&plan).unwrap_or_else(|| panic!("no memory"));
    // Both ends of the range, and both mixed.
    for pattern in 0..4usize {
        let pick = |i: usize| {
            if (i & pattern) % 2 == pattern >> 1 {
                min
            } else {
                max
            }
        };
        let input: Vec<i32> = (0..n).map(pick).collect();
        match session.run(&input, || false) {
            Ok(out) => {
                let r = promised.unwrap_or_else(|| panic!("no range"));
                assert!(out.iter().all(|v| (r.min..=r.max).contains(v)));
            }
            Err(e) => panic!("planned, but failed: {e:?}"),
        }
    }
}
