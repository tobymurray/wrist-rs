//! Walking a directory: its 32-byte entries in order, across clusters by a run or a FAT chain,
//! and the entry sets they make.

use crate::entry::{
    in_use, is_benign, is_secondary, Builder, Entry, Raw, BITMAP, END_OF_DIRECTORY, ENTRY_SIZE,
    FILE, LABEL, MAX_DIRECTORY, TEXFAT_PADDING, UPCASE,
};
use crate::file::Extent;
use crate::le::byte;
use crate::volume::Next;
use crate::{BlockDevice, Error, Refusal, Volume};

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

/// The 32-byte entries of a directory in order, a cluster at a time.
#[derive(Debug, Clone)]
struct Walk {
    dir: Dir,
    cluster: u32,
    /// The clusters before `cluster`.
    clusters_done: u64,
    /// The next entry's index in `cluster`.
    entry: u64,
    finished: bool,
    /// Where the entry last returned is.
    last: Pos,
}

/// Where an entry is: the device sector holding it and its index in the sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Pos {
    pub lba: u64,
    pub index: u8,
}

impl Walk {
    fn new(dir: Dir) -> Self {
        Walk {
            dir,
            cluster: dir.first_cluster,
            clusters_done: 0,
            entry: 0,
            finished: false,
            last: Pos::default(),
        }
    }

    /// The next entry, or `None` past the directory's last cluster.
    async fn next<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
    ) -> Result<Option<Raw>, Error<D::Error>> {
        if self.finished {
            return Ok(None);
        }
        let heap = volume.heap();
        let per_cluster = heap.cluster_bytes() >> ENTRY_SIZE.trailing_zeros();
        if self.entry == per_cluster {
            self.clusters_done = self.clusters_done.saturating_add(1);
            // A sized directory ends after its length; the root at the end of its chain, which
            // may be no longer than a directory may be.
            let limit = self.dir.len.unwrap_or(MAX_DIRECTORY);
            let past_limit = self.clusters_done >= heap.clusters_for(limit);
            if self.dir.len.is_some() && past_limit {
                self.finished = true;
                return Ok(None);
            }
            let next = if self.dir.contiguous {
                Next::Cluster(self.cluster.saturating_add(1))
            } else {
                volume.fat_next(self.cluster).await?
            };
            match next {
                Next::Cluster(_) if past_limit => return Err(Refusal::ChainTooLong.into()),
                Next::Cluster(c) => self.cluster = c,
                Next::End if self.dir.len.is_some() => return Err(Refusal::ChainTooShort.into()),
                Next::End => {
                    self.finished = true;
                    return Ok(None);
                }
            }
            self.entry = 0;
        }
        let byte_in_cluster = self.entry.saturating_mul(ENTRY_SIZE as u64);
        let lba = volume.cluster_lba(self.cluster).saturating_add(byte_in_cluster >> 9);
        let at = usize::try_from(byte_in_cluster & 511).unwrap_or(0);
        let sector = volume.read_sector(lba).await?;
        let raw = sector
            .get(at..at.saturating_add(ENTRY_SIZE))
            .and_then(|e| Raw::try_from(e).ok())
            .unwrap_or([0; ENTRY_SIZE]);
        self.last = Pos { lba, index: u8::try_from(at >> 5).unwrap_or(0) };
        self.entry = self.entry.saturating_add(1);
        Ok(Some(raw))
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
        // Each turn takes an entry from the walk, which ends.
        loop {
            let Some(raw) = self.walk.next(volume).await? else { return Ok(None) };
            // Asked after the walk has crossed into the entry's cluster.
            let first_cluster = self.walk.clusters_done == 0;
            let t = byte(&raw, 0);
            match t {
                END_OF_DIRECTORY => return Ok(Some(Item::End(self.walk.last))),
                _ if !in_use(t) => return Ok(Some(Item::Unused(self.walk.last))),
                BITMAP | UPCASE | LABEL if root => return Ok(Some(Item::Root(raw, first_cluster))),
                BITMAP | UPCASE | LABEL => return Err(Refusal::RootOnlyEntry(t).into()),
                FILE => return self.file_set(volume, &raw).await.map(|e| Some(Item::File(e))),
                TEXFAT_PADDING => return Err(Refusal::TexFatPadding.into()),
                _ if is_secondary(t) => return Err(Refusal::OrphanSecondary(t).into()),
                _ if is_benign(t) => self.skip_benign_set(volume, &raw).await?,
                _ => return Err(Refusal::UnknownCriticalPrimary(t).into()),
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

    async fn file_set<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
        primary: &Raw,
    ) -> Result<Entry, Error<D::Error>> {
        let mut set = Builder::new(primary)?;
        while !set.complete() {
            let raw = self.walk.next(volume).await?.ok_or(Refusal::TruncatedSet)?;
            set.add(&raw)?;
        }
        Ok(set.finish(volume.heap())?)
    }

    /// Skips a benign primary entry the crate does not use, such as a volume GUID, and its
    /// secondaries, after checking the set's checksum.
    async fn skip_benign_set<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
        primary: &Raw,
    ) -> Result<(), Error<D::Error>> {
        let count = byte(primary, 1);
        let mut sum = crate::entry::checksum_entry(0, primary, true);
        for _ in 0..count {
            let raw = self.walk.next(volume).await?.ok_or(Refusal::TruncatedSet)?;
            let t = byte(&raw, 0);
            if !in_use(t) || !is_secondary(t) {
                return Err(Refusal::TruncatedSet.into());
            }
            sum = crate::entry::checksum_entry(sum, &raw, false);
        }
        if sum != crate::le::u16_at(primary, 2) {
            return Err(Refusal::SetChecksum.into());
        }
        Ok(())
    }
}
