//! Carrying out an append's plan: its sector writes in order, each verified and shown to the
//! caller's guard before it goes out, the data read back before the commit.

use crate::crc::{crc32, Crc32};
use crate::plan::Plan;
use crate::verify::Verifier;
use crate::write::{Guard, SectorWrite, Source, WriteError, WriteKind};
use crate::{BlockDevice, BlockDeviceWrite, Volume, SECTOR_SIZE};

/// What an append made: the file's run and the CRC-32 of its bytes as read back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Appended {
    /// The run's first cluster.
    pub first_cluster: u32,
    /// The clusters in the run.
    pub clusters: u32,
    /// The [`crc32`](crate::crc32) of the file's bytes, which the run read back with
    /// before the commit. A caller that kept the same CRC while rendering can compare.
    pub crc: u32,
}

/// How many of the file's bytes the run's sector `j` holds.
fn file_bytes(len: u64, j: u64) -> usize {
    let offset = j.saturating_mul(SECTOR_SIZE as u64);
    usize::try_from(len.saturating_sub(offset)).unwrap_or(SECTOR_SIZE).min(SECTOR_SIZE)
}

/// Fills `buf` with the run's sector `j`: the file's bytes, then zeros.
async fn fill<S: Source, E>(
    source: &mut S,
    len: u64,
    j: u64,
    buf: &mut [u8; SECTOR_SIZE],
) -> Result<usize, WriteError<E, S::Error>> {
    let n = file_bytes(len, j);
    let (head, tail) = buf.split_at_mut(n);
    tail.fill(0);
    if n > 0 {
        source
            .read(j.saturating_mul(SECTOR_SIZE as u64), head)
            .await
            .map_err(WriteError::Source)?;
    }
    Ok(n)
}

impl<D: BlockDevice> Volume<D> {
    /// Whether a plan, record or undo made with `serial` and `start` is for this volume.
    pub(crate) fn same_volume<S>(
        &self,
        serial: u32,
        start: u64,
    ) -> Result<(), WriteError<D::Error, S>> {
        let g = self.geometry();
        if g.serial() == serial && g.start() == start {
            Ok(())
        } else {
            Err(WriteError::WrongVolume)
        }
    }
}

impl<D: BlockDeviceWrite> Volume<D> {
    /// Carries out an append's plan, made on this volume with nothing written to it since.
    ///
    /// Before any write it checks, from fresh reads, that the run's bits are still free and
    /// their bitmap sectors otherwise as planned, that the slot is still unused and its sector
    /// otherwise as planned, that the entries it pads are still unused, and that the source's
    /// first sector is what it was. Then, in order:
    ///
    /// 1. each bitmap sector of the run: read, the run's bits set, written, and read back;
    /// 2. each sector of the run, from the source, zeros after the file's end;
    /// 3. each sector of the run read back: the file's bytes must have the CRC they had when
    ///    written, and the rest must be zero;
    /// 4. only if the plan pads: the sector holding the end of the directory, its entries from
    ///    the end on made unused entries that are not the end, written and read back;
    /// 5. the slot's directory sector: read, the entry set put in the slot, written, and read
    ///    back. This is the commit: before it the file does not exist, after it it does.
    ///
    /// Each write is first checked by the plan's [`Verifier`], then shown to `guard`, and only
    /// then made. Every read and write is awaited, so an executor runs between them. The caller
    /// keeps the plan's [`Record`](crate::Record) from before this call until it returns `Ok`
    /// and the caller has marked the work done: after any error or reset, run
    /// [`recover`](Volume::recover) with it before the next append.
    ///
    /// # Errors
    ///
    /// Before any write: [`WriteError::VolumeDirty`], [`WriteError::MediaFailure`],
    /// [`WriteError::WrongVolume`], [`WriteError::Changed`], [`WriteError::SourceChanged`], or
    /// a device error. After the first write: a device error, the source's error,
    /// [`WriteError::Guard`], [`WriteError::Violation`] or [`WriteError::ReadBack`], each
    /// leaving the volume consistent with, at worst, clusters allocated that no entry names.
    pub async fn append<S: Source, G: Guard>(
        &mut self,
        plan: &Plan,
        source: &mut S,
        guard: &mut G,
    ) -> Result<Appended, WriteError<D::Error, S::Error>> {
        self.writable()?;
        self.same_volume(plan.serial, plan.volume_start)?;
        let run = plan.run;
        let (_, bitmap_sectors) = run.sectors();
        let (masked, set, _) = self.run_bits(run).await?;
        let slot = plan.slot;
        let s = self.read_fresh(slot.lba).await?;
        if set != 0
            || masked != plan.bitmap_crc
            || slot.first_in_use(s).is_some()
            || slot.outside_crc(s) != plan.dir_crc
        {
            return Err(WriteError::Changed);
        }
        if let Some(pad) = plan.pad {
            if pad.first_in_use(self.read_fresh(pad.lba).await?).is_some() {
                return Err(WriteError::Changed);
            }
        }
        let mut after = [0u8; SECTOR_SIZE];
        fill(source, plan.len, 0, &mut after).await?;
        if crc32(&after) != plan.first_sector_crc {
            return Err(WriteError::SourceChanged);
        }

        // The writes in the plan's order, each made by the one call below, so that the code
        // that writes is the same for every sector.
        let mut verifier = plan.verifier();
        let (data_lba, data_sectors) = plan.data_sectors();
        let directory_from = bitmap_sectors.saturating_add(data_sectors);
        let (mut written, mut read) = (Crc32::new(), Crc32::new());
        let mut index = 0u64;
        while let Some((lba, kind)) = plan.write(index) {
            if index == directory_from {
                // The run reads back before the directory is touched.
                for j in 0..data_sectors {
                    let lba = data_lba.saturating_add(j);
                    let s = self.read_fresh(lba).await?;
                    let (file, tail) = s.split_at(file_bytes(plan.len, j));
                    read.bytes(file);
                    if tail.iter().any(|&b| b != 0) {
                        return Err(WriteError::ReadBack { lba });
                    }
                }
                if read.value() != written.value() {
                    return Err(WriteError::ReadBack { lba: data_lba });
                }
            }
            if kind == WriteKind::Data {
                let n = fill(source, plan.len, index.saturating_sub(bitmap_sectors), &mut after)
                    .await?;
                written.bytes(after.get(..n).unwrap_or(&[]));
            } else {
                let before = self.read_fresh(lba).await?;
                verifier.build(before, &mut after).map_err(WriteError::Violation)?;
            }
            self.put(&mut verifier, guard, index, (lba, kind), &after).await?;
            if kind != WriteKind::Data {
                self.read_back(lba, &after).await?;
            }
            index = index.saturating_add(1);
        }
        Ok(Appended { first_cluster: run.first, clusters: run.clusters, crc: read.value() })
    }

    /// Checks a write with the verifier and the guard, then makes it. A bitmap or directory
    /// write's before-image is the sector cache, which the read just before filled.
    pub(crate) async fn put<S, G: Guard>(
        &mut self,
        verifier: &mut Verifier<'_>,
        guard: &mut G,
        index: u64,
        (lba, kind): (u64, WriteKind),
        after: &[u8; SECTOR_SIZE],
    ) -> Result<(), WriteError<D::Error, S>> {
        let before = if kind == WriteKind::Data { None } else { self.cached(lba) };
        verifier.check(lba, before, after).map_err(WriteError::Violation)?;
        if !guard.admit(&SectorWrite { index, lba, kind, before, after }) {
            return Err(WriteError::Guard { index, lba });
        }
        self.write_sector(lba, after).await.map_err(WriteError::Device)
    }

    /// Reads a sector just written afresh: it must hold what was written.
    pub(crate) async fn read_back<S>(
        &mut self,
        lba: u64,
        want: &[u8; SECTOR_SIZE],
    ) -> Result<(), WriteError<D::Error, S>> {
        if self.read_fresh(lba).await? == want {
            Ok(())
        } else {
            Err(WriteError::ReadBack { lba })
        }
    }
}
