//! Reading a file's bytes, a sector at a time, up to its `ValidDataLength`.

use core::convert::Infallible;

use crate::drive::{Core, Sector, Step};
use crate::open::Opened;
use crate::volume::Next;
use crate::{BlockDevice, Error, Lba, Refusal, Volume, SECTOR_SIZE};

/// Where a file or directory's data is: its first cluster, its lengths and whether its
/// clusters are one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Extent {
    pub first_cluster: u32,
    pub data_len: u64,
    pub valid_len: u64,
    pub contiguous: bool,
}

/// A file being read: its extent and a position, which reads advance.
///
/// It reads up to `ValidDataLength`, never past it into the rest of the allocation, and follows
/// a FAT chain one cluster at a time, so moving forward costs one FAT sector read for each
/// cluster crossed, and moving back starts again from the first cluster.
#[derive(Debug, Clone)]
pub struct File {
    extent: Extent,
    pos: u64,
    /// The cluster holding `pos`, or the last one reached, and its index in the file.
    cluster: u32,
    index: u64,
    /// The sector last asked for is the FAT's, for the cluster after `cluster`.
    fat: bool,
}

impl File {
    pub(crate) fn new(extent: Extent) -> Self {
        File { extent, pos: 0, cluster: extent.first_cluster, index: 0, fat: false }
    }

    /// The bytes it holds: its `ValidDataLength`.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.extent.valid_len
    }

    /// Whether it holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.extent.valid_len == 0
    }

    /// Where the next read starts.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Moves to `pos`, or to the end if `pos` is past it. Nothing is read until the next read.
    pub fn seek(&mut self, pos: u64) {
        self.pos = pos.min(self.extent.valid_len);
    }

    /// Reads from the position into `buf` until `buf` is full or the file ends, and returns how
    /// many bytes it read: 0 at the end. It awaits each sector, and each FAT sector a chain
    /// needs, so its work between reads is bounded.
    ///
    /// A read dropped before it returns leaves the position where it was.
    ///
    /// # Errors
    ///
    /// A device error, or a [`Refusal`] if the file's chain is broken: an entry that is not
    /// the next cluster ([`Refusal::FatEntry`]) or an end before its length
    /// ([`Refusal::ChainTooShort`]). A read that fails leaves the position where it got to.
    pub async fn read<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
        buf: &mut [u8],
    ) -> Result<usize, Error<D::Error>> {
        // A copy, kept only once the read returns.
        let mut reading = Reading { file: self.clone(), buf, done: 0 };
        let r = volume.run::<Error<D::Error>>(&mut reading).await;
        // Field by field: a move of the whole out of the future is a `memmove`.
        (self.pos, self.cluster, self.index) =
            (reading.file.pos, reading.file.cluster, reading.file.index);
        r.map(|()| reading.done)
    }

    /// The sector the position needs next: the FAT's, while the position is past the cluster
    /// reached, or the one holding the position; `None` at the end.
    pub(crate) fn need(&mut self, v: &Opened) -> Result<Option<Lba>, Refusal> {
        self.fat = false;
        if self.pos >= self.extent.valid_len {
            return Ok(None);
        }
        let heap = v.heap();
        let want = self.pos.checked_shr(heap.cluster_bytes_shift).unwrap_or(0);
        if want < self.index {
            self.cluster = self.extent.first_cluster;
            self.index = 0;
        }
        let clusters = heap.clusters_for(self.extent.data_len);
        if self.extent.contiguous {
            // A run's cluster is found, not walked to: no work in proportion to the seek. The
            // position is inside the file, so the cluster is inside the run.
            let ahead = u32::try_from(want).unwrap_or(u32::MAX);
            self.cluster = self.extent.first_cluster.saturating_add(ahead);
            self.index = want;
        }
        // A chain, a FAT entry at a time.
        if self.index < want {
            if self.index.saturating_add(1) >= clusters {
                return Err(Refusal::ChainTooShort);
            }
            self.fat = true;
            return Ok(Some(v.geometry.fat_lba(self.cluster)));
        }
        // Less than a cluster, which opening keeps within 32 bits.
        let in_cluster =
            u32::try_from(self.pos & heap.cluster_bytes().saturating_sub(1)).unwrap_or(0);
        Ok(Some(v.geometry.cluster_lba(self.cluster).saturating_add(in_cluster >> 9)))
    }

    /// Takes the sector [`need`](Self::need) asked for, and returns the file's bytes in it from
    /// the position, at most `max`, moving the position past them: none for a FAT sector.
    pub(crate) fn take<'s>(
        &mut self,
        v: &Opened,
        sector: &'s Sector,
        max: usize,
    ) -> Result<&'s [u8], Refusal> {
        if self.fat {
            self.fat = false;
            match v.geometry.fat_entry(sector, self.cluster)? {
                Next::Cluster(c) => self.cluster = c,
                Next::End => return Err(Refusal::ChainTooShort),
            }
            self.index = self.index.saturating_add(1);
            return Ok(&[]);
        }
        let offset = usize::try_from(self.pos & 511).unwrap_or(0);
        let left_in_file = self.extent.valid_len.saturating_sub(self.pos);
        let take = SECTOR_SIZE
            .saturating_sub(offset)
            .min(max)
            .min(usize::try_from(left_in_file).unwrap_or(usize::MAX));
        let bytes = sector.get(offset..offset.saturating_add(take)).unwrap_or(&[]);
        self.pos = self.pos.saturating_add(bytes.len() as u64);
        Ok(bytes)
    }
}

/// A read into a buffer, stepped a sector at a time.
struct Reading<'a> {
    file: File,
    buf: &'a mut [u8],
    done: usize,
}

impl Reading<'_> {
    fn need(&mut self, v: &Opened) -> Result<Step, Refusal> {
        if self.done >= self.buf.len() {
            return Ok(Step::Done);
        }
        Ok(self.file.need(v)?.map_or(Step::Done, Step::Read))
    }
}

impl<F: From<Refusal>> Core<F> for Reading<'_> {
    type W = Infallible;

    fn start(&mut self, v: &Opened) -> Result<Step, F> {
        Ok(self.need(v)?)
    }

    fn feed(&mut self, v: &Opened, sector: &Sector) -> Result<Step, F> {
        let from = self.file.take(v, sector, self.buf.len().saturating_sub(self.done))?;
        if let Some(to) = self.buf.get_mut(self.done..self.done.saturating_add(from.len())) {
            to.copy_from_slice(from);
        }
        self.done = self.done.saturating_add(from.len());
        Ok(self.need(v)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::tests::block_on;
    use crate::volume::tests::{vast, VAST_CLUSTERS, VAST_HEAP};

    /// A run over the whole of [`vast`]'s heap.
    fn run() -> File {
        let len = u64::from(VAST_CLUSTERS) << 9;
        File::new(Extent { first_cluster: 2, data_len: len, valid_len: len, contiguous: true })
    }

    #[test]
    fn a_runs_cluster_is_its_first_plus_the_index_not_a_step_from_the_last_reached() {
        let mut v = vast();
        let mut f = run();
        // A cluster reached that its index does not match, which no read leaves: a walk from it
        // lands elsewhere.
        f.cluster = 1000;
        f.index = 3;
        f.seek(10 << 9);
        assert_eq!(block_on(f.read(&mut v, &mut [0u8; 1])), Ok(1));
        assert_eq!(v.into_device().0, [VAST_HEAP + 10]);
    }

    #[test]
    fn a_read_at_the_end_of_a_vast_run_reads_its_one_sector_at_once() {
        let mut v = vast();
        let mut f = run();
        f.seek(f.len() - 1);
        let t = std::time::Instant::now();
        assert_eq!(block_on(f.read(&mut v, &mut [0u8; 1])), Ok(1));
        let took = t.elapsed();
        assert_eq!(v.into_device().0, [VAST_HEAP + u64::from(VAST_CLUSTERS) - 1]);
        // A walk to it is 4.3e9 steps: seconds, at any opt level.
        assert!(took < std::time::Duration::from_millis(50), "{took:?}");
    }
}
