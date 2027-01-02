//! What a filesystem has to be able to do, and the first one: an archive in
//! memory, such as the initramfs.

use fzkml_cpio::Archive;

use crate::path::Path;

/// A file of a filesystem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    /// What the filesystem knows it by.
    pub id: u64,
    /// Its size in bytes.
    pub len: u64,
}

/// The medium did not give what it should.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

/// A filesystem that is only read, and does not change while it is mounted.
pub trait FileSystem {
    /// The file with this path, seen from the root of the filesystem. A
    /// directory is not a file.
    fn find(&self, path: Path<'_>) -> Result<Option<Node>, Unreadable>;
    /// Fill `into` with what is in the file from `offset`. The caller has seen to
    /// it that this is inside the file.
    fn read(&self, file: Node, offset: u64, into: &mut [u8]) -> Result<(), Unreadable>;
}

impl FileSystem for Archive<'_> {
    fn find(&self, path: Path<'_>) -> Result<Option<Node>, Unreadable> {
        let found = (0..)
            .zip(self.files())
            .find(|(_, f)| f.name == path.as_str());
        Ok(found.map(|(id, f)| Node {
            id,
            len: f.data.len() as u64,
        }))
    }

    fn read(&self, file: Node, offset: u64, into: &mut [u8]) -> Result<(), Unreadable> {
        let id = usize::try_from(file.id).map_err(|_| Unreadable)?;
        let at = usize::try_from(offset).map_err(|_| Unreadable)?;
        let from = self.files().nth(id).and_then(|f| f.data.get(at..));
        let from = from.and_then(|d| d.get(..into.len())).ok_or(Unreadable)?;
        into.copy_from_slice(from);
        Ok(())
    }
}

/// A filesystem and the directory it is seen in.
#[derive(Clone, Copy)]
pub struct Mount<'a> {
    /// Where. No mount is inside another's.
    pub at: Path<'a>,
    /// What.
    pub fs: &'a dyn FileSystem,
}

impl core::fmt::Debug for Mount<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Mount({})", self.at.as_str())
    }
}
