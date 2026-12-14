//! Walking a directory: its 32-byte entries in order, across clusters by a run or a FAT chain,
//! and the entry sets they make.

use crate::entry::{
    checksum_entry, in_use, is_benign, is_secondary, Builder, Entry, Heap, Raw, BITMAP,
    END_OF_DIRECTORY, ENTRY_SIZE, FILE, LABEL, MAX_DIRECTORY, TEXFAT_PADDING, UPCASE,
};
use core::convert::Infallible;

use crate::drive::{Core, Sector, Step};
use crate::file::Extent;
use crate::le::{byte, u16_at};
use crate::open::Opened;
use crate::volume::{Geometry, Next as FatNext};
use crate::{BlockDevice, Error, Lba, Refusal, Volume, SECTOR_SIZE};

/// A directory to list or search: the root, or one an [`Entry`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dir {
    pub(crate) first_cluster: u32,
    /// Its `DataLength`; the root has none and is followed to the end of its chain.
    pub(crate) len: Option<u64>,
    pub(crate) contiguous: bool,
}

impl Dir {
    pub(crate) fn root(first_cluster: u32) -> Self {
        Dir { first_cluster, len: None, contiguous: false }
    }

    pub(crate) fn sized(extent: Extent) -> Self {
        Dir {
            first_cluster: extent.first_cluster,
            len: Some(extent.data_len),
            contiguous: extent.contiguous,
        }
    }

    /// Whether it is the root directory.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.len.is_none()
    }

    /// Its first cluster.
    #[must_use]
    pub fn first_cluster(&self) -> u32 {
        self.first_cluster
    }
}

/// The 32-byte entries of a directory in order, a cluster at a time, without I/O: it names the
/// sector it needs next and is fed it.
#[derive(Debug, Clone)]
pub(crate) struct Walk {
    dir: Dir,
    cluster: u32,
    /// The clusters before `cluster`.
    clusters_done: u32,
    /// The next entry's index in `cluster`.
    entry: u32,
    pub(crate) finished: bool,
    /// The sector asked for is the FAT's, to cross into the next cluster.
    fat: bool,
    /// Where the entry last returned is.
    pub(crate) last: Pos,
}

/// Where an entry is: the device sector holding it and its index in the sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Pos {
    pub lba: Lba,
    pub index: u8,
}

/// Where a walk stands, all but its directory.
#[derive(Clone, Copy)]
struct Mark {
    cluster: u32,
    clusters_done: u32,
    entry: u32,
    finished: bool,
    fat: bool,
    last: Pos,
}

impl Walk {
    fn mark(&self) -> Mark {
        let (cluster, clusters_done, entry) = (self.cluster, self.clusters_done, self.entry);
        Mark {
            cluster,
            clusters_done,
            entry,
            finished: self.finished,
            fat: self.fat,
            last: self.last,
        }
    }

    fn rewind(&mut self, m: Mark) {
        (self.cluster, self.clusters_done, self.entry) = (m.cluster, m.clusters_done, m.entry);
        (self.finished, self.fat, self.last) = (m.finished, m.fat, m.last);
    }

    pub(crate) fn new(dir: Dir) -> Self {
        Walk {
            dir,
            cluster: dir.first_cluster,
            clusters_done: 0,
            entry: 0,
            finished: false,
            fat: false,
            last: Pos::default(),
        }
    }

    /// Whether the entry last returned is in the directory's first cluster.
    pub(crate) fn in_first_cluster(&self) -> bool {
        self.clusters_done == 0
    }

    /// Whether the cluster after this one is past the directory's length, or for the root past
    /// the most a directory may be.
    fn past_limit(&self, heap: Heap) -> bool {
        let limit = self.dir.len.unwrap_or(MAX_DIRECTORY);
        u64::from(self.clusters_done.saturating_add(1)) >= heap.clusters_for(limit)
    }

    /// The device sector the walk needs next, or `None` past the directory's last cluster.
    pub(crate) fn need(&mut self, g: &Geometry) -> Result<Option<Lba>, Refusal> {
        let heap = g.heap();
        let per_cluster = g.cluster_size() >> ENTRY_SIZE.trailing_zeros();
        self.fat = false;
        if !self.finished && self.entry == per_cluster {
            if self.dir.len.is_some() && self.past_limit(heap) {
                // A sized directory ends after its length.
                self.finished = true;
            } else if self.dir.contiguous {
                self.cross(FatNext::Cluster(self.cluster.saturating_add(1)), heap)?;
            } else {
                self.fat = true;
                return Ok(Some(g.fat_lba(self.cluster)));
            }
        }
        if self.finished {
            return Ok(None);
        }
        Ok(Some(self.entry_at(g).0))
    }

    /// Takes the sector [`need`](Self::need) named: the FAT's, which crosses into the next
    /// cluster, or the next entry's, which it returns.
    pub(crate) fn feed(
        &mut self,
        g: &Geometry,
        sector: &[u8; SECTOR_SIZE],
    ) -> Result<Option<Raw>, Refusal> {
        if self.fat {
            self.fat = false;
            self.cross(g.fat_entry(sector, self.cluster)?, g.heap())?;
            return Ok(None);
        }
        let (lba, at) = self.entry_at(g);
        let raw = sector
            .get(at..at.saturating_add(ENTRY_SIZE))
            .and_then(|e| Raw::try_from(e).ok())
            .unwrap_or([0; ENTRY_SIZE]);
        self.last = Pos { lba, index: u8::try_from(at >> 5).unwrap_or(0) };
        self.entry = self.entry.saturating_add(1);
        Ok(Some(raw))
    }

    /// The sector and byte of the next entry.
    fn entry_at(&self, g: &Geometry) -> (Lba, usize) {
        let byte_in_cluster =
            self.entry.checked_shl(ENTRY_SIZE.trailing_zeros()).unwrap_or(u32::MAX);
        let lba = g.cluster_lba(self.cluster).saturating_add(byte_in_cluster >> 9);
        (lba, usize::try_from(byte_in_cluster & 511).unwrap_or(0))
    }

    /// Moves to the cluster after this one, or ends the root at the end of its chain.
    fn cross(&mut self, next: FatNext, heap: Heap) -> Result<(), Refusal> {
        let past_limit = self.past_limit(heap);
        self.clusters_done = self.clusters_done.saturating_add(1);
        match next {
            FatNext::Cluster(_) if past_limit => return Err(Refusal::ChainTooLong),
            FatNext::Cluster(c) => self.cluster = c,
            FatNext::End if self.dir.len.is_some() => return Err(Refusal::ChainTooShort),
            FatNext::End => self.finished = true,
        }
        self.entry = 0;
        Ok(())
    }
}

/// The entry sets of a directory, assembled an entry at a time, without I/O.
#[allow(clippy::large_enum_variant, reason = "no allocation; the set is built in place")]
#[derive(Default)]
pub(crate) enum Sets {
    #[default]
    Between,
    File(Builder),
    /// A benign primary entry's set: the secondaries left, the checksum so far and the one
    /// stored.
    Benign(u8, u16, u16),
}

impl Sets {
    /// Takes the directory's next entry, which is at `at`, and returns what it completes.
    pub(crate) fn feed(
        &mut self,
        raw: &Raw,
        at: Pos,
        first_cluster: bool,
        root: bool,
        heap: Heap,
    ) -> Result<Option<Item>, Refusal> {
        match core::mem::take(self) {
            Sets::Between => {
                let t = byte(raw, 0);
                match t {
                    END_OF_DIRECTORY => return Ok(Some(Item::End(at))),
                    _ if !in_use(t) => return Ok(Some(Item::Unused(at))),
                    BITMAP | UPCASE | LABEL if root => {
                        return Ok(Some(Item::Root(*raw, first_cluster)))
                    }
                    BITMAP | UPCASE | LABEL => return Err(Refusal::RootOnlyEntry(t)),
                    FILE => *self = Sets::File(Builder::new(raw)?),
                    TEXFAT_PADDING => return Err(Refusal::TexFatPadding),
                    _ if is_secondary(t) => return Err(Refusal::OrphanSecondary(t)),
                    _ if is_benign(t) => {
                        let sum = checksum_entry(0, raw, true);
                        *self = Sets::Benign(byte(raw, 1), sum, u16_at(raw, 2));
                    }
                    _ => return Err(Refusal::UnknownCriticalPrimary(t)),
                }
            }
            Sets::File(mut set) => {
                set.add(raw)?;
                *self = Sets::File(set);
            }
            Sets::Benign(left, sum, stored) => {
                let t = byte(raw, 0);
                if !in_use(t) || !is_secondary(t) {
                    return Err(Refusal::TruncatedSet);
                }
                *self =
                    Sets::Benign(left.saturating_sub(1), checksum_entry(sum, raw, false), stored);
            }
        }
        match core::mem::take(self) {
            Sets::File(set) if set.complete() => Ok(Some(Item::File(set.finish(heap)?))),
            // A benign set is skipped after its checksum is checked.
            Sets::Benign(0, sum, stored) if sum != stored => Err(Refusal::SetChecksum),
            Sets::Benign(0, ..) => Ok(None),
            open => {
                *self = open;
                Ok(None)
            }
        }
    }

    /// The directory ended: a set still open is truncated.
    pub(crate) fn ended(&self) -> Result<(), Refusal> {
        match self {
            Sets::Between => Ok(()),
            _ => Err(Refusal::TruncatedSet),
        }
    }
}

/// What the walk over the entries of a directory meets. A file is returned at once, and
/// moved out, so its size costs nothing kept.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Item {
    File(Entry),
    /// A critical entry of the root: the allocation bitmap, the up-case table or the volume
    /// label, with whether it was in the root's first cluster.
    Root(Raw, bool),
    /// An unused entry before the end of the directory.
    Unused(Pos),
    /// The end-of-directory entry. Nothing follows it.
    End(Pos),
}

/// The item the directory's next entry completes, if any.
pub(crate) fn item(
    walk: &mut Walk,
    sets: &mut Sets,
    g: &Geometry,
    sector: &Sector,
) -> Result<Option<Item>, Refusal> {
    let Some(raw) = walk.feed(g, sector)? else { return Ok(None) };
    let first = walk.in_first_cluster();
    sets.feed(&raw, walk.last, first, walk.dir.is_root(), g.heap())
}

/// The sector the walk needs next, or `None` at the directory's end, where a set still open is
/// truncated.
pub(crate) fn need(walk: &mut Walk, sets: &Sets, g: &Geometry) -> Result<Option<Lba>, Refusal> {
    let lba = walk.need(g)?;
    if lba.is_none() {
        sets.ended()?;
    }
    Ok(lba)
}

/// The files and directories in a directory, in the order stored, from
/// [`Volume::entries`](crate::Volume::entries).
///
/// Every entry set is checked as it is read, and a set that fails a check stops the listing
/// with its [`Refusal`]: what follows it is not read. Unused entries are skipped, and the
/// listing ends at the directory's end-of-directory entry or its last cluster.
#[derive(Debug, Clone)]
pub struct Entries {
    walk: Walk,
}

impl Entries {
    pub(crate) fn new(dir: Dir) -> Self {
        Entries { walk: Walk::new(dir) }
    }

    /// The next file or directory, or `None` at the end. It reads the directory a sector at a
    /// time until it has a whole entry set, skipping unused entries, so it reads at most the
    /// rest of the directory.
    ///
    /// # Errors
    ///
    /// A device error, or the [`Refusal`] for a malformed entry set or a broken chain. The
    /// listing ends after an error.
    pub async fn next<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
    ) -> Result<Option<Entry>, Error<D::Error>> {
        // Where the walk stood, put back if the call is dropped part-way: it leaves the
        // listing where the last call did.
        let from = self.walk.mark();
        let mut next = Next {
            walk: Rewind { walk: &mut self.walk, from: Some(from) },
            listing: Listing::default(),
        };
        let r = volume.run(&mut next).await.map(|()| next.listing.found());
        next.walk.from = None;
        if !matches!(r, Ok(Some(_))) {
            next.walk.walk.finished = true;
        }
        r
    }
}

/// A listing's next entry set while it is assembled, then in its place the file or directory
/// found, if any.
#[allow(clippy::large_enum_variant, reason = "one or the other, in place")]
enum Listing {
    Sets(Sets),
    Found(Option<Entry>),
}

impl Default for Listing {
    fn default() -> Self {
        Listing::Sets(Sets::default())
    }
}

impl Listing {
    /// The sector the walk needs next; at the directory's end, nothing found.
    fn need(&mut self, walk: &mut Walk, g: &Geometry) -> Result<Step, Refusal> {
        let Listing::Sets(sets) = self else { return Ok(Step::Done) };
        if let Some(lba) = need(walk, sets, g)? {
            return Ok(Step::Read(lba));
        }
        *self = Listing::Found(None);
        Ok(Step::Done)
    }

    /// The item the sector's next entry completes, if any.
    fn item(
        &mut self,
        walk: &mut Walk,
        g: &Geometry,
        sector: &Sector,
    ) -> Result<Option<Item>, Refusal> {
        let Listing::Sets(sets) = self else { return Ok(None) };
        item(walk, sets, g, sector)
    }

    fn found(self) -> Option<Entry> {
        match self {
            Listing::Found(e) => e,
            Listing::Sets(_) => None,
        }
    }
}

/// The next file or directory of a listing.
struct Next<'w> {
    walk: Rewind<'w>,
    listing: Listing,
}

/// A walk, put back where it stood at `from` when dropped with one: a listing's call dropped
/// part-way.
struct Rewind<'w> {
    walk: &'w mut Walk,
    from: Option<Mark>,
}

impl Drop for Rewind<'_> {
    fn drop(&mut self) {
        if let Some(m) = self.from {
            self.walk.rewind(m);
        }
    }
}

impl<E> Core<Error<E>> for Next<'_> {
    type W = Infallible;

    fn start(&mut self, v: &Opened) -> Result<Step, Error<E>> {
        Ok(self.listing.need(self.walk.walk, &v.geometry)?)
    }

    fn feed(&mut self, v: &Opened, sector: &Sector) -> Result<Step, Error<E>> {
        let found = match self.listing.item(self.walk.walk, &v.geometry, sector)? {
            Some(Item::File(e)) => Some(e),
            Some(Item::End(_)) => None,
            Some(Item::Root(..) | Item::Unused(_)) | None => {
                return Ok(self.listing.need(self.walk.walk, &v.geometry)?)
            }
        };
        self.listing = Listing::Found(found);
        Ok(Step::Done)
    }
}

/// Finds a path's last name, from a directory, each name before it a directory: a name
/// compared without ASCII case. The path is checked before: names of allowed characters,
/// separated by `/`.
pub(crate) struct Find<'p> {
    /// The name looked for in the walk's directory.
    name: &'p str,
    /// The names after it.
    rest: Option<&'p str>,
    walk: Walk,
    listing: Listing,
}

impl<'p> Find<'p> {
    pub(crate) fn new(dir: Dir, path: &'p str) -> Self {
        let (name, rest) = split(path);
        Find { name, rest, walk: Walk::new(dir), listing: Listing::default() }
    }

    /// What it found, once it is done.
    pub(crate) fn found(self) -> Option<Entry> {
        self.listing.found()
    }
}

fn split(path: &str) -> (&str, Option<&str>) {
    match path.split_once('/') {
        Some((name, rest)) => (name, Some(rest)),
        None => (path, None),
    }
}

impl<E> Core<Error<E>> for Find<'_> {
    type W = Infallible;

    fn start(&mut self, v: &Opened) -> Result<Step, Error<E>> {
        Ok(self.listing.need(&mut self.walk, &v.geometry)?)
    }

    fn feed(&mut self, v: &Opened, sector: &Sector) -> Result<Step, Error<E>> {
        match self.listing.item(&mut self.walk, &v.geometry, sector)? {
            Some(Item::File(e)) if e.name_is(self.name.as_bytes()) => {
                let Some(rest) = self.rest else {
                    self.listing = Listing::Found(Some(e));
                    return Ok(Step::Done);
                };
                let dir = e.dir().ok_or(Error::NotADirectory)?;
                (self.name, self.rest) = split(rest);
                self.walk = Walk::new(dir);
            }
            Some(Item::End(_)) => {
                self.listing = Listing::Found(None);
                return Ok(Step::Done);
            }
            _ => {}
        }
        Ok(self.listing.need(&mut self.walk, &v.geometry)?)
    }
}
