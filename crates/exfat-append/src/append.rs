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
//!   show the run's bits still free and their sectors otherwise unchanged, the slot still
//!   unused and its sector otherwise unchanged, the padding still unused, and the source's
//!   first sector unchanged.
//! - **Every write is built from what it changes.** A bitmap or directory write is read afresh
//!   just before, built by the verifier from that before-image, checked by it, shown to the
//!   guard, written, and read back. A data write is the source's bytes, checked by the verifier
//!   to be the run's next sector, and shown to the guard.
//! - **The commit comes last.** The run reads back, its CRC and its zero tail, before the first
//!   directory write; a failure anywhere stops the append with the file not in the directory.

use crate::crc::{crc32, Crc32};
use crate::drive::{Core, Put, Sector, Step, WriteCore};
use crate::open::Opened;
use crate::plan::{source, writable, Plan, RunBits, What};
use crate::verify::Cursor;
use crate::write::{Guard, Source, WriteError};
use crate::{BlockDeviceWrite, Lba, Volume};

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
    /// The buffer is filled from the source for the run's sector `j`.
    Filled(u32),
    /// The cursor's write is under way.
    Write,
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

    /// Asks for what the plan's next write needs first, or ends after the last.
    fn next(&mut self) -> Step<Put> {
        match self.plan.step(self.cursor.index()) {
            None => Step::Done,
            Some((_, What::Data(j))) => {
                self.phase = Phase::Filled(j);
                Step::Put(self.plan.source(j))
            }
            Some((_, What::Pad(_) | What::Commit(_))) if !self.run_read_back => {
                self.phase = Phase::Run(0);
                Step::Fresh(self.plan.data_lba)
            }
            Some((_, What::Bits(_) | What::Pad(_) | What::Commit(_))) => {
                self.phase = Phase::Write;
                self.cursor.begin()
            }
        }
    }

    /// Asks for the source's first sector, to check it is what the plan saw.
    fn source(&mut self) -> Step<Put> {
        self.phase = Phase::Source;
        Step::Put(self.plan.source(0))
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
            Phase::Filled(j) => {
                let (_, n) = source(plan.len, *j);
                self.written.bytes(self.cursor.buf.get(..n).unwrap_or(&[]));
                self.phase = Phase::Write;
                self.cursor.data()
            }
            Phase::Write => match self.cursor.take(sector)? {
                Some(step) => Ok(step),
                None => Ok(self.next()),
            },
            Phase::Run(j) => {
                let lba = plan.data_lba.saturating_add(*j);
                let (_, n) = source(plan.len, *j);
                let (file, tail) = sector.split_at(n);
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
    /// Each write is first checked by the plan's [`Verifier`](crate::Verifier), then shown to
    /// `guard`, and only then made. Every read and write is awaited, so an executor runs between
    /// them. The caller keeps the plan's [`Record`](crate::Record) from before this call until
    /// it returns `Ok` and the caller has marked the work done: after any error or reset, run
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
