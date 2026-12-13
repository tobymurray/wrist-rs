//! Opening a volume without I/O: a state machine that names the sector it needs next, is fed
//! it, and ends with the volume's checked layout or the refusal of the first check that fails.
//!
//! Each step takes one sector and does a bounded amount of work on it: at most a sector of
//! checksum or up-case table, one directory entry, or one FAT or bitmap lookup.

use core::convert::Infallible;

use crate::boot::{self, Boot, CHECKSUM_SECTOR, REGION};
use crate::dir::{self, Dir, Item, Sets, Walk};
use crate::drive::{Core, Sector, Step};
use crate::entry::{Heap, BITMAP, LABEL, MAX_DIRECTORY, UPCASE};
use crate::file::Extent;
use crate::le::{byte, u16_at, u32_at, u64_at};
use crate::upcase::{self, Check};
use crate::volume::{Geometry, Next};
use crate::{mbr, Lba, Refusal, SECTOR_SIZE};

/// What opening found: everything a volume keeps besides its device and sector.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Opened {
    pub geometry: Geometry,
    pub bitmap: Extent,
    pub upcase: Extent,
    pub upcase_checksum: u32,
    pub label: [u16; 11],
    pub label_len: u8,
}

impl Opened {
    /// Nothing yet: what a volume holds while it opens.
    pub(crate) fn empty() -> Self {
        Opened {
            geometry: Geometry { boot: Boot::default(), start: 0, checksum: 0 },
            bitmap: NO_EXTENT,
            upcase: NO_EXTENT,
            upcase_checksum: 0,
            label: [0; 11],
            label_len: 0,
        }
    }

    pub(crate) fn heap(&self) -> Heap {
        self.geometry.heap()
    }

    /// The allocation bitmap's first device sector. Its clusters are one run, as opening
    /// checked.
    pub(crate) fn bitmap_lba(&self) -> Lba {
        self.geometry.cluster_lba(self.bitmap.first_cluster)
    }
}

/// The metadata whose clusters must be allocated in the bitmap, in the order checked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Meta {
    Bitmap,
    Upcase,
    Root,
}

#[allow(clippy::large_enum_variant, reason = "no allocation; one phase at a time, in place")]
enum Phase {
    /// The MBR, for this partition.
    Mbr(usize),
    /// A boot region's sector `at`, the checksum so far and the boot sector parsed.
    Boot {
        backup: bool,
        at: Lba,
        sum: u32,
        boot: Boot,
    },
    /// The root, every entry set in it.
    Root {
        walk: Walk,
        sets: Sets,
    },
    /// The bitmap's FAT entry `i` (from 1), of `cluster`.
    BitmapRun {
        cluster: u32,
        i: u64,
    },
    /// The up-case table at `pos`, in its cluster `index`; `fat` when the FAT was asked for.
    Upcase {
        cluster: u32,
        index: u64,
        pos: u64,
        fat: bool,
        check: Check,
    },
    /// The bitmap bit of the metadata's cluster `i`, or its FAT entry when `fat`.
    Allocated {
        meta: Meta,
        cluster: u32,
        i: u64,
        fat: bool,
    },
    Done,
}

impl<F: From<Refusal>> Core<F> for Open {
    type W = Infallible;

    fn start(&mut self, _: &Opened) -> Result<Step, F> {
        Ok(self.need()?)
    }

    fn feed(&mut self, _: &Opened, s: &Sector) -> Result<Step, F> {
        self.take(s)?;
        Ok(self.need()?)
    }
}

/// The device sector of a boot sector at `start`, if the main boot region is below device
/// sector 2^32: the crate counts device sectors in 32 bits. The volume's end, past the backup
/// region, is checked once the boot sector gives its length.
fn boot_start(start: u64) -> Result<Lba, Refusal> {
    start
        .checked_add(u64::from(REGION))
        .filter(|&end| end <= 1 << Lba::BITS)
        .and_then(|_| Lba::try_from(start).ok())
        .ok_or(Refusal::VolumeLength)
}

/// Opening a volume, stepped a sector at a time.
pub(crate) struct Open {
    v: Opened,
    /// The partition's length in sectors, if opened from an MBR.
    partition: Option<u64>,
    main_sum: u32,
    seen_bitmap: bool,
    seen_upcase: bool,
    seen_label: bool,
    phase: Phase,
}

const NO_EXTENT: Extent = Extent { first_cluster: 0, data_len: 0, valid_len: 0, contiguous: false };

impl Open {
    /// Opens the volume whose boot sector is device sector `start`; `partition` is the length
    /// of the partition it is in, if known.
    ///
    /// # Errors
    ///
    /// `VolumeLength` if the boot regions are not all below device sector 2^32.
    pub(crate) fn new(start: u64, partition: Option<u64>) -> Result<Self, Refusal> {
        Ok(Self::with(
            boot_start(start)?,
            partition,
            Phase::Boot { backup: false, at: 0, sum: 0, boot: Boot::default() },
        ))
    }

    /// Opens the volume in partition `index` of the MBR in device sector 0.
    pub(crate) fn partition(index: usize) -> Self {
        Self::with(0, None, Phase::Mbr(index))
    }

    fn with(start: Lba, partition: Option<u64>, phase: Phase) -> Self {
        let mut v = Opened::empty();
        v.geometry.start = start;
        Open {
            v,
            partition,
            main_sum: 0,
            seen_bitmap: false,
            seen_upcase: false,
            seen_label: false,
            phase,
        }
    }

    /// What opening found, once it is done.
    pub(crate) fn opened(&self) -> Opened {
        self.v
    }

    /// The sector the current phase needs, moving through phases that need none.
    fn need(&mut self) -> Result<Step, Refusal> {
        let g = self.v.geometry;
        let heap = g.heap();
        // Each turn either names a sector or moves to a later phase, so at most once a phase.
        loop {
            let next = match &mut self.phase {
                Phase::Mbr(_) => return Ok(Step::Read(0)),
                Phase::Boot { backup, at, .. } => {
                    let region = if *backup { g.start.saturating_add(REGION) } else { g.start };
                    return Ok(Step::Read(region.saturating_add(*at)));
                }
                Phase::Root { walk, sets } => {
                    if let Some(lba) = dir::need(walk, sets, &g)? {
                        return Ok(Step::Read(lba));
                    }
                    self.root_scanned()?
                }
                Phase::BitmapRun { cluster, i } => {
                    if *i <= heap.clusters_for(self.v.bitmap.data_len) {
                        return Ok(Step::Read(g.fat_lba(*cluster)));
                    }
                    self.upcase_start()?
                }
                Phase::Upcase { cluster, index, pos, fat, check } => {
                    let len = self.v.upcase.data_len;
                    if *pos >= len {
                        check.finish(self.v.upcase_checksum)?;
                        Phase::Allocated {
                            meta: Meta::Bitmap,
                            cluster: self.v.bitmap.first_cluster,
                            i: 0,
                            fat: false,
                        }
                    } else {
                        *fat = pos.checked_shr(heap.cluster_bytes_shift).unwrap_or(0) > *index;
                        if *fat {
                            if index.saturating_add(1) >= heap.clusters_for(len) {
                                return Err(Refusal::ChainTooShort);
                            }
                            return Ok(Step::Read(g.fat_lba(*cluster)));
                        }
                        // Less than a cluster, at most 32 MiB.
                        let in_cluster =
                            u32::try_from(*pos & heap.cluster_bytes().saturating_sub(1))
                                .unwrap_or(0);
                        return Ok(Step::Read(
                            g.cluster_lba(*cluster).saturating_add(in_cluster >> 9),
                        ));
                    }
                }
                Phase::Allocated { meta, cluster, i, fat } => {
                    if *fat {
                        return Ok(Step::Read(g.fat_lba(*cluster)));
                    }
                    let (len, next) = match meta {
                        Meta::Bitmap => (self.v.bitmap.data_len, Meta::Upcase),
                        Meta::Upcase => (self.v.upcase.data_len, Meta::Root),
                        Meta::Root => (MAX_DIRECTORY, Meta::Root),
                    };
                    if *meta == Meta::Root || *i < heap.clusters_for(len) {
                        let (lba, ..) = g.bitmap_bit(self.v.bitmap.first_cluster, *cluster)?;
                        return Ok(Step::Read(lba));
                    }
                    let cluster = match next {
                        Meta::Upcase => self.v.upcase.first_cluster,
                        _ => g.boot.root_cluster,
                    };
                    Phase::Allocated { meta: next, cluster, i: 0, fat: false }
                }
                Phase::Done => return Ok(Step::Done),
            };
            self.phase = next;
        }
    }

    /// Takes the sector the current phase named.
    fn take(&mut self, s: &[u8; SECTOR_SIZE]) -> Result<(), Refusal> {
        let g = self.v.geometry;
        let heap = g.heap();
        match &mut self.phase {
            Phase::Mbr(index) => {
                let p = mbr::partition(s, *index)?;
                self.v.geometry.start = boot_start(p.start)?;
                self.partition = Some(p.sectors);
                self.phase = Phase::Boot { backup: false, at: 0, sum: 0, boot: Boot::default() };
            }
            Phase::Boot { .. } => return self.take_boot(s),
            Phase::Root { walk, sets } => match dir::item(walk, sets, &g, s)? {
                Some(Item::End(_)) => self.phase = self.root_scanned()?,
                Some(Item::Root(raw, first)) => self.root_entry(&raw, first)?,
                _ => {}
            },
            Phase::BitmapRun { cluster, i } => {
                let clusters = heap.clusters_for(self.v.bitmap.data_len);
                let want = if *i == clusters {
                    Next::End
                } else {
                    Next::Cluster(cluster.saturating_add(1))
                };
                // An entry outside the heap is as much a break in the run as a wrong one.
                if g.fat_entry(s, *cluster) != Ok(want) {
                    return Err(Refusal::BitmapNotContiguous);
                }
                *cluster = cluster.saturating_add(1);
                *i = i.saturating_add(1);
            }
            Phase::Upcase { cluster, index, pos, fat, check } => {
                if *fat {
                    match g.fat_entry(s, *cluster)? {
                        Next::Cluster(c) => *cluster = c,
                        Next::End => return Err(Refusal::ChainTooShort),
                    }
                    *index = index.saturating_add(1);
                } else {
                    let offset = usize::try_from(*pos & 511).unwrap_or(0);
                    let left = self.v.upcase.data_len.saturating_sub(*pos);
                    let take = SECTOR_SIZE
                        .saturating_sub(offset)
                        .min(usize::try_from(left).unwrap_or(usize::MAX));
                    for &b in s.get(offset..offset.saturating_add(take)).unwrap_or(&[]) {
                        check.feed(b);
                    }
                    *pos = pos.saturating_add(take as u64);
                }
            }
            Phase::Allocated { meta, cluster, i, fat } => {
                if *fat {
                    *fat = false;
                    match (g.fat_entry(s, *cluster)?, *meta) {
                        (Next::End, Meta::Root) => self.phase = Phase::Done,
                        (Next::End, _) => return Err(Refusal::ChainTooShort),
                        // The scan stopped at the root's end-of-directory entry, so the chain
                        // may go on past where it read, but no further than a directory may.
                        (Next::Cluster(_), Meta::Root)
                            if *i >= heap.clusters_for(MAX_DIRECTORY) =>
                        {
                            return Err(Refusal::ChainTooLong)
                        }
                        (Next::Cluster(c), _) => *cluster = c,
                    }
                    return Ok(());
                }
                let (_, at, mask) = g.bitmap_bit(self.v.bitmap.first_cluster, *cluster)?;
                if byte(s, at) & mask == 0 {
                    return Err(Refusal::MetadataNotAllocated);
                }
                *i = i.saturating_add(1);
                match meta {
                    // The bitmap is one run.
                    Meta::Bitmap => *cluster = cluster.saturating_add(1),
                    Meta::Upcase => *fat = *i < heap.clusters_for(self.v.upcase.data_len),
                    Meta::Root => *fat = true,
                }
            }
            Phase::Done => {}
        }
        Ok(())
    }

    /// Takes a boot region's sector.
    fn take_boot(&mut self, s: &[u8; SECTOR_SIZE]) -> Result<(), Refusal> {
        let g = self.v.geometry;
        let Phase::Boot { backup, at, sum, boot } = &mut self.phase else { return Ok(()) };
        if *at == 0 {
            *boot = match boot::parse(s) {
                Ok(b) => b,
                Err(_) if *backup => return Err(Refusal::BackupDiffers),
                Err(r) => return Err(r),
            };
            *sum = boot::checksum(0, s, true);
        } else if *at < CHECKSUM_SECTOR {
            *sum = boot::checksum(*sum, s, false);
        } else if !boot::checksum_sector_holds(s, *sum) {
            return Err(if *backup {
                Refusal::BackupBootChecksum
            } else {
                Refusal::MainBootChecksum
            });
        } else if *backup {
            if !boot.same_volume(&g.boot) || *sum != self.main_sum {
                return Err(Refusal::BackupDiffers);
            }
            let walk = Walk::new(Dir::root(g.boot.root_cluster));
            self.phase = Phase::Root { walk, sets: Sets::default() };
            return Ok(());
        } else {
            let (start, b) = (g.start, *boot);
            if b.partition_offset != 0 && b.partition_offset != u64::from(start) {
                return Err(Refusal::PartitionOffset);
            }
            if u64::from(start).saturating_add(b.volume_length) > 1 << Lba::BITS {
                return Err(Refusal::VolumeLength);
            }
            if self.partition.is_some_and(|p| b.volume_length > p) {
                return Err(Refusal::VolumeExceedsPartition);
            }
            self.v.geometry.boot = b;
            self.main_sum = *sum;
            self.v.geometry.checksum = *sum;
            self.phase = Phase::Boot { backup: true, at: 0, sum: 0, boot: Boot::default() };
            return Ok(());
        }
        *at = at.saturating_add(1);
        Ok(())
    }

    /// Keeps a critical entry of the root.
    fn root_entry(&mut self, raw: &[u8; 32], in_first_cluster: bool) -> Result<(), Refusal> {
        let extent = |contiguous| Extent {
            first_cluster: u32_at(raw, 20),
            data_len: u64_at(raw, 24),
            valid_len: u64_at(raw, 24),
            contiguous,
        };
        match byte(raw, 0) {
            BITMAP => {
                if byte(raw, 1) & 1 != 0 {
                    return Err(Refusal::BitmapForSecondFat);
                }
                if self.seen_bitmap {
                    return Err(Refusal::DuplicateBitmap);
                }
                if !in_first_cluster {
                    return Err(Refusal::BitmapNotInFirstCluster);
                }
                self.seen_bitmap = true;
                self.v.bitmap = extent(true);
            }
            UPCASE => {
                if self.seen_upcase {
                    return Err(Refusal::DuplicateUpcase);
                }
                self.seen_upcase = true;
                self.v.upcase = extent(false);
                self.v.upcase_checksum = u32_at(raw, 4);
            }
            LABEL => {
                if self.seen_label {
                    return Err(Refusal::DuplicateVolumeLabel);
                }
                self.seen_label = true;
                let count = byte(raw, 1);
                if count > 11 {
                    return Err(Refusal::VolumeLabel);
                }
                self.v.label_len = count;
                for (i, c) in self.v.label.iter_mut().enumerate() {
                    *c = u16_at(raw, i.saturating_mul(2).saturating_add(2));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The root is scanned: it must have had a bitmap and an up-case table, and the bitmap a
    /// bit for each cluster, in the heap.
    fn root_scanned(&self) -> Result<Phase, Refusal> {
        if !self.seen_bitmap {
            return Err(Refusal::NoBitmap);
        }
        if !self.seen_upcase {
            return Err(Refusal::NoUpcase);
        }
        let heap = self.v.geometry.heap();
        let b = self.v.bitmap;
        if b.data_len != u64::from(heap.cluster_count).div_ceil(8) {
            return Err(Refusal::BitmapLength);
        }
        if !heap.fits(b.first_cluster, b.data_len, true) {
            return Err(Refusal::BitmapCluster);
        }
        Ok(Phase::BitmapRun { cluster: b.first_cluster, i: 1 })
    }

    /// The bitmap is one run: the up-case table's length and place come next, then its bytes.
    fn upcase_start(&self) -> Result<Phase, Refusal> {
        let u = self.v.upcase;
        if u.data_len == 0 || !u.data_len.is_multiple_of(2) || u.data_len > upcase::MAX_LEN {
            return Err(Refusal::UpcaseLength);
        }
        if !self.v.geometry.heap().fits(u.first_cluster, u.data_len, false) {
            return Err(Refusal::UpcaseCluster);
        }
        Ok(Phase::Upcase {
            cluster: u.first_cluster,
            index: 0,
            pos: 0,
            fat: false,
            check: Check::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BlockDevice, Volume};
    use std::collections::BTreeMap;
    use std::vec::Vec;

    /// A fixture's nonzero sectors, by index; every other sector is zero.
    fn sectors(name: &str) -> BTreeMap<Lba, [u8; SECTOR_SIZE]> {
        let path = std::format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let file = std::fs::read(path).unwrap();
        let recs = file[8..].as_chunks::<516>().0;
        recs.iter()
            .map(|r| (u32::from_le_bytes(r[..4].try_into().unwrap()), r[4..].try_into().unwrap()))
            .collect()
    }

    /// Opening driven without an executor: read, feed, until done or refused.
    fn open_blocking(
        read: impl Fn(Lba) -> [u8; SECTOR_SIZE],
        mut open: Open,
    ) -> (Result<Opened, Refusal>, Vec<Lba>) {
        let (r, lbas) = crate::drive::tests::blocking(&mut open, &Opened::empty(), read);
        (r.map(|()| open.opened()), lbas)
    }

    struct Map<'a>(&'a BTreeMap<Lba, [u8; SECTOR_SIZE]>);
    impl BlockDevice for Map<'_> {
        type Error = ();
        #[allow(clippy::unused_async_trait_impl, reason = "a sync device, awaited")]
        async fn read(&mut self, lba: u64, s: &mut [u8; SECTOR_SIZE]) -> Result<(), ()> {
            let lba = Lba::try_from(lba).unwrap();
            *s = self.0.get(&lba).copied().unwrap_or([0; SECTOR_SIZE]);
            Ok(())
        }
    }

    #[test]
    fn a_blocking_driver_opens_what_the_async_one_does() {
        for name in ["mkexfatfs-512.sparse", "mkexfatfs-4k.sparse", "mkexfatfs-32k.sparse"] {
            let map = sectors(name);
            let read = |lba| map.get(&lba).copied().unwrap_or([0; SECTOR_SIZE]);
            let (o, lbas) = open_blocking(read, Open::new(0, None).unwrap());
            let o = o.unwrap();
            let v = embassy_futures::block_on(Volume::open(Map(&map), 0)).unwrap();
            assert_eq!(v.geometry(), &o.geometry, "{name}");
            assert_eq!(v.bitmap(), (o.bitmap.first_cluster, o.bitmap.data_len));
            assert_eq!(v.upcase_table().2, o.upcase_checksum);
            std::println!("{name}: {} steps", lbas.len());
        }
    }

    /// Polls `f` with a waker that does nothing until it is ready, counting the times it was
    /// pending.
    fn pending_polls<F: core::future::Future>(f: F) -> (F::Output, usize) {
        let mut f = core::pin::pin!(f);
        let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
        let mut pending = 0;
        loop {
            match f.as_mut().poll(&mut cx) {
                core::task::Poll::Ready(r) => return (r, pending),
                core::task::Poll::Pending => pending += 1,
            }
        }
    }

    #[test]
    fn a_driver_yields_after_every_eight_steps_though_no_read_does() {
        let map = sectors("mkexfatfs-4k.sparse");
        let read = |lba| map.get(&lba).copied().unwrap_or([0; SECTOR_SIZE]);
        let (_, lbas) = open_blocking(read, Open::new(0, None).unwrap());
        let (v, pending) = pending_polls(Volume::open(Map(&map), 0));
        assert!(v.is_ok());
        assert!(lbas.len() > 16);
        assert_eq!(pending, lbas.len() / usize::from(crate::drive::STEPS_PER_YIELD));
    }

    #[test]
    fn a_spoiled_byte_is_refused_or_opened_in_a_bounded_number_of_steps() {
        // Each byte of the boot sector and the root's first sector spoiled in turn, stepped
        // with no executor at all: every run ends.
        let map = sectors("mkexfatfs-4k.sparse");
        let (Ok(o), _) = open_blocking(
            |l| map.get(&l).copied().unwrap_or([0; 512]),
            Open::new(0, None).unwrap(),
        ) else {
            panic!()
        };
        let root = o.geometry.cluster_lba(o.geometry.boot.root_cluster);
        for lba in [0, root] {
            for at in 0..SECTOR_SIZE {
                let mut spoiled = map.clone();
                spoiled.entry(lba).or_insert([0; SECTOR_SIZE])[at] ^= 0x5A;
                let read = |l| spoiled.get(&l).copied().unwrap_or([0; SECTOR_SIZE]);
                let (_, lbas) = open_blocking(read, Open::new(0, None).unwrap());
                assert!(lbas.len() < 100_000, "{lba} {at}");
            }
        }
    }
}
