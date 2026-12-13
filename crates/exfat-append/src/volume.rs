//! A mounted volume: its geometry, checked boot regions and root, and the reads the rest of
//! the crate goes through.

use crate::boot::{self, Boot, CHECKSUM_SECTOR, REGION};
use crate::dir::{Dir, Entries, Item};
use crate::entry::{
    name_char_allowed, Entry, Heap, BITMAP, LABEL, MAX_DIRECTORY, MAX_NAME, UPCASE,
};
use crate::file::{Extent, File};
use crate::le::{byte, u16_at, u32_at, u64_at};
use crate::upcase::{self, Check};
use crate::{mbr, BlockDevice, BlockDeviceWrite, Error, Refusal, SECTOR_SIZE};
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
    boot: Boot,
    /// The device sector of the boot sector.
    start: u64,
    /// The main boot region's checksum.
    checksum: u32,
}

impl Geometry {
    /// The device sector the volume starts at: its boot sector.
    #[must_use]
    pub fn start(&self) -> u64 {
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
    pub(crate) fn cluster_lba(&self, cluster: u32) -> u64 {
        let index = u64::from(cluster.saturating_sub(2));
        self.start
            .saturating_add(self.boot.heap_offset.into())
            .saturating_add(index.checked_shl(self.boot.cluster_shift.into()).unwrap_or(u64::MAX))
    }

    /// The device sector holding the FAT entry of `cluster`.
    pub(crate) fn fat_lba(&self, cluster: u32) -> u64 {
        self.start
            .saturating_add(self.boot.fat_offset.into())
            .saturating_add(u64::from(cluster) / 128)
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
    ) -> Result<(u64, usize, u8), Refusal> {
        if !self.heap().contains(cluster) {
            return Err(Refusal::FileCluster);
        }
        let bit = u64::from(cluster.saturating_sub(2));
        let byte_index = bit >> 3;
        let lba = self.cluster_lba(bitmap).saturating_add(byte_index >> 9);
        let at = usize::try_from(byte_index & 511).unwrap_or(0);
        Ok((lba, at, 1u8.checked_shl(u32::try_from(bit & 7).unwrap_or(0)).unwrap_or(0)))
    }
}

/// An exFAT volume on a [`BlockDevice`], its boot regions, root directory, allocation bitmap
/// and up-case table checked when it was opened.
///
/// It keeps one sector in memory, the last read, so walking a directory reads each of its
/// sectors once.
pub struct Volume<D> {
    device: D,
    geometry: Geometry,
    bitmap: Extent,
    upcase: Extent,
    upcase_checksum: u32,
    label: [u16; 11],
    label_len: u8,
    sector: [u8; SECTOR_SIZE],
    sector_lba: Option<u64>,
    /// This open's number, from [`OPENS`].
    open_id: u32,
}

impl<D: BlockDevice> Volume<D> {
    /// Opens the volume in partition `index` (0 to 3) of the MBR in the device's sector 0.
    ///
    /// # Errors
    ///
    /// A device error, or a [`Refusal`]: one of [`partition`](crate::partition)'s, a
    /// `VolumeLength` larger than the partition, or any of [`open`](Self::open)'s.
    pub async fn open_partition(mut device: D, index: usize) -> Result<Self, Error<D::Error>> {
        let mut sector = [0u8; SECTOR_SIZE];
        device.read(0, &mut sector).await.map_err(Error::Device)?;
        let p = mbr::partition(&sector, index)?;
        Self::open_inner(device, p.start, Some(p.sectors)).await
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
        Self::open_inner(device, start, None).await
    }

    async fn open_inner(
        device: D,
        start: u64,
        partition_sectors: Option<u64>,
    ) -> Result<Self, Error<D::Error>> {
        let mut volume = Volume {
            device,
            geometry: Geometry { boot: Boot::default(), start, checksum: 0 },
            bitmap: Extent { first_cluster: 0, data_len: 0, valid_len: 0, contiguous: true },
            upcase: Extent { first_cluster: 0, data_len: 0, valid_len: 0, contiguous: false },
            upcase_checksum: 0,
            label: [0; 11],
            label_len: 0,
            sector: [0; SECTOR_SIZE],
            sector_lba: None,
            open_id: OPENS.fetch_add(1, Ordering::Relaxed),
        };
        let main = volume.boot_region(start).await?.ok_or(Refusal::MainBootChecksum)?;
        if main.0.partition_offset != 0 && main.0.partition_offset != start {
            return Err(Refusal::PartitionOffset.into());
        }
        if start.checked_add(main.0.volume_length).is_none() {
            return Err(Refusal::VolumeLength.into());
        }
        if partition_sectors.is_some_and(|p| main.0.volume_length > p) {
            return Err(Refusal::VolumeExceedsPartition.into());
        }
        let backup_start = start.saturating_add(REGION);
        match volume.boot_region(backup_start).await {
            Ok(Some((backup, sum))) if backup.same_volume(&main.0) && sum == main.1 => {}
            Ok(None) => return Err(Refusal::BackupBootChecksum.into()),
            Ok(Some(_)) | Err(Error::Refused(_)) => return Err(Refusal::BackupDiffers.into()),
            Err(e) => return Err(e),
        }
        volume.geometry.boot = main.0;
        volume.geometry.checksum = main.1;
        volume.scan_root().await?;
        volume.check_bitmap().await?;
        volume.check_upcase().await?;
        volume.check_metadata_allocated().await?;
        Ok(volume)
    }

    /// Reads a boot region and returns its boot sector and checksum, or `None` if its checksum
    /// sector disagrees.
    async fn boot_region(&mut self, start: u64) -> Result<Option<(Boot, u32)>, Error<D::Error>> {
        let first = self.read_sector(start).await?;
        let boot = boot::parse(first)?;
        let mut sum = boot::checksum(0, first, true);
        for i in 1..CHECKSUM_SECTOR {
            let s = self.read_sector(start.saturating_add(i)).await?;
            sum = boot::checksum(sum, s, false);
        }
        let check = self.read_sector(start.saturating_add(CHECKSUM_SECTOR)).await?;
        Ok(boot::checksum_sector_holds(check, sum).then_some((boot, sum)))
    }

    /// Walks the whole root, checking every entry set, and keeps its critical entries.
    async fn scan_root(&mut self) -> Result<(), Error<D::Error>> {
        let mut entries = Entries::new(self.root());
        let (mut bitmap, mut upcase, mut label) = (None, None, false);
        while let Some(item) = entries.item(self).await? {
            let Item::Root(raw, in_first_cluster) = item else { continue };
            let extent = |contiguous| Extent {
                first_cluster: u32_at(&raw, 20),
                data_len: u64_at(&raw, 24),
                valid_len: u64_at(&raw, 24),
                contiguous,
            };
            match byte(&raw, 0) {
                BITMAP => {
                    if byte(&raw, 1) & 1 != 0 {
                        return Err(Refusal::BitmapForSecondFat.into());
                    }
                    if bitmap.is_some() {
                        return Err(Refusal::DuplicateBitmap.into());
                    }
                    if !in_first_cluster {
                        return Err(Refusal::BitmapNotInFirstCluster.into());
                    }
                    bitmap = Some(extent(true));
                }
                UPCASE => {
                    if upcase.is_some() {
                        return Err(Refusal::DuplicateUpcase.into());
                    }
                    upcase = Some((extent(false), u32_at(&raw, 4)));
                }
                LABEL => {
                    if label {
                        return Err(Refusal::DuplicateVolumeLabel.into());
                    }
                    label = true;
                    let count = byte(&raw, 1);
                    if count > 11 {
                        return Err(Refusal::VolumeLabel.into());
                    }
                    self.label_len = count;
                    for (i, c) in self.label.iter_mut().enumerate() {
                        *c = u16_at(&raw, i.saturating_mul(2).saturating_add(2));
                    }
                }
                _ => {}
            }
        }
        self.bitmap = bitmap.ok_or(Refusal::NoBitmap)?;
        let (upcase, checksum) = upcase.ok_or(Refusal::NoUpcase)?;
        self.upcase = upcase;
        self.upcase_checksum = checksum;
        Ok(())
    }

    /// The bitmap has a bit for each cluster, lies in the heap, and is one run in the FAT.
    async fn check_bitmap(&mut self) -> Result<(), Error<D::Error>> {
        let heap = self.heap();
        let b = self.bitmap;
        if b.data_len != u64::from(heap.cluster_count).div_ceil(8) {
            return Err(Refusal::BitmapLength.into());
        }
        if !heap.fits(b.first_cluster, b.data_len, true) {
            return Err(Refusal::BitmapCluster.into());
        }
        let clusters = heap.clusters_for(b.data_len);
        let mut cluster = b.first_cluster;
        for i in 1..=clusters {
            let want =
                if i == clusters { Next::End } else { Next::Cluster(cluster.saturating_add(1)) };
            match self.fat_next(cluster).await {
                Ok(n) if n == want => {}
                Ok(_) | Err(Error::Refused(Refusal::FatEntry { .. })) => {
                    return Err(Refusal::BitmapNotContiguous.into())
                }
                Err(e) => return Err(e),
            }
            cluster = cluster.saturating_add(1);
        }
        Ok(())
    }

    /// The up-case table's checksum and its ASCII range.
    async fn check_upcase(&mut self) -> Result<(), Error<D::Error>> {
        let u = self.upcase;
        if u.data_len == 0 || !u.data_len.is_multiple_of(2) || u.data_len > upcase::MAX_LEN {
            return Err(Refusal::UpcaseLength.into());
        }
        if !self.heap().fits(u.first_cluster, u.data_len, false) {
            return Err(Refusal::UpcaseCluster.into());
        }
        let mut file = File::new(u);
        let mut check = Check::new();
        // A part of a sector at a time, each read from the sector cache, keeps the future small.
        let mut buf = [0u8; 64];
        loop {
            let n = file.read(self, &mut buf).await?;
            if n == 0 {
                break;
            }
            buf.iter().take(n).for_each(|&b| check.feed(b));
        }
        Ok(check.finish(self.upcase_checksum)?)
    }

    /// The clusters of the bitmap, the up-case table and the root are allocated in the bitmap.
    async fn check_metadata_allocated(&mut self) -> Result<(), Error<D::Error>> {
        self.allocated(Dir::sized(self.bitmap)).await?;
        self.allocated(Dir::sized(self.upcase)).await?;
        // The scan stopped at the root's end-of-directory entry, so the chain may go on past
        // where it read: it is followed to its end.
        self.allocated(self.root()).await
    }

    /// Whether every cluster of `dir` is allocated in the bitmap, read a bitmap or FAT sector
    /// at a time: a sized directory's, or any extent's, up to its length, through its run or
    /// its chain; the root's to the end of its chain, which may be no longer than a directory.
    ///
    /// # Errors
    ///
    /// A device error; [`Refusal::MetadataNotAllocated`] for a cluster free in the bitmap;
    /// [`Refusal::ChainTooShort`] or [`Refusal::ChainTooLong`]; a FAT entry or cluster outside
    /// the heap.
    pub(crate) async fn allocated(&mut self, dir: Dir) -> Result<(), Error<D::Error>> {
        let clusters = self.heap().clusters_for(dir.len.unwrap_or(MAX_DIRECTORY));
        let mut cluster = dir.first_cluster;
        for i in 1..=clusters {
            if !self.cluster_allocated(cluster).await? {
                return Err(Refusal::MetadataNotAllocated.into());
            }
            if dir.len.is_some() && i == clusters {
                return Ok(());
            }
            cluster = if dir.contiguous {
                cluster.saturating_add(1)
            } else {
                match self.fat_next(cluster).await? {
                    Next::Cluster(c) => c,
                    Next::End if dir.len.is_none() => return Ok(()),
                    Next::End => return Err(Refusal::ChainTooShort.into()),
                }
            };
        }
        // Only an empty extent, or a root chain longer than a directory, comes here.
        if dir.len.is_none() {
            Err(Refusal::ChainTooLong.into())
        } else {
            Ok(())
        }
    }

    /// The volume's layout.
    #[must_use]
    pub fn geometry(&self) -> &Geometry {
        &self.geometry
    }

    /// The volume label in UTF-16, empty if it has none.
    #[must_use]
    pub fn label(&self) -> &[u16] {
        self.label.get(..usize::from(self.label_len)).unwrap_or(&[])
    }

    /// The allocation bitmap's first cluster and length in bytes. Its clusters are one run.
    #[must_use]
    pub fn bitmap(&self) -> (u32, u64) {
        (self.bitmap.first_cluster, self.bitmap.data_len)
    }

    /// The up-case table's first cluster, length in bytes and `TableChecksum`.
    #[must_use]
    pub fn upcase_table(&self) -> (u32, u64, u32) {
        (self.upcase.first_cluster, self.upcase.data_len, self.upcase_checksum)
    }

    /// Gives back the device.
    pub fn into_device(self) -> D {
        self.device
    }

    /// The root directory.
    #[must_use]
    pub fn root(&self) -> Dir {
        Dir::root(self.geometry.boot.root_cluster)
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
        let mut entries = self.entries(dir);
        while let Some(e) = entries.next(self).await? {
            if e.name_is(name.as_bytes()) {
                return Ok(Some(e));
            }
        }
        Ok(None)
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
        let mut dir = self.root();
        let mut parts = path.split('/').peekable();
        while let Some(name) = parts.next() {
            let Some(e) = self.find(dir, name).await? else { return Ok(None) };
            if parts.peek().is_none() {
                return Ok(Some(e));
            }
            dir = e.dir().ok_or(Error::NotADirectory)?;
        }
        Err(Error::InvalidName)
    }

    /// Whether `cluster` is allocated in the bitmap. Reads one bitmap sector.
    ///
    /// # Errors
    ///
    /// A device error, or [`Refusal::FileCluster`] if `cluster` is not a cluster of the heap.
    pub async fn cluster_allocated(&mut self, cluster: u32) -> Result<bool, Error<D::Error>> {
        let (lba, at, mask) = self.geometry.bitmap_bit(self.bitmap.first_cluster, cluster)?;
        Ok(byte(self.read_sector(lba).await?, at) & mask != 0)
    }

    /// This open's number: no other open of any volume has it.
    pub(crate) fn open_id(&self) -> u32 {
        self.open_id
    }

    pub(crate) fn heap(&self) -> Heap {
        self.geometry.heap()
    }

    /// The device sector a cluster of the heap starts at; see [`Geometry::cluster_lba`].
    pub(crate) fn cluster_lba(&self, cluster: u32) -> u64 {
        self.geometry.cluster_lba(cluster)
    }

    /// The FAT entry of `cluster`, which must be in the heap.
    pub(crate) async fn fat_next(&mut self, cluster: u32) -> Result<Next, Error<D::Error>> {
        let g = self.geometry;
        Ok(g.fat_entry(self.read_sector(g.fat_lba(cluster)).await?, cluster)?)
    }

    /// The allocation bitmap's first device sector. Its clusters are one run, as opening
    /// checked.
    pub(crate) fn bitmap_lba(&self) -> u64 {
        self.cluster_lba(self.bitmap.first_cluster)
    }

    /// The allocation bitmap's length in bytes.
    pub(crate) fn bitmap_len(&self) -> u64 {
        self.bitmap.data_len
    }

    /// Reads a sector from the device, not the cache: what is on the device now.
    pub(crate) async fn read_fresh(
        &mut self,
        lba: u64,
    ) -> Result<&[u8; SECTOR_SIZE], Error<D::Error>> {
        self.sector_lba = None;
        self.read_sector(lba).await
    }

    /// The cached sector, if it is `lba`.
    pub(crate) fn cached(&self, lba: u64) -> Option<&[u8; SECTOR_SIZE]> {
        (self.sector_lba == Some(lba)).then_some(&self.sector)
    }

    /// Reads a sector through the one-sector cache.
    pub(crate) async fn read_sector(
        &mut self,
        lba: u64,
    ) -> Result<&[u8; SECTOR_SIZE], Error<D::Error>> {
        if self.sector_lba != Some(lba) {
            self.sector_lba = None;
            self.device.read(lba, &mut self.sector).await.map_err(Error::Device)?;
            self.sector_lba = Some(lba);
        }
        Ok(&self.sector)
    }
}

impl<D: BlockDeviceWrite> Volume<D> {
    /// Writes a sector. The cache forgets what it held, so the next read of any sector goes to
    /// the device.
    pub(crate) async fn write_sector(
        &mut self,
        lba: u64,
        sector: &[u8; SECTOR_SIZE],
    ) -> Result<(), D::Error> {
        self.sector_lba = None;
        self.device.write(lba, sector).await
    }
}

impl<D> core::fmt::Debug for Volume<D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Volume")
            .field("geometry", &self.geometry)
            .field("bitmap", &self.bitmap)
            .field("upcase", &self.upcase)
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
        let none = Extent { first_cluster: 0, data_len: 0, valid_len: 0, contiguous: true };
        Volume {
            device: Zeros(Vec::new()),
            geometry: Geometry { boot, start: 0, checksum: 0 },
            bitmap: none,
            upcase: none,
            upcase_checksum: 0,
            label: [0; 11],
            label_len: 0,
            sector: [0; SECTOR_SIZE],
            sector_lba: None,
            open_id: 0,
        }
    }
}
