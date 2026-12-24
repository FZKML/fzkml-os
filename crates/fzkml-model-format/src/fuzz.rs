//! What has to hold for any bytes. Shared by the fuzz target and the tests.

use crate::{HEADER, Judge, Kind, Limits, OP, Package, TENSOR, TRAILER, Trust, read};

/// Accepts every signature, so that the fuzzer gets past it. The digest stays:
/// it depends on all the bytes and refuses none.
struct Anyone;

impl Judge for Anyone {
    fn accepts(&self, _: &[u8; 32], _: &[u8; 32], _: &[u8; 64]) -> bool {
        true
    }
}

/// Read `data`. If it is accepted, its parts are exactly the file, within the
/// limits. `fzkml-graph` goes on from there.
pub fn run(data: &[u8]) -> Option<Package<'_>> {
    let limits = Limits {
        file: 1 << 20,
        tensors: 32,
        ops: 32,
        working_memory: 1 << 20,
    };
    let Ok(p) = read(data, &limits, Trust::Signature(&Anyone)) else {
        return None;
    };
    assert!(p.working_memory <= limits.working_memory);
    let (tensors, ops) = (p.tensors().len(), p.ops().len());
    assert!((1..=32).contains(&tensors) && (1..=32).contains(&ops));
    let mut constants = 0;
    for (i, t) in p.tensors().enumerate() {
        assert_eq!(matches!(t.kind, Kind::Input { .. }), i == p.input);
        if let Kind::Constant(values) = t.kind {
            assert_eq!(values.iter().count(), t.shape.elements());
            constants += 4 * t.shape.elements();
        }
    }
    assert!(p.ops().all(|o| o.out < tensors));
    let size = HEADER + tensors * TENSOR + ops * OP + constants + TRAILER;
    assert_eq!(size, data.len());
    Some(p)
}
