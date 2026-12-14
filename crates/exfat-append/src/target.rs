//! The directory an append goes in: found from the root by the volume, each directory on the
//! way checked, and good only for the open of the volume that found it.

use crate::dir::Dir;
use crate::volume::check_name;
use crate::write::WriteError;
use crate::{BlockDevice, Volume};

/// A directory an append may go in, from [`Volume::append_dir`]: never the root, and every
/// directory on its path from the root, it included, was there, a directory, and had every
/// cluster allocated in the bitmap when it was found.
///
/// Only a volume makes one, and only the open of the volume that made it takes it:
/// [`Volume::plan_append`] refuses one from another volume, or from an earlier open of this
/// one, as [`WriteError::StaleDirectory`]. Recovering or undoing on the same open leaves it
/// good: an undo frees only clusters it proves were its own run's, never a directory's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppendDir {
    dir: Dir,
    /// The open of the volume that found it.
    open: u32,
}

impl AppendDir {
    /// The directory, to list or search.
    #[must_use]
    pub fn dir(&self) -> Dir {
        self.dir
    }
}

impl<D: BlockDevice> Volume<D> {
    /// Finds the directory at `path` from the root, its names separated by `/`, such as
    /// `wrist-rs/Activity`, for appends. Each name must be in the directory before it, be a
    /// directory, and have every cluster allocated in the bitmap, read through its run or its
    /// chain a bitmap or FAT sector at a time: the run an append takes is of free clusters, so
    /// it can then be none of theirs. The root is not checked again: opening checked it.
    ///
    /// # Errors
    ///
    /// [`WriteError::RootDirectory`] for an empty path; [`WriteError::InvalidName`] for an
    /// empty or invalid name in it; then, as it reads: a device error;
    /// [`WriteError::NotFound`] for a name not in its directory;
    /// [`WriteError::NotADirectory`] for a name that is a file;
    /// [`Refusal::MetadataNotAllocated`](crate::Refusal::MetadataNotAllocated) for a cluster
    /// of a directory on the path free in the bitmap; a [`Refusal`](crate::Refusal) for a
    /// malformed entry set or chain.
    pub async fn append_dir(&mut self, path: &str) -> Result<AppendDir, WriteError<D::Error>> {
        if path.is_empty() {
            return Err(WriteError::RootDirectory);
        }
        for name in path.split('/') {
            check_name(name)?;
        }
        let mut dir = self.root();
        for name in path.split('/') {
            let e = self.find(dir, name).await?.ok_or(WriteError::NotFound)?;
            dir = e.dir().ok_or(WriteError::NotADirectory)?;
            self.allocated(dir).await?;
        }
        Ok(AppendDir { dir, open: self.open_id() })
    }

    /// The directory `target` names, if this open of this volume found it.
    pub(crate) fn target<S>(&self, target: &AppendDir) -> Result<Dir, WriteError<D::Error, S>> {
        if target.open == self.open_id() {
            Ok(target.dir)
        } else {
            Err(WriteError::StaleDirectory)
        }
    }
}
