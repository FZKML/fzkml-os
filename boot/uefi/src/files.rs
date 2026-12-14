//! Reading `\FZKML\*` from the volume the loader was loaded from (ADR 0004,
//! "The UEFI path", step 3). Each file goes into its own page allocation.

use uefi::proto::media::file::{Directory, File, FileAttribute, FileMode, RegularFile};
use uefi::{CStr16, Status};

use crate::{Failure, alloc_pages};

/// A file read into pages of LoaderData.
#[derive(Debug)]
pub(crate) struct Loaded {
    /// Physical (identity-mapped) address of the first page; 0 when empty.
    pub(crate) phys: u64,
    pub(crate) bytes: &'static [u8],
}

/// Read `path`, at most `max` bytes. `Ok(None)` when the file is absent.
pub(crate) fn read(
    root: &mut Directory,
    path: &CStr16,
    max: u64,
    what: &'static str,
) -> Result<Option<Loaded>, Failure> {
    let handle = match root.open(path, FileMode::Read, FileAttribute::empty()) {
        Ok(h) => h,
        Err(e) if e.status() == Status::NOT_FOUND => return Ok(None),
        Err(e) => return Err(Failure::status("read-error", what, e.status())),
    };
    let mut file: RegularFile = handle
        .into_regular_file()
        .ok_or(Failure::text("read-error", what))?;
    file.set_position(RegularFile::END_OF_FILE)
        .map_err(|e| Failure::status("read-error", what, e.status()))?;
    let size = file
        .get_position()
        .map_err(|e| Failure::status("read-error", what, e.status()))?;
    file.set_position(0)
        .map_err(|e| Failure::status("read-error", what, e.status()))?;
    if size > max {
        return Err(Failure::text(
            "read-error",
            "file larger than the loader accepts",
        ));
    }
    if size == 0 {
        return Ok(Some(Loaded {
            phys: 0,
            bytes: &[],
        }));
    }
    let (phys, mem) = alloc_pages(size.div_ceil(4096) as usize)?;
    let buf = &mut mem[..size as usize];
    let mut done = 0;
    while done < buf.len() {
        let n = file
            .read(&mut buf[done..])
            .map_err(|e| Failure::status("read-error", what, e.status()))?;
        if n == 0 {
            return Err(Failure::text("read-error", "file shorter than its size"));
        }
        done += n;
    }
    Ok(Some(Loaded { phys, bytes: buf }))
}
