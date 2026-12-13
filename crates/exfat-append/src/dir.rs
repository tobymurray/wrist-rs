//! Walking a directory: its 32-byte entries in order, across clusters by a run or a FAT chain,
//! and the entry sets they make.

use crate::entry::{
    checksum_entry, in_use, is_benign, is_secondary, Builder, Entry, Heap, Raw, BITMAP,
    END_OF_DIRECTORY, ENTRY_SIZE, FILE, LABEL, MAX_DIRECTORY, TEXFAT_PADDING, UPCASE,
};
use crate::file::Extent;
use crate::le::{byte, u16_at};
use crate::volume::{Geometry, Next};
use crate::{BlockDevice, Error, Refusal, Volume, SECTOR_SIZE};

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
    clusters_done: u64,
    /// The next entry's index in `cluster`.
    entry: u64,
    finished: bool,
    /// The sector asked for is the FAT's, to cross into the next cluster.
    fat: bool,
    /// Where the entry last returned is.
    pub(crate) last: Pos,
}

/// Where an entry is: the device sector holding it and its index in the sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Pos {
    pub lba: u64,
    pub index: u8,
}

impl Walk {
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
        self.clusters_done.saturating_add(1) >= heap.clusters_for(limit)
    }

    /// The device sector the walk needs next, or `None` past the directory's last cluster.
    pub(crate) fn need(&mut self, g: &Geometry) -> Result<Option<u64>, Refusal> {
        let heap = g.heap();
        let per_cluster = heap.cluster_bytes() >> ENTRY_SIZE.trailing_zeros();
        self.fat = false;
        if !self.finished && self.entry == per_cluster {
            if self.dir.len.is_some() && self.past_limit(heap) {
                // A sized directory ends after its length.
                self.finished = true;
            } else if self.dir.contiguous {
                self.cross(Next::Cluster(self.cluster.saturating_add(1)), heap)?;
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
    fn entry_at(&self, g: &Geometry) -> (u64, usize) {
        let byte_in_cluster = self.entry.saturating_mul(ENTRY_SIZE as u64);
        let lba = g.cluster_lba(self.cluster).saturating_add(byte_in_cluster >> 9);
        (lba, usize::try_from(byte_in_cluster & 511).unwrap_or(0))
    }

    /// Moves to the cluster after this one, or ends the root at the end of its chain.
    fn cross(&mut self, next: Next, heap: Heap) -> Result<(), Refusal> {
        let past_limit = self.past_limit(heap);
        self.clusters_done = self.clusters_done.saturating_add(1);
        match next {
            Next::Cluster(_) if past_limit => return Err(Refusal::ChainTooLong),
            Next::Cluster(c) => self.cluster = c,
            Next::End if self.dir.len.is_some() => return Err(Refusal::ChainTooShort),
            Next::End => self.finished = true,
        }
        self.entry = 0;
        Ok(())
    }

    /// The next entry, or `None` past the directory's last cluster, each sector read awaited.
    async fn next<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
    ) -> Result<Option<Raw>, Error<D::Error>> {
        let g = *volume.geometry();
        // At most twice: the FAT, then the entry.
        while let Some(lba) = self.need(&g)? {
            if let Some(raw) = self.feed(&g, volume.read_sector(lba).await?)? {
                return Ok(Some(raw));
            }
        }
        Ok(None)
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
        loop {
            match self.item(volume).await? {
                None | Some(Item::End(_)) => return Ok(None),
                Some(Item::File(e)) => return Ok(Some(e)),
                Some(Item::Root(..) | Item::Unused(_)) => {}
            }
        }
    }

    pub(crate) async fn item<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
    ) -> Result<Option<Item>, Error<D::Error>> {
        let r = self.item_inner(volume).await;
        if !matches!(r, Ok(Some(Item::File(_) | Item::Root(..) | Item::Unused(_)))) {
            self.walk.finished = true;
        }
        r
    }

    async fn item_inner<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
    ) -> Result<Option<Item>, Error<D::Error>> {
        let root = self.walk.dir.is_root();
        let mut sets = Sets::default();
        // Each turn takes an entry from the walk, which ends.
        loop {
            let Some(raw) = self.walk.next(volume).await? else {
                sets.ended()?;
                return Ok(None);
            };
            let first = self.walk.in_first_cluster();
            if let Some(item) = sets.feed(&raw, self.walk.last, first, root, volume.heap())? {
                return Ok(Some(item));
            }
        }
    }

    /// The first entry of the directory's next sector after the one the walk is in, read past
    /// the end of the directory, or `None` if the directory has no more sectors.
    pub(crate) async fn next_sector<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
    ) -> Result<Option<Pos>, Error<D::Error>> {
        let here = self.walk.last.lba;
        self.walk.finished = false;
        // At most the entries left in this sector, then the next one's first.
        for _ in 0..crate::plan::PER_SECTOR {
            match self.walk.next(volume).await? {
                None => break,
                Some(_) if self.walk.last.lba != here => {
                    self.walk.finished = true;
                    return Ok(Some(self.walk.last));
                }
                Some(_) => {}
            }
        }
        self.walk.finished = true;
        Ok(None)
    }

    /// Whether no entry after the end-of-directory entry the listing stopped at is in use, to
    /// the directory's last cluster.
    pub(crate) async fn rest_unused<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
    ) -> Result<bool, Error<D::Error>> {
        self.walk.finished = false;
        while let Some(raw) = self.walk.next(volume).await? {
            if in_use(byte(&raw, 0)) {
                self.walk.finished = true;
                return Ok(false);
            }
        }
        Ok(true)
    }
}
