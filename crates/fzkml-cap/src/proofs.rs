//! Kani proofs about one derivation step, for every capability and request.
//! What holds for one copy or mint holds for any number of them. Run with
//! `cargo kani -p fzkml-cap`.

use fzkml_abi::{ObjectType, Right};

use crate::{Capability, ObjId, Refine};

/// Any capability the kernel can make: of a known type, with rights defined
/// for it and a window that does not wrap around.
fn any_capability() -> Capability {
    let Some(kind) = ObjectType::from_code(kani::any()) else {
        kani::assume(false);
        unreachable!()
    };
    let cap = Capability {
        object: ObjId {
            index: kani::any(),
            generation: kani::any(),
        },
        kind,
        rights: kani::any(),
        badge: kani::any(),
        window: kani::any(),
    };
    kani::assume(well_formed(&cap));
    cap
}

fn well_formed(cap: &Capability) -> bool {
    cap.rights & !cap.kind.defined_rights() == 0 && cap.window.0.checked_add(cap.window.1).is_some()
}

fn any_refine() -> Refine {
    match kani::any::<u8>() {
        0 => Refine::Nothing,
        1 => Refine::Badge(kani::any()),
        _ => Refine::Window(kani::any(), kani::any()),
    }
}

/// Invariant I1 of ADR 0007: a derived capability is for the same object and
/// allows nothing its source does not.
#[kani::proof]
fn derivation_never_adds_authority() {
    let source = any_capability();
    let asked = kani::any();
    let Ok(child) = source.derive(asked, any_refine()) else {
        return;
    };
    assert!(source.has(Right::Copy));
    assert!(child.object == source.object && child.kind == source.kind);
    assert!(child.rights == asked);
    assert!(child.rights & !source.rights == 0);
    // A badge, once set, stays.
    assert!(source.badge == 0 || child.badge == source.badge);
    // The window is inside the source's.
    let end = |c: &Capability| c.window.0 + c.window.1;
    assert!(child.window.0 >= source.window.0 && end(&child) <= end(&source));
    // So the next step starts from a capability this proof is about.
    assert!(well_formed(&child));
}

/// The proof above is not empty: each kind of derivation can succeed.
#[kani::proof]
fn derivation_can_succeed() {
    let source = any_capability();
    let refine = any_refine();
    let made = source.derive(kani::any(), refine);
    kani::cover!(made.is_ok() && matches!(refine, Refine::Nothing));
    kani::cover!(made.is_ok() && matches!(refine, Refine::Badge(_)));
    kani::cover!(made.is_ok() && matches!(refine, Refine::Window(..)));
}
