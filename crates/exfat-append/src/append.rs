//! Carrying out an append's plan: its sector writes in order, each verified and shown to the
//! caller's guard before it goes out, the data read back before the commit.
//!
//! The safety argument, in one place:
//!
//! - **The order is the plan's list.** [`Plan::write`] lists every sector write, and the
//!   append's [`Verifier`](crate::Verifier) admits only the next one in that list. The core
//!   here asks the verifier what comes next, and nothing else decides it: the bitmap sectors,
//!   the run's sectors, the padding, the commit.
//! - **Nothing is written until the volume is as planned.** Before the first write, fresh reads
//!   show the run's bits still free and their sectors otherwise unchanged, the slot and the
//!   padding still unused and their sector otherwise unchanged, and the source's first sector
//!   unchanged.
//! - **Every write is built from what it changes.** A bitmap or directory write is read afresh
//!   just before, built by the verifier from that before-image, checked by it, shown to the
//!   guard, written, and read back. A data write is the source's bytes, checked by the verifier
//!   to be the run's next sector, and shown to the guard.
//! - **The commit comes last.** The run reads back, its CRC and its zero tail, before the first
//!   directory write; a failure anywhere stops the append with the file not in the directory.

use crate::crc::{crc32, Crc32};
use crate::drive::{file_bytes, Core, Put, Sector, Step, WriteCore};
use crate::open::Opened;
use crate::plan::{writable, Plan};
use crate::recover::RunBits;
use crate::verify::Verifier;
use crate::write::{Guard, Source, WriteError, WriteKind};
use crate::{BlockDeviceWrite, Lba, Volume, SECTOR_BYTES, SECTOR_SIZE};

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

/// Whether a plan or undo made with `serial`, `checksum` and `start` is for this volume.
pub(crate) fn same_volume<E, S>(
    v: &Opened,
    serial: u32,
    checksum: u32,
    start: Lba,
) -> Result<(), WriteError<E, S>> {
    let g = &v.geometry;
    if g.serial() == serial && g.boot_checksum() == checksum && g.start == start {
        Ok(())
    } else {
        Err(WriteError::WrongVolume)
    }
}

/// A program's writes, an append's or an undo's, each the next its verifier admits, made out of
/// one buffer.
pub(crate) struct Cursor<'a> {
    verifier: Verifier<'a>,
    /// What the write being made puts out.
    pub buf: Sector,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(verifier: Verifier<'a>) -> Self {
        Cursor { verifier, buf: [0; SECTOR_SIZE] }
    }

    /// The next write: its device sector and what it is for.
    pub(crate) fn next(&self) -> Option<(Lba, WriteKind)> {
        self.verifier.next_write()
    }

    /// The next write's place in the list, from 0.
    pub(crate) fn index(&self) -> u32 {
        self.verifier.admitted()
    }

    /// The next write, a bitmap or directory sector: built from `before`, the sector as read
    /// just before, and admitted.
    pub(crate) fn build<E, S>(&mut self, before: &Sector) -> Result<Put, WriteError<E, S>> {
        self.verifier.build(before, &mut self.buf).map_err(WriteError::Violation)?;
        self.admit(Some(before))
    }

    /// The next write as the buffer holds it, if the verifier admits it.
    pub(crate) fn admit<E, S>(&mut self, before: Option<&Sector>) -> Result<Put, WriteError<E, S>> {
        let index = self.index();
        let lba = self.next().map_or(0, |(lba, _)| lba);
        let kind = self.verifier.check(lba, before, &self.buf).map_err(WriteError::Violation)?;
        Ok(Put::Sector { index, lba, kind })
    }

    /// The write to `lba` just made, read afresh: it must hold what was written.
    pub(crate) fn read_back<E, S>(
        &self,
        lba: Lba,
        sector: &Sector,
    ) -> Result<(), WriteError<E, S>> {
        if *sector == self.buf {
            Ok(())
        } else {
            Err(WriteError::ReadBack { lba })
        }
    }
}

/// An append, stepped a sector at a time.
struct Appending<'a> {
    plan: &'a Plan,
    cursor: Cursor<'a>,
    /// The CRC of the file's bytes as written, and as read back.
    written: Crc32,
    read: Crc32,
    /// Whether the run has read back, which the first directory write waits for.
    run_read_back: bool,
    phase: Phase,
}

enum Phase {
    /// Before any write: the run's bitmap sectors, read afresh.
    Bits(RunBits),
    /// Before any write: the slot's sector, then the padding's, read afresh, then the source's
    /// first sector.
    Slot,
    Pad,
    Source,
    /// The next write's buffer is filled from the source, or its before-image read.
    Ready,
    /// The write to this sector is made.
    Written(Lba, WriteKind),
    /// The write to this sector is read back.
    Back(Lba),
    /// The run's sector `j` is read back.
    Run(u32),
}

impl<'a> Appending<'a> {
    fn new(plan: &'a Plan) -> Self {
        Appending {
            plan,
            cursor: Cursor::new(plan.verifier()),
            written: Crc32::new(),
            read: Crc32::new(),
            run_read_back: false,
            phase: Phase::Bits(RunBits::new(plan.run)),
        }
    }

    /// What the append made, once it is done.
    fn appended(&self) -> Appended {
        let run = self.plan.run;
        Appended { first_cluster: run.first, clusters: run.clusters, crc: self.read.value() }
    }

    /// The run's sector the next write is, if it is data.
    fn data_sector(&self) -> u32 {
        self.cursor.index().saturating_sub(self.plan.run.sectors().1)
    }

    /// Asks for what the plan's next write needs first, or ends after the last.
    fn next(&mut self) -> Step<Put> {
        let Some((lba, kind)) = self.cursor.next() else { return Step::Done };
        self.phase = Phase::Ready;
        match kind {
            WriteKind::Data => {
                let j = self.data_sector();
                let offset = j.saturating_mul(SECTOR_BYTES);
                Step::Put(Put::Source { offset, n: file_bytes(self.plan.len, j) })
            }
            WriteKind::Directory if !self.run_read_back => {
                self.phase = Phase::Run(0);
                Step::Fresh(self.plan.data_lba)
            }
            WriteKind::Bitmap | WriteKind::Directory => Step::Fresh(lba),
        }
    }

    /// Asks for the source's first sector, to check it is what the plan saw.
    fn source(&mut self) -> Step<Put> {
        self.phase = Phase::Source;
        Step::Put(Put::Source { offset: 0, n: file_bytes(self.plan.len, 0) })
    }

    fn take<E, S>(&mut self, sector: &Sector) -> Result<Step<Put>, WriteError<E, S>> {
        let plan = self.plan;
        match &mut self.phase {
            Phase::Bits(bits) => {
                bits.feed(sector);
                if let Some(lba) = bits.need() {
                    return Ok(Step::Fresh(lba));
                }
                if bits.set != 0 || bits.masked() != plan.bitmap_crc {
                    return Err(WriteError::Changed);
                }
                self.phase = Phase::Slot;
                Ok(Step::Fresh(plan.slot.lba))
            }
            Phase::Slot => {
                let slot = plan.slot;
                if slot.first_in_use(sector).is_some() || slot.outside_crc(sector) != plan.dir_crc {
                    return Err(WriteError::Changed);
                }
                match plan.pad {
                    Some(pad) => {
                        self.phase = Phase::Pad;
                        Ok(Step::Fresh(pad.lba))
                    }
                    None => Ok(self.source()),
                }
            }
            Phase::Pad => {
                if plan.pad.is_some_and(|pad| pad.first_in_use(sector).is_some()) {
                    return Err(WriteError::Changed);
                }
                Ok(self.source())
            }
            Phase::Source => {
                if crc32(&self.cursor.buf) != plan.first_sector_crc {
                    return Err(WriteError::SourceChanged);
                }
                Ok(self.next())
            }
            Phase::Ready => {
                let put = match self.cursor.next() {
                    Some((_, WriteKind::Data)) => {
                        let n = file_bytes(plan.len, self.data_sector());
                        self.written.bytes(self.cursor.buf.get(..n).unwrap_or(&[]));
                        self.cursor.admit(None)?
                    }
                    _ => self.cursor.build(sector)?,
                };
                if let Put::Sector { lba, kind, .. } = put {
                    self.phase = Phase::Written(lba, kind);
                }
                Ok(Step::Put(put))
            }
            Phase::Written(_, WriteKind::Data) => Ok(self.next()),
            Phase::Written(lba, _) => {
                let lba = *lba;
                self.phase = Phase::Back(lba);
                Ok(Step::Fresh(lba))
            }
            Phase::Back(lba) => {
                self.cursor.read_back(*lba, sector)?;
                Ok(self.next())
            }
            Phase::Run(j) => {
                let lba = plan.data_lba.saturating_add(*j);
                let (file, tail) = sector.split_at(file_bytes(plan.len, *j));
                self.read.bytes(file);
                if tail.iter().any(|&b| b != 0) {
                    return Err(WriteError::ReadBack { lba });
                }
                *j = j.saturating_add(1);
                if *j < plan.data_sectors().1 {
                    return Ok(Step::Fresh(lba.saturating_add(1)));
                }
                if self.read.value() != self.written.value() {
                    return Err(WriteError::ReadBack { lba: plan.data_lba });
                }
                self.run_read_back = true;
                Ok(self.next())
            }
        }
    }
}

impl<E, S> Core<WriteError<E, S>> for Appending<'_> {
    type W = Put;

    fn start(&mut self, _: &Opened) -> Result<Step<Put>, WriteError<E, S>> {
        // The run has at least one bitmap sector.
        Ok(Step::Fresh(self.plan.run.lba(0)))
    }

    fn feed(&mut self, _: &Opened, sector: &Sector) -> Result<Step<Put>, WriteError<E, S>> {
        self.take(sector)
    }
}

impl<E, S> WriteCore<WriteError<E, S>> for Appending<'_> {
    fn buf(&mut self) -> &mut Sector {
        &mut self.cursor.buf
    }
}

impl<D: BlockDeviceWrite> Volume<D> {
    /// Carries out an append's plan, made on this volume with nothing written to it since.
    ///
    /// Before any write it checks, from fresh reads, that the run's bits are still free and
    /// their bitmap sectors otherwise as planned, that the slot is still unused and its sector
    /// otherwise as planned, that the entries it pads are still unused, and that the source's
    /// first sector is what it was. Then it makes the writes [`Plan::write`] lists, in order,
    /// the run read back before the first directory write.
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
        writable(&self.v)?;
        same_volume(&self.v, plan.serial, plan.boot_checksum, plan.volume_start)?;
        let mut appending = Appending::new(plan);
        self.run_writes(&mut appending, source, guard).await?;
        Ok(appending.appended())
    }
}
