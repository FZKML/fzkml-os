//! The body of the `validate` fuzz target, shared with the host fuzz-smoke
//! test so both check the same properties. Not part of the stable API.

use crate::{BootInfoError, MemoryKind, parse, validate};

/// Validate `data` and panic if the result breaks a property that every
/// accepted BootInfo must have. Rejections are fine; panics are bugs.
pub fn run(data: &[u8]) {
    let result = parse(data);
    // `validate` is `parse` without the view.
    assert_eq!(result.map(|b| b.header()), validate(data));
    let Ok(info) = result else {
        let err = result.err();
        assert!(err.is_some_and(|e| BootInfoError::from_code(e.code()) == Some(e)));
        return;
    };
    let h = info.header();
    let bytes = info.as_bytes();
    assert_eq!(bytes.len(), h.total_size.get() as usize);
    // Accepting is deterministic, and independent of trailing input.
    assert!(parse(bytes).is_ok());
    let map = info.memory_map();
    assert_eq!(map.len(), h.memory_map_count.get() as usize);
    assert!(
        map.iter()
            .all(|e| e.memory_kind().is_some() && e.length.get() != 0)
    );
    assert!(
        map.windows(2)
            .all(|w| w[0].end() <= u128::from(w[1].phys_start.get()))
    );
    assert!(
        map.iter()
            .any(|e| e.memory_kind() == Some(MemoryKind::Usable))
    );
    assert!(!info.loader_name().is_empty());
    assert_eq!(info.loader_name().len(), h.loader_name_len.get() as usize);
    assert_eq!(
        info.firmware_vendor().len(),
        h.firmware_vendor_len.get() as usize
    );
    assert_eq!(info.cmdline().len(), h.cmdline_len.get() as usize);
    assert!(matches!(info.rsdp().len(), 20 | 36));
}
