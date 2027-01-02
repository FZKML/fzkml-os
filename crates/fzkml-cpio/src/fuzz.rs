//! The body of the `cpio` fuzz target, shared with the host tests. Not part
//! of the stable API.

use crate::{HEADER, MAX_FILES, MAX_NAME, TRAILER, parse};

/// Parse `data`; panic if an accepted archive breaks a property every
/// accepted archive must have.
pub fn run(data: &[u8]) {
    let Ok(archive) = parse(data) else { return };
    let mut end = 0;
    let mut count = 0;
    for f in archive.files() {
        count += 1;
        assert!(count <= MAX_FILES);
        assert!(!f.name.is_empty() && f.name.len() <= MAX_NAME && f.name != TRAILER);
        assert!(!f.name.starts_with('/') && !f.name.split('/').any(|p| p == ".."));
        // Inside the archive, after the last one, with room for a header.
        let start = f.data.as_ptr() as usize - data.as_ptr() as usize;
        assert!(start > end + HEADER + f.name.len());
        end = start + f.data.len();
        assert!(end + HEADER + TRAILER.len() < data.len());
        // The first with its name is the only one.
        assert_eq!(archive.get(f.name), Some(f));
    }
}
