//! The directory an append goes in: found from the root by the volume, each directory on the
//! way checked, and good only for the open of the volume that found it.

use core::convert::Infallible;

use crate::dir::{Dir, Find};
use crate::drive::{Core, Sector, Step};
use crate::entry::MAX_DIRECTORY;
use crate::le::byte;
use crate::open::Opened;
use crate::volume::{check_name, Next};
use crate::write::WriteError;
use crate::{BlockDevice, Error, Lba, Refusal, Volume};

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
        let mut resolve = Resolve::new(self.root(), path);
        self.run::<Error<D::Error>>(&mut resolve).await?;
        let dir = resolve.found.ok_or(WriteError::NotFound)?;
        Ok(AppendDir { dir, open: self.open_id })
    }

    /// The directory `target` names, if this open of this volume found it.
    pub(crate) fn target<S>(&self, target: &AppendDir) -> Result<Dir, WriteError<D::Error, S>> {
        if target.open == self.open_id {
            Ok(target.dir)
        } else {
            Err(WriteError::StaleDirectory)
        }
    }
}

/// The first name of a path, and the rest after its `/`.
fn split(path: &str) -> (&str, Option<&str>) {
    match path.split_once('/') {
        Some((name, rest)) => (name, Some(rest)),
        None => (path, None),
    }
}

/// Finds a path's directories in turn from the root, checking every cluster of each is
/// allocated before going into it. The path is checked before: names of allowed characters,
/// separated by `/`.
struct Resolve<'p> {
    /// The names after the one looked for.
    rest: Option<&'p str>,
    /// The name looked for, in the directory found last.
    find: Find<'p>,
    /// The directory found last, its clusters being checked.
    check: Option<(Dir, Allocated)>,
    /// The path's last directory, once every one is found and checked.
    found: Option<Dir>,
}

impl<'p> Resolve<'p> {
    fn new(root: Dir, path: &'p str) -> Self {
        let (name, rest) = split(path);
        Resolve { rest, find: Find::new(root, name), check: None, found: None }
    }

    /// Moves on from `step`, the search's or none: a name found is checked, and a directory
    /// checked is searched for the next name.
    fn advance<E>(&mut self, v: &Opened, mut step: Step) -> Result<Step, Error<E>> {
        // Each turn checks a directory or searches one, so at most twice a name.
        loop {
            if let Some((dir, check)) = &self.check {
                if let Some(lba) = check.need(v)? {
                    return Ok(Step::Read(lba));
                }
                let dir = *dir;
                self.check = None;
                let Some(rest) = self.rest else {
                    self.found = Some(dir);
                    return Ok(Step::Done);
                };
                let (name, rest) = split(rest);
                self.rest = rest;
                self.find = Find::new(dir, name);
                step = Core::<Error<E>>::start(&mut self.find, v)?;
            }
            if step != Step::Done {
                return Ok(step);
            }
            let find = core::mem::replace(&mut self.find, Find::new(Dir::root(0), ""));
            let Some(e) = find.found() else { return Ok(Step::Done) };
            let dir = e.dir().ok_or(Error::NotADirectory)?;
            self.check = Some((dir, Allocated::new(dir)));
        }
    }
}

impl<E> Core<Error<E>> for Resolve<'_> {
    type W = Infallible;

    fn start(&mut self, v: &Opened) -> Result<Step, Error<E>> {
        let step = Core::<Error<E>>::start(&mut self.find, v)?;
        self.advance(v, step)
    }

    fn feed(&mut self, v: &Opened, sector: &Sector) -> Result<Step, Error<E>> {
        let step = match &mut self.check {
            Some((_, check)) => {
                check.feed(v, sector)?;
                Step::Done
            }
            None => Core::<Error<E>>::feed(&mut self.find, v, sector)?,
        };
        self.advance(v, step)
    }
}

/// Whether every cluster of a directory is allocated in the bitmap, stepped a bitmap or FAT
/// sector at a time: a sized directory's to its length, through its run or its chain; the
/// root's to the end of its chain, which may be no longer than a directory.
#[derive(Debug, Clone)]
pub(crate) struct Allocated {
    dir: Dir,
    cluster: u32,
    /// The clusters checked.
    checked: u64,
    /// The sector asked for is the FAT's, for the cluster after `cluster`.
    fat: bool,
    /// The root's chain has ended.
    ended: bool,
}

impl Allocated {
    pub(crate) fn new(dir: Dir) -> Self {
        Allocated { dir, cluster: dir.first_cluster, checked: 0, fat: false, ended: false }
    }

    /// The clusters a sized directory has, or the most the root may.
    fn clusters(&self, v: &Opened) -> u64 {
        v.heap().clusters_for(self.dir.len.unwrap_or(MAX_DIRECTORY))
    }

    /// The device sector it needs next, or `None` once every cluster is checked.
    pub(crate) fn need(&self, v: &Opened) -> Result<Option<Lba>, Refusal> {
        let g = &v.geometry;
        if self.fat {
            return Ok(Some(g.fat_lba(self.cluster)));
        }
        if self.ended || (self.dir.len.is_some() && self.checked >= self.clusters(v)) {
            return Ok(None);
        }
        if self.checked >= self.clusters(v) {
            return Err(Refusal::ChainTooLong);
        }
        let (lba, ..) = g.bitmap_bit(v.bitmap.first_cluster, self.cluster)?;
        Ok(Some(lba))
    }

    /// Takes the sector it named.
    pub(crate) fn feed(&mut self, v: &Opened, sector: &Sector) -> Result<(), Refusal> {
        let g = &v.geometry;
        if self.fat {
            self.fat = false;
            match g.fat_entry(sector, self.cluster)? {
                Next::Cluster(c) => self.cluster = c,
                Next::End if self.dir.len.is_none() => self.ended = true,
                Next::End => return Err(Refusal::ChainTooShort),
            }
            return Ok(());
        }
        let (_, at, mask) = g.bitmap_bit(v.bitmap.first_cluster, self.cluster)?;
        if byte(sector, at) & mask == 0 {
            return Err(Refusal::MetadataNotAllocated);
        }
        self.checked = self.checked.saturating_add(1);
        if self.dir.contiguous {
            self.cluster = self.cluster.saturating_add(1);
        } else {
            self.fat = self.dir.len.is_none() || self.checked < self.clusters(v);
        }
        Ok(())
    }
}
