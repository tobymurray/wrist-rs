//! The verifier: the generic part of a write guard. It admits each sector write of a plan, in
//! order, only if it changes what the plan says it changes and nothing else.

use crate::entry::{in_use, ENTRY_SIZE};
use crate::plan::{BitRun, Plan, Slot};
use crate::recover::{Undo, FILLER};
use crate::write::WriteKind;
use crate::SECTOR_SIZE;

/// Why the [`Verifier`] refused a write. Offsets are bytes into the sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Violation {
    /// A write after the plan's last.
    Finished,
    /// Not the sector the plan writes next.
    WrongSector {
        /// The sector the plan writes next.
        expected: u64,
        /// The sector the write is for.
        got: u64,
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
    /// An entry of the slot was in use before the commit.
    SlotInUse {
        /// The entry's index in the sector.
        entry: u8,
    },
    /// The slot does not become the entry set the plan builds, or the free entries an undo
    /// restores.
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
    next: u64,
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
    pub fn next_write(&self) -> Option<(u64, WriteKind)> {
        match self.program {
            Program::Append(p) => p.write(self.next),
            Program::Undo(u) => u.write(self.next),
        }
    }

    /// How many writes it has admitted.
    #[must_use]
    pub fn admitted(&self) -> u64 {
        self.next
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
        lba: u64,
        before: Option<&[u8; SECTOR_SIZE]>,
        after: &[u8; SECTOR_SIZE],
    ) -> Result<WriteKind, Violation> {
        let (expected, kind) = self.next_write().ok_or(Violation::Finished)?;
        if lba != expected {
            return Err(Violation::WrongSector { expected, got: lba });
        }
        match (kind, self.program) {
            (WriteKind::Data, _) => {}
            (WriteKind::Bitmap, Program::Append(p)) => {
                bitmap(p.run, self.next, before.ok_or(Violation::NoBefore)?, after, true)?;
            }
            (WriteKind::Bitmap, Program::Undo(u)) => {
                let (run, i) = u.release_sector(self.next).ok_or(Violation::Finished)?;
                bitmap(run, i, before.ok_or(Violation::NoBefore)?, after, false)?;
            }
            (WriteKind::Directory, Program::Append(p)) => {
                let before = before.ok_or(Violation::NoBefore)?;
                let mut want = *before;
                let commit = self.next.saturating_add(1) == p.writes();
                let slot = match p.pad {
                    Some(pad) if !commit => {
                        free_slot(pad, &mut want);
                        pad
                    }
                    _ => {
                        let set = p.entry_set();
                        if let Some(s) = want.get_mut(p.slot.range()) {
                            for (to, from) in s.chunks_mut(ENTRY_SIZE).zip(set.entries()) {
                                to.copy_from_slice(from);
                            }
                        }
                        p.slot
                    }
                };
                unused(slot, before)?;
                directory(slot, before, &want, after)?;
            }
            (WriteKind::Directory, Program::Undo(u)) => {
                let before = before.ok_or(Violation::NoBefore)?;
                let slot = u.repair.ok_or(Violation::Finished)?;
                let mut want = *before;
                free_slot(slot, &mut want);
                directory(slot, before, &want, after)?;
            }
        }
        self.next = self.next.saturating_add(1);
        Ok(kind)
    }
}

/// Writes a slot's unused state into `sector`: zeros where the plan found zeros, which keeps
/// the end of the directory where it was; otherwise unused file entries, which keep any
/// entries after the slot visible.
pub(crate) fn free_slot(slot: Slot, sector: &mut [u8; SECTOR_SIZE]) {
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

/// Every entry of the slot is unused in `before`.
fn unused(slot: Slot, before: &[u8; SECTOR_SIZE]) -> Result<(), Violation> {
    let entries = before.get(slot.range()).unwrap_or(&[]).chunks(ENTRY_SIZE);
    for (i, entry) in entries.enumerate() {
        if entry.first().is_some_and(|&t| in_use(t)) {
            let entry = u8::try_from(i).unwrap_or(0).saturating_add(slot.index);
            return Err(Violation::SlotInUse { entry });
        }
    }
    Ok(())
}

fn at(i: usize) -> u16 {
    u16::try_from(i).unwrap_or(u16::MAX)
}

/// The run's `i`th bitmap sector: only the run's bits change, all of them, from free to set to
/// allocate, from set to free to release.
fn bitmap(
    run: BitRun,
    i: u64,
    before: &[u8; SECTOR_SIZE],
    after: &[u8; SECTOR_SIZE],
    allocate: bool,
) -> Result<(), Violation> {
    for (k, (&b, &a)) in before.iter().zip(after).enumerate() {
        let m = run.mask(i, k);
        if (b ^ a) & !m != 0 {
            return Err(Violation::OtherBits { at: at(k) });
        }
        let (from, to) = if allocate { (0, m) } else { (m, 0) };
        if b & m != from || a & m != to {
            return Err(Violation::RunBits { at: at(k) });
        }
    }
    Ok(())
}

/// The directory sector becomes `want`: the bytes outside the slot as they were, the slot's as
/// the caller built them.
fn directory(
    slot: Slot,
    before: &[u8; SECTOR_SIZE],
    want: &[u8; SECTOR_SIZE],
    after: &[u8; SECTOR_SIZE],
) -> Result<(), Violation> {
    let r = slot.range();
    for (k, (&b, &a)) in before.iter().zip(after).enumerate() {
        if !r.contains(&k) && a != b {
            return Err(Violation::OutsideSlot { at: at(k) });
        }
    }
    match want.iter().zip(after).position(|(w, a)| w != a) {
        Some(k) => Err(Violation::SlotContent { at: at(k) }),
        None => Ok(()),
    }
}
