//! Reading a file's bytes, a sector at a time, up to its `ValidDataLength`.

use crate::volume::Next;
use crate::{BlockDevice, Error, Refusal, Volume, SECTOR_SIZE};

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
}

impl File {
    pub(crate) fn new(extent: Extent) -> Self {
        File { extent, pos: 0, cluster: extent.first_cluster, index: 0 }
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
        let heap = volume.heap();
        let shift = heap.cluster_bytes_shift;
        let mut done = 0usize;
        while done < buf.len() && self.pos < self.extent.valid_len {
            let want = self.pos.checked_shr(shift).unwrap_or(0);
            self.reach(volume, want).await?;
            let in_cluster = self.pos & heap.cluster_bytes().saturating_sub(1);
            let lba = volume.cluster_lba(self.cluster).saturating_add(in_cluster >> 9);
            let offset = usize::try_from(in_cluster & 511).unwrap_or(0);
            let sector = volume.read_sector(lba).await?;
            let left_in_file = self.extent.valid_len.saturating_sub(self.pos);
            let take = SECTOR_SIZE
                .saturating_sub(offset)
                .min(buf.len().saturating_sub(done))
                .min(usize::try_from(left_in_file).unwrap_or(usize::MAX));
            let (Some(from), Some(to)) = (
                sector.get(offset..offset.saturating_add(take)),
                buf.get_mut(done..done.saturating_add(take)),
            ) else {
                break;
            };
            to.copy_from_slice(from);
            done = done.saturating_add(take);
            self.pos = self.pos.saturating_add(take as u64);
        }
        Ok(done)
    }

    /// Moves `cluster` to the file's cluster `want`, from the start if it is behind.
    async fn reach<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
        want: u64,
    ) -> Result<(), Error<D::Error>> {
        if want < self.index {
            self.cluster = self.extent.first_cluster;
            self.index = 0;
        }
        // The file's clusters, which bound the walk.
        let clusters = volume.heap().clusters_for(self.extent.data_len);
        if self.extent.contiguous {
            // A run's cluster is found, not walked to: no work in proportion to the seek. The
            // position is inside the file, so the cluster is inside the run.
            let ahead = u32::try_from(want).unwrap_or(u32::MAX);
            self.cluster = self.extent.first_cluster.saturating_add(ahead);
            self.index = want;
        }
        while self.index < want {
            if self.index.saturating_add(1) >= clusters {
                return Err(Refusal::ChainTooShort.into());
            }
            // A chain, a FAT entry at a time.
            self.cluster = match volume.fat_next(self.cluster).await? {
                Next::Cluster(c) => c,
                Next::End => return Err(Refusal::ChainTooShort.into()),
            };
            self.index = self.index.saturating_add(1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volume::tests::{vast, VAST_CLUSTERS, VAST_HEAP};
    use embassy_futures::block_on;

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
