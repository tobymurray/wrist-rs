//! The verifier: the generic part of a write guard. It admits each sector write of a plan, in
//! order, only if it changes what the plan says it changes and nothing else.

use crate::drive::{Put, Sector, Step};
use crate::entry::{Heap, ENTRY_SIZE};
use crate::plan::{BitRun, Plan, Slot, What};
use crate::recover::{torn, Undo, FILLER};
use crate::write::{WriteError, WriteKind};
use crate::{Lba, SECTOR_SIZE};

/// Why the [`Verifier`] refused a write. Offsets are bytes into the sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Violation {
    /// A write after the plan's last.
    Finished,
    /// Not the sector the plan writes next.
    WrongSector {
        /// The sector the plan writes next.
        expected: u32,
        /// The sector the write is for.
        got: u32,
    },
    /// A bitmap or directory write without what the sector held before.
    NoBefore,
    /// A bitmap byte changes a bit outside the run.
    OtherBits {
        /// The byte.
        at: u16,
    },
    /// A bit of the run was not as the plan needs it before (free to allocate, set to
    /// release), or is not as it wants it after.
    RunBits {
        /// The byte.
        at: u16,
    },
    /// A directory byte outside the slot changes.
    OutsideSlot {
        /// The byte.
        at: u16,
    },
    /// An entry of the slot, or of the padding, was in use before the write.
    SlotInUse {
        /// The entry's index in the sector.
        entry: u8,
    },
    /// The slot an undo frees is not torn: its entries make a valid set, or are not ones a
    /// torn commit leaves.
    NotTorn,
    /// The slot does not become the entry set the plan builds, or the padding or a torn slot
    /// does not become the unused entries the plan or undo writes.
    SlotContent {
        /// The first byte that differs.
        at: u16,
    },
}

#[derive(Debug, Clone, Copy)]
enum Program<'a> {
    Append(&'a Plan),
    Undo(&'a Undo),
}

/// What a bitmap or directory write changes in its sector.
#[derive(Clone, Copy)]
enum Change<'a> {
    /// The run's bits of its `i`th bitmap sector: all set if `allocate`, else all cleared.
    Bits { run: BitRun, i: u32, allocate: bool },
    /// The slot's entries: from unused to the plan's entry set.
    Commit(Slot, &'a Plan),
    /// The padding's entries: from unused to unused entries that are not the end.
    Pad(Slot),
    /// A torn slot's entries: to unused entries.
    Free(Slot, Heap),
}

/// Checks each sector write of an append's [`Plan`] or a recovery's [`Undo`] before it goes
/// out, in order, against what the sector held just before:
///
/// - **data**: only the next sector of the planned run;
/// - **bitmap**: only the next planned bitmap sector, and in it only the run's bits change,
///   each from 0 to 1 (or from 1 to 0 for an undo), every other byte identical;
/// - **directory**: only the planned sector, and in it only the slot's entries change, each
///   unused before, to exactly the planned entry set (or, for an undo, back to unused
///   entries), every other byte identical.
///
/// Anything else is a [`Violation`], and the write must not go out. The crate runs one over
/// every write it makes. A board's own guard can run another over the same plan from below,
/// wrapping its block device: it reads each bitmap and directory sector itself before the
/// write, calls [`check`](Self::check), and adds its own limits, such as the region the volume
/// lies in. The verifier knows nothing of the device, only the plan.
#[derive(Debug, Clone)]
pub struct Verifier<'a> {
    program: Program<'a>,
    next: u32,
}

impl<'a> Verifier<'a> {
    pub(crate) fn append(plan: &'a Plan) -> Self {
        Verifier { program: Program::Append(plan), next: 0 }
    }

    pub(crate) fn undo(undo: &'a Undo) -> Self {
        Verifier { program: Program::Undo(undo), next: 0 }
    }

    /// The write it admits next: its device sector and what it is for, or `None` once every
    /// write has been admitted. A bitmap or directory write needs the sector's before-image.
    #[must_use]
    pub fn next_write(&self) -> Option<(u32, WriteKind)> {
        match self.program {
            Program::Append(p) => p.write(self.next),
            Program::Undo(u) => u.write(self.next),
        }
    }

    /// How many writes it has admitted.
    #[must_use]
    pub fn admitted(&self) -> u32 {
        self.next
    }

    /// What the next write changes, or `None` for data or past the last write.
    fn change(&self) -> Option<Change<'a>> {
        match self.program {
            Program::Append(p) => match p.step(self.next)?.1 {
                What::Data(_) => None,
                What::Bits(i) => Some(Change::Bits { run: p.run, i, allocate: true }),
                What::Pad(pad) => Some(Change::Pad(pad)),
                What::Commit(slot) => Some(Change::Commit(slot, p)),
            },
            Program::Undo(u) => match u.write(self.next)?.1 {
                WriteKind::Data => None,
                WriteKind::Bitmap => {
                    let (run, i) = u.release_sector(self.next)?;
                    Some(Change::Bits { run, i, allocate: false })
                }
                WriteKind::Directory => u.repair.map(|s| Change::Free(s, u.heap)),
            },
        }
    }

    /// Builds in `after` what the next bitmap or directory write must hold, from what its
    /// sector holds now, after checking that `before` is as the write needs it: the run's bits
    /// free to allocate or set to release, the slot or padding unused, a slot to free torn.
    ///
    /// # Errors
    ///
    /// [`Violation::RunBits`], [`Violation::SlotInUse`] or [`Violation::NotTorn`] for a
    /// `before` the write cannot start from, and [`Violation::Finished`] if the next write is data or there is none.
    pub(crate) fn build(
        &self,
        before: &[u8; SECTOR_SIZE],
        after: &mut [u8; SECTOR_SIZE],
    ) -> Result<(), Violation> {
        let change = self.change().ok_or(Violation::Finished)?;
        if let Change::Commit(slot, _) | Change::Pad(slot) = change {
            if let Some(entry) = slot.first_in_use(before) {
                return Err(Violation::SlotInUse { entry });
            }
        }
        if let Change::Free(slot, heap) = change {
            if !torn(before, slot, heap) {
                return Err(Violation::NotTorn);
            }
        }
        *after = *before;
        match change {
            Change::Bits { run, i, allocate } => {
                for (k, a) in after.iter_mut().enumerate() {
                    let m = run.mask(i, k);
                    let from = if allocate { 0 } else { m };
                    if *a & m != from {
                        return Err(Violation::RunBits { at: at(k) });
                    }
                    *a ^= m;
                }
            }
            Change::Commit(slot, plan) => {
                let set = plan.entry_set();
                if let Some(s) = after.get_mut(slot.range()) {
                    for (to, from) in s.chunks_mut(ENTRY_SIZE).zip(set.entries()) {
                        to.copy_from_slice(from);
                    }
                }
            }
            Change::Pad(slot) | Change::Free(slot, _) => free_slot(slot, after),
        }
        Ok(())
    }

    /// Checks the write of `after` to `lba`, given what the sector held just before (needed for
    /// a bitmap or directory sector, ignored for data), and, if it is admitted, moves on to the
    /// next write.
    ///
    /// # Errors
    ///
    /// The [`Violation`]; the verifier stays where it was.
    pub fn check(
        &mut self,
        lba: u32,
        before: Option<&[u8; SECTOR_SIZE]>,
        after: &[u8; SECTOR_SIZE],
    ) -> Result<WriteKind, Violation> {
        let (expected, kind) = self.next_write().ok_or(Violation::Finished)?;
        if lba != expected {
            return Err(Violation::WrongSector { expected, got: lba });
        }
        if let Some(change) = self.change() {
            let before = before.ok_or(Violation::NoBefore)?;
            let mut want = [0u8; SECTOR_SIZE];
            self.build(before, &mut want)?;
            if let Some(k) = want.iter().zip(after).position(|(w, a)| w != a) {
                let w = want.get(k).copied().unwrap_or(0);
                let a = after.get(k).copied().unwrap_or(0);
                return Err(match change {
                    Change::Bits { run, i, .. } if (w ^ a) & !run.mask(i, k) != 0 => {
                        Violation::OtherBits { at: at(k) }
                    }
                    Change::Bits { .. } => Violation::RunBits { at: at(k) },
                    Change::Commit(slot, _) | Change::Pad(slot) | Change::Free(slot, _)
                        if slot.range().contains(&k) =>
                    {
                        Violation::SlotContent { at: at(k) }
                    }
                    Change::Commit(..) | Change::Pad(_) | Change::Free(..) => {
                        Violation::OutsideSlot { at: at(k) }
                    }
                });
            }
        }
        self.next = self.next.saturating_add(1);
        Ok(kind)
    }
}

/// Writes a slot's unused state into `sector`: zeros where the plan found zeros, which keeps
/// the end of the directory where it was; otherwise unused file entries, which keep any
/// entries after the slot visible.
fn free_slot(slot: Slot, sector: &mut [u8; SECTOR_SIZE]) {
    if let Some(s) = sector.get_mut(slot.range()) {
        for entry in s.chunks_mut(ENTRY_SIZE) {
            entry.fill(0);
            if !slot.blank {
                if let Some(t) = entry.first_mut() {
                    *t = FILLER;
                }
            }
        }
    }
}

/// A program's writes, an append's or an undo's, each the next its verifier admits, made out of
/// one buffer. A bitmap or directory write is a cycle the cursor runs itself: its sector read
/// afresh, the write built from it and admitted, made, and read back.
pub(crate) struct Cursor<'a> {
    verifier: Verifier<'a>,
    /// What the write being made puts out.
    pub buf: Sector,
    stage: Stage,
}

/// Where the cursor's write is.
#[derive(Clone, Copy)]
enum Stage {
    /// No write under way.
    Idle,
    /// The next bitmap or directory write's sector is read afresh.
    Before,
    /// The write is made.
    Written(Lba, WriteKind),
    /// The bitmap or directory write is read back.
    Back(Lba),
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(verifier: Verifier<'a>) -> Self {
        Cursor { verifier, buf: [0; SECTOR_SIZE], stage: Stage::Idle }
    }

    /// The next write's place in the list, from 0.
    pub(crate) fn index(&self) -> u32 {
        self.verifier.admitted()
    }

    /// Starts the next bitmap or directory write: its sector, read afresh, or the end after
    /// the last write.
    pub(crate) fn begin<W>(&mut self) -> Step<W> {
        match self.verifier.next_write() {
            Some((lba, _)) => {
                self.stage = Stage::Before;
                Step::Fresh(lba)
            }
            None => Step::Done,
        }
    }

    /// The next write, data, as the buffer holds it, if the verifier admits it.
    pub(crate) fn data<E, S>(&mut self) -> Result<Step<Put>, WriteError<E, S>> {
        self.admit(None)
    }

    fn admit<E, S>(&mut self, before: Option<&Sector>) -> Result<Step<Put>, WriteError<E, S>> {
        let index = self.index();
        let lba = self.verifier.next_write().map_or(0, |(lba, _)| lba);
        let kind = self.verifier.check(lba, before, &self.buf).map_err(WriteError::Violation)?;
        self.stage = Stage::Written(lba, kind);
        Ok(Step::Put(Put::Sector { index, lba, kind }))
    }

    /// Takes what the write under way asked for: what it needs next, or `None` once the write
    /// is made, and a bitmap or directory write read back.
    pub(crate) fn take<E, S>(
        &mut self,
        sector: &Sector,
    ) -> Result<Option<Step<Put>>, WriteError<E, S>> {
        match self.stage {
            Stage::Idle | Stage::Written(_, WriteKind::Data) => {
                self.stage = Stage::Idle;
                Ok(None)
            }
            Stage::Before => {
                self.verifier.build(sector, &mut self.buf).map_err(WriteError::Violation)?;
                self.admit(Some(sector)).map(Some)
            }
            Stage::Written(lba, _) => {
                self.stage = Stage::Back(lba);
                Ok(Some(Step::Fresh(lba)))
            }
            Stage::Back(lba) => {
                if *sector != self.buf {
                    return Err(WriteError::ReadBack { lba });
                }
                self.stage = Stage::Idle;
                Ok(None)
            }
        }
    }
}

fn at(i: usize) -> u16 {
    u16::try_from(i).unwrap_or(u16::MAX)
}
