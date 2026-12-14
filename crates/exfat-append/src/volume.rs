//! A mounted volume: its geometry, what opening checked, its one-sector cache, and the calls
//! that read it.

use core::convert::Infallible;

use crate::boot::Boot;
use crate::dir::{Dir, Entries, Find};
use crate::drive::{Core, Sector, Step};
use crate::entry::{name_char_allowed, Entry, Heap, MAX_DIRECTORY, MAX_NAME};
use crate::le::{byte, u32_at};
use crate::open::{Open, Opened};
use crate::{BlockDevice, Error, Lba, Refusal, SECTOR_SIZE};
use core::sync::atomic::{AtomicU32, Ordering};

/// The opens of volumes so far, by every volume of the program: each open takes the next
/// number, which tells an [`AppendDir`](crate::AppendDir) it made from any other's.
static OPENS: AtomicU32 = AtomicU32::new(0);

/// What follows a cluster in a FAT chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Next {
    Cluster(u32),
    End,
}

const FAT_END: u32 = 0xFFFF_FFFF;

/// The layout of a volume, from its boot sector, every field checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub(crate) boot: Boot,
    /// The device sector of the boot sector. Opening checked that the volume ends by device
    /// sector 2^32, so every sector of it is a [`Lba`].
    pub(crate) start: Lba,
    /// The main boot region's checksum.
    pub(crate) checksum: u32,
}

impl Geometry {
    /// The device sector the volume starts at: its boot sector.
    #[must_use]
    pub fn start(&self) -> u32 {
        self.start
    }

    /// `VolumeLength`, in sectors.
    #[must_use]
    pub fn volume_length(&self) -> u64 {
        self.boot.volume_length
    }

    /// `FatOffset`, in sectors from the volume's start.
    #[must_use]
    pub fn fat_offset(&self) -> u32 {
        self.boot.fat_offset
    }

    /// `FatLength`, in sectors.
    #[must_use]
    pub fn fat_length(&self) -> u32 {
        self.boot.fat_length
    }

    /// `ClusterHeapOffset`, in sectors from the volume's start.
    #[must_use]
    pub fn cluster_heap_offset(&self) -> u32 {
        self.boot.heap_offset
    }

    /// `ClusterCount`: clusters 2 to `ClusterCount + 1` make the heap.
    #[must_use]
    pub fn cluster_count(&self) -> u32 {
        self.boot.cluster_count
    }

    /// The size of a cluster in bytes.
    #[must_use]
    pub fn cluster_size(&self) -> u32 {
        1u32.checked_shl(u32::from(self.boot.cluster_shift).saturating_add(9)).unwrap_or(0)
    }

    /// `FirstClusterOfRootDirectory`.
    #[must_use]
    pub fn root_cluster(&self) -> u32 {
        self.boot.root_cluster
    }

    /// `VolumeSerialNumber`.
    #[must_use]
    pub fn serial(&self) -> u32 {
        self.boot.serial
    }

    /// The main boot region's checksum, as its checksum sector holds it: over its first 11
    /// sectors, so over the serial number and the whole layout, but not `VolumeFlags` or
    /// `PercentInUse`, which a writer may change.
    #[must_use]
    pub fn boot_checksum(&self) -> u32 {
        self.checksum
    }

    /// `VolumeFlags` from the main boot sector: `VolumeDirty` is 0x02 and `MediaFailure` 0x04.
    /// The crate reads volumes with either set; what they mean for a caller is its own choice.
    #[must_use]
    pub fn volume_flags(&self) -> u16 {
        self.boot.flags
    }

    /// `PercentInUse` from the main boot sector: 0 to 100, or 0xFF if unknown.
    #[must_use]
    pub fn percent_in_use(&self) -> u8 {
        self.boot.percent_in_use
    }

    pub(crate) fn heap(&self) -> Heap {
        Heap {
            cluster_count: self.boot.cluster_count,
            cluster_bytes_shift: u32::from(self.boot.cluster_shift).saturating_add(9),
        }
    }

    /// The device sector a cluster of the heap starts at. Callers pass clusters already checked
    /// to be in the heap, whose sectors the geometry checks keep inside the volume.
    pub(crate) fn cluster_lba(&self, cluster: u32) -> Lba {
        let index = cluster.saturating_sub(2);
        self.start
            .saturating_add(self.boot.heap_offset)
            .saturating_add(index.checked_shl(self.boot.cluster_shift.into()).unwrap_or(Lba::MAX))
    }

    /// The device sector holding the FAT entry of `cluster`.
    pub(crate) fn fat_lba(&self, cluster: u32) -> Lba {
        self.start.saturating_add(self.boot.fat_offset).saturating_add(cluster / 128)
    }

    /// The FAT entry of `cluster`, from the sector [`fat_lba`](Self::fat_lba) names.
    pub(crate) fn fat_entry(
        &self,
        sector: &[u8; SECTOR_SIZE],
        cluster: u32,
    ) -> Result<Next, Refusal> {
        let at = usize::try_from(cluster % 128).unwrap_or(0).saturating_mul(4);
        let value = u32_at(sector, at);
        if value == FAT_END {
            Ok(Next::End)
        } else if self.heap().contains(value) {
            Ok(Next::Cluster(value))
        } else {
            Err(Refusal::FatEntry { cluster, value })
        }
    }

    /// Where `cluster`'s bit is in a bitmap starting at `bitmap`: its device sector, and the
    /// byte and the mask of the bit in it.
    pub(crate) fn bitmap_bit(
        &self,
        bitmap: u32,
        cluster: u32,
    ) -> Result<(Lba, usize, u8), Refusal> {
        if !self.heap().contains(cluster) {
            return Err(Refusal::FileCluster);
        }
        let bit = cluster.saturating_sub(2);
        let byte_index = bit >> 3;
        let lba = self.cluster_lba(bitmap).saturating_add(byte_index >> 9);
        let at = usize::try_from(byte_index & 511).unwrap_or(0);
        Ok((lba, at, 1u8.checked_shl(bit & 7).unwrap_or(0)))
    }
}

/// An exFAT volume on a [`BlockDevice`], its boot regions, root directory, allocation bitmap
/// and up-case table checked when it was opened.
///
/// It keeps one sector in memory, the last read, so walking a directory reads each of its
/// sectors once.
pub struct Volume<D> {
    pub(crate) device: D,
    /// What opening found.
    pub(crate) v: Opened,
    /// The one-sector cache: every read is fed to a core from here.
    pub(crate) sector: Sector,
    /// The device sector the cache holds, if any.
    pub(crate) sector_lba: Option<Lba>,
    /// This open's number, from [`OPENS`]: no other open of any volume has it.
    pub(crate) open_id: u32,
}

impl<D: BlockDevice> Volume<D> {
    /// Opens the volume in partition `index` (0 to 3) of the MBR in the device's sector 0.
    ///
    /// # Errors
    ///
    /// A device error, or a [`Refusal`]: one of [`partition`](crate::partition)'s, a
    /// `VolumeLength` larger than the partition, or any of [`open`](Self::open)'s.
    pub async fn open_partition(device: D, index: usize) -> Result<Self, Error<D::Error>> {
        Self::opening(device, 0, Some(index)).await
    }

    /// Opens the volume whose boot sector is the device's sector `start`.
    ///
    /// It reads and checks, in order: the main boot region, including its checksum; the backup
    /// boot region, which must be a copy of it; the whole root directory, every entry set in it,
    /// and its allocation bitmap, up-case table and volume label entries; that the bitmap's
    /// clusters are one run in the FAT; the up-case table's checksum and its ASCII range; and
    /// that the bitmap marks the clusters of the bitmap, the up-case table and the root as
    /// allocated, each sector read awaited in turn.
    ///
    /// # Errors
    ///
    /// A device error, or the [`Refusal`] for the first check that fails.
    pub async fn open(device: D, start: u64) -> Result<Self, Error<D::Error>> {
        Self::opening(device, start, None).await
    }

    /// Opens from the MBR's partition `index`, or else at `start`. The core is made here, not
    /// passed in, so the future holds it once.
    async fn opening(device: D, start: u64, index: Option<usize>) -> Result<Self, Error<D::Error>> {
        let mut open = match index {
            Some(index) => Open::partition(index),
            None => Open::new(start, None)?,
        };
        let mut volume = Volume {
            device,
            v: Opened::empty(),
            sector: [0; SECTOR_SIZE],
            sector_lba: None,
            open_id: OPENS.fetch_add(1, Ordering::Relaxed),
        };
        volume.run::<Error<D::Error>>(&mut open).await?;
        volume.v = open.opened();
        Ok(volume)
    }

    /// The volume's layout.
    #[must_use]
    pub fn geometry(&self) -> &Geometry {
        &self.v.geometry
    }

    /// The volume label in UTF-16, empty if it has none.
    #[must_use]
    pub fn label(&self) -> &[u16] {
        self.v.label.get(..usize::from(self.v.label_len)).unwrap_or(&[])
    }

    /// The allocation bitmap's first cluster and length in bytes. Its clusters are one run.
    #[must_use]
    pub fn bitmap(&self) -> (u32, u64) {
        (self.v.bitmap.first_cluster, self.v.bitmap.data_len)
    }

    /// The up-case table's first cluster, length in bytes and `TableChecksum`.
    #[must_use]
    pub fn upcase_table(&self) -> (u32, u64, u32) {
        (self.v.upcase.first_cluster, self.v.upcase.data_len, self.v.upcase_checksum)
    }

    /// Gives back the device.
    pub fn into_device(self) -> D {
        self.device
    }

    /// The root directory.
    #[must_use]
    pub fn root(&self) -> Dir {
        Dir::root(self.v.geometry.boot.root_cluster)
    }

    /// Lists a directory's files and directories; see [`Entries`].
    #[must_use]
    pub fn entries(&self, dir: Dir) -> Entries {
        Entries::new(dir)
    }

    /// Finds `name` in `dir`, ignoring ASCII case, as exFAT compares names. It reads the
    /// directory until it finds the name, so at most the whole directory.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidName`] if `name` is not a valid ASCII name; a device error; or the
    /// [`Refusal`] for a malformed entry set met before the name.
    pub async fn find(&mut self, dir: Dir, name: &str) -> Result<Option<Entry>, Error<D::Error>> {
        check_name(name)?;
        let mut find = Find::new(dir, name);
        self.run(&mut find).await?;
        Ok(find.found())
    }

    /// Finds a path from the root, its names separated by `/`, such as `wrist-rs/Activity`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidName`] for an empty path or component; [`Error::NotADirectory`] if a
    /// component before the last is a file; and [`find`](Self::find)'s.
    pub async fn find_path(&mut self, path: &str) -> Result<Option<Entry>, Error<D::Error>> {
        for name in path.split('/') {
            check_name(name)?;
        }
        let mut find = Find::new(self.root(), path);
        self.run(&mut find).await?;
        Ok(find.found())
    }

    /// Whether `cluster` is allocated in the bitmap. Reads one bitmap sector.
    ///
    /// # Errors
    ///
    /// A device error, or [`Refusal::FileCluster`] if `cluster` is not a cluster of the heap.
    pub async fn cluster_allocated(&mut self, cluster: u32) -> Result<bool, Error<D::Error>> {
        let (lba, at, mask) = self.v.geometry.bitmap_bit(self.v.bitmap.first_cluster, cluster)?;
        let mut bit = Bit { lba, at, mask, allocated: false };
        self.run::<Error<D::Error>>(&mut bit).await?;
        Ok(bit.allocated)
    }
}

/// Reads one bit of the allocation bitmap.
struct Bit {
    lba: Lba,
    at: usize,
    mask: u8,
    allocated: bool,
}

impl<F> Core<F> for Bit {
    type W = Infallible;

    fn start(&mut self, _: &Opened) -> Result<Step, F> {
        Ok(Step::Read(self.lba))
    }

    fn feed(&mut self, _: &Opened, sector: &Sector) -> Result<Step, F> {
        self.allocated = byte(sector, self.at) & self.mask != 0;
        Ok(Step::Done)
    }
}

/// How a directory's clusters follow one another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Through {
    /// A run: each is the one after.
    Run,
    /// A chain in the FAT, as long as the directory's length.
    Chain,
    /// The root's chain, to its end.
    Root,
    /// The root's chain, ended.
    Ended,
}

/// Whether every cluster of a directory is allocated in the bitmap, stepped a bitmap or FAT
/// sector at a time: a sized directory's to its length, through its run or its chain; the
/// root's to the end of its chain, which may be no longer than a directory.
#[derive(Debug, Clone)]
pub(crate) struct Allocated {
    cluster: u32,
    /// The clusters left to check: for the root, the most it may still have.
    left: u64,
    through: Through,
    /// The sector asked for is the FAT's, for the cluster after `cluster`.
    fat: bool,
}

impl Allocated {
    pub(crate) fn new(dir: Dir, heap: Heap) -> Self {
        let through = match (dir.len, dir.contiguous) {
            (None, _) => Through::Root,
            (Some(_), true) => Through::Run,
            (Some(_), false) => Through::Chain,
        };
        Allocated {
            cluster: dir.first_cluster,
            left: heap.clusters_for(dir.len.unwrap_or(MAX_DIRECTORY)),
            through,
            fat: false,
        }
    }

    /// The device sector it needs next, or `None` once every cluster is checked.
    pub(crate) fn need(&self, v: &Opened) -> Result<Option<Lba>, Refusal> {
        let g = &v.geometry;
        if self.fat {
            Ok(Some(g.fat_lba(self.cluster)))
        } else if self.through == Through::Ended {
            Ok(None)
        } else if self.left == 0 {
            if self.through == Through::Root {
                Err(Refusal::ChainTooLong)
            } else {
                Ok(None)
            }
        } else {
            Ok(Some(g.bitmap_bit(v.bitmap.first_cluster, self.cluster)?.0))
        }
    }

    /// Takes the sector it named.
    pub(crate) fn feed(&mut self, v: &Opened, sector: &Sector) -> Result<(), Refusal> {
        let g = &v.geometry;
        if self.fat {
            self.fat = false;
            match g.fat_entry(sector, self.cluster)? {
                Next::Cluster(c) => self.cluster = c,
                Next::End if self.through == Through::Root => self.through = Through::Ended,
                Next::End => return Err(Refusal::ChainTooShort),
            }
            return Ok(());
        }
        let (_, at, mask) = g.bitmap_bit(v.bitmap.first_cluster, self.cluster)?;
        if byte(sector, at) & mask == 0 {
            return Err(Refusal::MetadataNotAllocated);
        }
        self.left = self.left.saturating_sub(1);
        match self.through {
            Through::Run => self.cluster = self.cluster.saturating_add(1),
            Through::Chain => self.fat = self.left > 0,
            Through::Root | Through::Ended => self.fat = true,
        }
        Ok(())
    }
}

impl<D> core::fmt::Debug for Volume<D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Volume")
            .field("geometry", &self.v.geometry)
            .field("bitmap", &self.v.bitmap)
            .field("upcase", &self.v.upcase)
            .finish_non_exhaustive()
    }
}

/// A name the crate can look up: 1 to 255 ASCII characters, each allowed in a name.
pub(crate) fn check_name<E>(name: &str) -> Result<(), Error<E>> {
    let ok = !name.is_empty()
        && name.len() <= MAX_NAME
        && name.bytes().all(|b| b.is_ascii() && name_char_allowed(b.into()));
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidName)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::vec::Vec;

    /// A device of zeros that records each sector read.
    pub(crate) struct Zeros(pub Vec<u64>);

    impl BlockDevice for Zeros {
        type Error = ();
        #[allow(clippy::unused_async_trait_impl, reason = "a sync device, awaited")]
        async fn read(&mut self, lba: u64, s: &mut [u8; SECTOR_SIZE]) -> Result<(), ()> {
            self.0.push(lba);
            s.fill(0);
            Ok(())
        }
    }

    /// The clusters of [`vast`]: 512 bytes each, as many as 32-bit sectors leave room for.
    pub(crate) const VAST_CLUSTERS: u32 = 0xFFFF_0000;
    /// Where [`vast`]'s heap starts.
    pub(crate) const VAST_HEAP: u64 = 0x1000;

    /// A volume over a heap of [`VAST_CLUSTERS`], never opened: no image, no memory.
    pub(crate) fn vast() -> Volume<Zeros> {
        let boot = Boot {
            fat_offset: 0x800,
            heap_offset: 0x1000,
            cluster_count: VAST_CLUSTERS,
            cluster_shift: 0,
            ..Boot::default()
        };
        let mut v = Opened::empty();
        v.geometry = Geometry { boot, start: 0, checksum: 0 };
        Volume {
            device: Zeros(Vec::new()),
            v,
            sector: [0; SECTOR_SIZE],
            sector_lba: None,
            open_id: 0,
        }
    }
}
