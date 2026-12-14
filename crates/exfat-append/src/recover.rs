//! Recovery: after a reset or an error mid-append, finding what the append left and undoing
//! only what can be proven its own.

use crate::crc::{crc32, Crc32};
use crate::entry::{name_hash, Builder, Entry, Heap, Raw, ENTRY_SIZE, FILE, NAME, STREAM};
use crate::plan::{BitRun, Slot, PER_SECTOR};
use crate::verify::Verifier;
use crate::write::{Guard, WriteError, WriteKind};
use crate::{BlockDevice, BlockDeviceWrite, Volume, SECTOR_SIZE};

/// The type an undo gives each entry of a torn slot that held no end of directory: a file entry
/// with `InUse` clear, which is what a deleted file's entry looks like, so every reader skips
/// it and still reads the entries after it.
pub(crate) const FILLER: u8 = 0x05;

/// The length of a [`Record`] as bytes.
pub const RECORD_LEN: usize = 46;
const RECORD_VERSION: u8 = 1;

/// What the caller keeps through an append, in storage that survives a reset, so that
/// recovery can find and resolve what an interrupted append left: the volume, the run, the
/// slot, and CRCs of what the plan read. From [`Plan::record`](crate::Plan::record).
///
/// It is [`RECORD_LEN`] bytes as [`to_bytes`](Self::to_bytes) lays them out. Keep it from before
/// the append's first write until the append has returned `Ok` and the caller has marked its
/// work done, or until [`recover`](Volume::recover) has resolved it. Store it so that a reset
/// leaves the whole of it or none: bytes of two records, torn together, can name another
/// append's committed run in a slot planned since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record {
    pub(crate) serial: u32,
    /// The main boot region's checksum: with the serial number, which volume.
    pub(crate) boot_checksum: u32,
    pub(crate) first_cluster: u32,
    pub(crate) clusters: u32,
    /// The CRC-32 of the run's bitmap sectors with the run's bits as 0.
    pub(crate) bitmap_crc: u32,
    /// The CRC-32 of the run's first sector as the append writes it.
    pub(crate) first_sector_crc: u32,
    /// The directory sector holding the slot, from the volume's start.
    pub(crate) dir_sector: u64,
    /// The CRC-32 of the directory sector's bytes outside the slot.
    pub(crate) dir_crc: u32,
    /// The CRC-32 of the slot's bytes as planned, unused.
    pub(crate) slot_crc: u32,
    /// The new file's `NameHash`.
    pub(crate) name_hash: u16,
    pub(crate) slot: u8,
    pub(crate) entries: u8,
    pub(crate) blank: bool,
}

impl Record {
    /// The run's first cluster.
    #[must_use]
    pub fn first_cluster(&self) -> u32 {
        self.first_cluster
    }

    /// The clusters in the run.
    #[must_use]
    pub fn clusters(&self) -> u32 {
        self.clusters
    }

    /// The record as bytes, little-endian, at these offsets:
    ///
    /// | Offset | Bytes | Field |
    /// |---|---|---|
    /// | 0 | 4 | the volume's serial number |
    /// | 4 | 4 | the volume's boot checksum |
    /// | 8 | 4 | the run's first cluster |
    /// | 12 | 4 | the run's length in clusters |
    /// | 16 | 4 | the CRC-32 of the run's bitmap sectors, the run's bits as 0 |
    /// | 20 | 4 | the CRC-32 of the run's first sector as the append writes it |
    /// | 24 | 8 | the directory sector holding the slot, from the volume's start |
    /// | 32 | 4 | the CRC-32 of the directory sector outside the slot |
    /// | 36 | 4 | the CRC-32 of the slot as planned |
    /// | 40 | 2 | the new file's `NameHash` |
    /// | 42 | 1 | the slot's first entry in its sector |
    /// | 43 | 1 | the slot's length in entries |
    /// | 44 | 1 | 1 if the slot was all zeros, else 0 |
    /// | 45 | 1 | the layout's version, 1 |
    #[must_use]
    pub fn to_bytes(&self) -> [u8; RECORD_LEN] {
        let mut b = [0u8; RECORD_LEN];
        let fields: [&[u8]; 11] = [
            &self.serial.to_le_bytes(),
            &self.boot_checksum.to_le_bytes(),
            &self.first_cluster.to_le_bytes(),
            &self.clusters.to_le_bytes(),
            &self.bitmap_crc.to_le_bytes(),
            &self.first_sector_crc.to_le_bytes(),
            &self.dir_sector.to_le_bytes(),
            &self.dir_crc.to_le_bytes(),
            &self.slot_crc.to_le_bytes(),
            &self.name_hash.to_le_bytes(),
            &[self.slot, self.entries, u8::from(self.blank), RECORD_VERSION],
        ];
        let mut at = 0usize;
        for f in fields {
            if let Some(to) = b.get_mut(at..at.saturating_add(f.len())) {
                to.copy_from_slice(f);
            }
            at = at.saturating_add(f.len());
        }
        b
    }

    /// A record from [`to_bytes`](Self::to_bytes)'s bytes, or `None` if they are not one.
    #[must_use]
    pub fn from_bytes(b: &[u8; RECORD_LEN]) -> Option<Self> {
        use crate::le::{byte, u16_at, u32_at, u64_at};
        if byte(b, 45) != RECORD_VERSION || byte(b, 44) > 1 {
            return None;
        }
        Some(Record {
            serial: u32_at(b, 0),
            boot_checksum: u32_at(b, 4),
            first_cluster: u32_at(b, 8),
            clusters: u32_at(b, 12),
            bitmap_crc: u32_at(b, 16),
            first_sector_crc: u32_at(b, 20),
            dir_sector: u64_at(b, 24),
            dir_crc: u32_at(b, 32),
            slot_crc: u32_at(b, 36),
            name_hash: u16_at(b, 40),
            slot: byte(b, 42),
            entries: byte(b, 43),
            blank: byte(b, 44) == 1,
        })
    }
}

/// An inconsistency on the volume, whoever made it, so recovery writes nothing. The caller
/// should stop appending and tell the owner: a checker on a PC, or a person, has to look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Damage {
    /// The slot holds the append's entry set, in an allocated folder, but not every cluster of
    /// its run is allocated: another writer may since have taken one of them.
    Unallocated,
    /// The slot holds entries a torn commit leaves, but its sector has changed outside the
    /// slot since the plan, so recovery cannot prove them the append's to free. FatFs and the
    /// crate refuse the folder until a checker on a PC mends it.
    TornSlot,
}

/// What recovery found an interrupted append left.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant, reason = "returned once, never stored")]
pub enum Found {
    /// The record is for another volume. There is nothing of it here.
    OtherVolume,
    /// The append committed: the file is in the directory and its run allocated. Read it back
    /// if the caller's work needs that, then mark the work done.
    Committed(Entry),
    /// The append is not in the folder, and recovery writes nothing: there is nothing of it
    /// left, or nothing it can prove its own, or something else has written around it or
    /// over it since.
    /// Forget the record and plan again. If `leaked`, some of the run's bits are set though no
    /// entry in the slot names them, and recovery cannot prove the clusters the append's own
    /// (the bits are torn, the run's first sector is not what the append writes there, or
    /// their bitmap sectors changed since the plan), so it leaves them: a leak a checker on a
    /// PC can free, or clusters another writer has taken since.
    NotCommitted {
        /// Whether clusters of the run stay allocated with no entry in the slot.
        leaked: bool,
    },
    /// The append did not commit and left something recovery can prove its own: carry out
    /// the [`Undo`] with [`Volume::undo`], then plan again.
    Undo(Undo),
    /// An inconsistency, whoever made it; recovery writes nothing.
    Damaged(Damage),
}

/// What recovery will write to undo an interrupted append: a torn slot back to unused entries,
/// then the run's bits back to free. Its writes are checked by its own [`Verifier`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Undo {
    serial: u32,
    boot_checksum: u32,
    volume_start: u64,
    /// The slot, and whether to repair it.
    slot: Slot,
    pub(crate) repair: Option<Slot>,
    dir_crc: u32,
    slot_crc: u32,
    pub(crate) release: Option<BitRun>,
    bitmap_crc: u32,
    leaked: bool,
    pub(crate) heap: Heap,
}

impl Undo {
    /// Whether it rewrites the slot's directory sector.
    #[must_use]
    pub fn repairs_slot(&self) -> bool {
        self.repair.is_some()
    }

    /// The run it frees, if any: the first cluster and how many.
    #[must_use]
    pub fn releases(&self) -> Option<(u32, u32)> {
        self.release.map(|r| (r.first, r.clusters))
    }

    /// Whether clusters of the run stay allocated after it, because they cannot be proven the
    /// append's own.
    #[must_use]
    pub fn leaves_leak(&self) -> bool {
        self.leaked
    }

    /// How many sector writes it makes.
    #[must_use]
    pub fn writes(&self) -> u64 {
        u64::from(self.repair.is_some()).saturating_add(self.release.map_or(0, |r| r.sectors().1))
    }

    /// The `index`th write, from 0: the slot's sector first, then the bitmap's.
    #[must_use]
    pub fn write(&self, index: u64) -> Option<(u64, WriteKind)> {
        match (self.repair, index) {
            (Some(slot), 0) => Some((slot.lba, WriteKind::Directory)),
            _ => self.release_sector(index).map(|(run, i)| (run.lba(i), WriteKind::Bitmap)),
        }
    }

    /// The run and its bitmap sector for the `index`th write, if that is a bitmap write.
    pub(crate) fn release_sector(&self, index: u64) -> Option<(BitRun, u64)> {
        let run = self.release?;
        let i = index.checked_sub(u64::from(self.repair.is_some()))?;
        (i < run.sectors().1).then_some((run, i))
    }

    /// A verifier for its writes.
    #[must_use]
    pub fn verifier(&self) -> Verifier<'_> {
        Verifier::undo(self)
    }
}

/// What the slot holds.
#[allow(clippy::large_enum_variant, reason = "made and matched once")]
enum SlotState {
    /// Every entry unused.
    Free,
    /// A valid entry set naming the run.
    Ours(Entry),
    /// A valid entry set that is not the append's, or entries in use that a torn commit
    /// cannot leave: something else used the slot.
    Other,
    /// Entries in use that make no valid set, and that a torn commit can leave.
    Torn,
}

impl<D: BlockDevice> Volume<D> {
    /// Finds what the append whose [`Record`] this is left, and what, if anything, undoes it.
    /// It only reads: the run's bitmap sectors, the folder's bit, the run's first sector if
    /// every bit of the run is set, and the slot's directory sector.
    ///
    /// It decides on what it reads, in order:
    ///
    /// 1. a record whose serial number or boot checksum is not the volume's is
    ///    [`Found::OtherVolume`];
    /// 2. a folder whose cluster holding the slot is free is gone, the volume formatted again
    ///    or the folder deleted: [`Found::NotCommitted`];
    /// 3. a slot holding a valid entry set that names the run and the new file's name is
    ///    [`Found::Committed`] if every bit of the run is set and the run's first sector is
    ///    what the append writes there, whatever else in the directory sector or the bitmap
    ///    has changed since the plan. Over another first sector, the set is another writer's
    ///    file that took the run and the slot after a reset before the append's bitmap write:
    ///    [`Found::NotCommitted`]. If not every bit is set, it is [`Found::Damaged`];
    /// 4. a slot holding entries in use that make no valid set, each of the type the commit
    ///    writes in its place, as a torn write of the commit leaves, is repaired, back to
    ///    unused entries, if the rest of its sector is as planned, and is [`Found::Damaged`]
    ///    if not. Entries of another writer's set that runs into the slot or on past it are
    ///    left;
    /// 5. the run's bits are freed only if every one is set, the rest of their bitmap sectors
    ///    is as planned, the run's first sector is what the append writes there, **and** the
    ///    slot's sector shows the commit never went out: the slot torn or exactly as planned,
    ///    the rest of the sector as planned. The append sets the bits before it writes the
    ///    data, so the first three prove the run its own; the last proves no set names it,
    ///    not the append's own set either, moved, renamed or grown by another writer since.
    ///    Anything less leaves the bits set: a leak, never a cluster freed that may be named;
    /// 6. whatever 4 and 5 write is an [`Found::Undo`]; if they write nothing, it is
    ///    [`Found::NotCommitted`].
    ///
    /// So it writes only a sector whose every other byte is as the plan read it: one changed
    /// since, by a torn write or by another writer, is left as it is.
    ///
    /// Run it with the record before the next append, after any reset or error during an
    /// append. It is safe to run again: after an undo that finished it finds nothing left to
    /// do.
    ///
    /// # Errors
    ///
    /// A device error; a [`Refusal`](crate::Refusal) of the slot's set; or
    /// [`WriteError::InvalidRecord`].
    pub async fn recover(&mut self, record: &Record) -> Result<Found, WriteError<D::Error>> {
        let g = *self.geometry();
        if record.serial != g.serial() || record.boot_checksum != g.boot_checksum() {
            return Ok(Found::OtherVolume);
        }
        let heap = self.heap();
        let heap_start = self.cluster_lba(2);
        let heap_end = self.cluster_lba(g.cluster_count().saturating_add(2));
        let dir_lba = g.start().checked_add(record.dir_sector);
        let run_bytes = u64::from(record.clusters).checked_shl(heap.cluster_bytes_shift);
        let valid = record.clusters > 0
            && run_bytes.is_some_and(|b| heap.fits(record.first_cluster, b, true))
            && dir_lba.is_some_and(|l| (heap_start..heap_end).contains(&l))
            && (3..=PER_SECTOR).contains(&record.entries)
            && u16::from(record.slot).saturating_add(record.entries.into()) <= PER_SECTOR.into();
        if !valid {
            return Err(WriteError::InvalidRecord);
        }
        let run = BitRun {
            bitmap_lba: self.bitmap_lba(),
            first: record.first_cluster,
            clusters: record.clusters,
        };
        let slot = Slot {
            lba: dir_lba.unwrap_or(0),
            index: record.slot,
            entries: record.entries,
            blank: record.blank,
        };

        let (masked, set, clear) = self.run_bits(run).await?;
        let folder =
            BitRun { first: folder_cluster(slot.lba, heap_start, heap), clusters: 1, ..run };
        let (_, folder, _) = self.run_bits(folder).await?;
        // The first sector only matters with every bit set: to a commit and to a release.
        let first_ours = clear == 0
            && crc32(self.read_fresh(self.cluster_lba(run.first)).await?)
                == record.first_sector_crc;
        let sector = self.read_fresh(slot.lba).await?;
        let seen = Seen {
            folder: folder == 1,
            set,
            clear,
            bits_as_planned: masked == record.bitmap_crc,
            first_ours,
            dir_as_planned: slot.outside_crc(sector) == record.dir_crc,
            slot_as_planned: slot.crc(sector) == record.slot_crc,
        };
        let (repair, release, leaked) = match judge(slot_state(sector, slot, record, heap), seen) {
            Judged::Found(found) => return Ok(found),
            Judged::Undo { repair, release, leaked } => (repair, release, leaked),
        };
        Ok(Found::Undo(Undo {
            serial: g.serial(),
            boot_checksum: g.boot_checksum(),
            volume_start: g.start(),
            slot,
            repair: repair.then_some(slot),
            dir_crc: record.dir_crc,
            slot_crc: record.slot_crc,
            release: release.then_some(run),
            bitmap_crc: record.bitmap_crc,
            leaked,
            heap,
        }))
    }

    /// Reads the run's bitmap sectors afresh: their CRC with the run's bits as 0, and how many
    /// of the run's bits are set and clear.
    pub(crate) async fn run_bits<S>(
        &mut self,
        run: BitRun,
    ) -> Result<(u32, u32, u32), WriteError<D::Error, S>> {
        let mut crc = Crc32::new();
        let (mut set, mut clear) = (0u32, 0u32);
        for i in 0..run.sectors().1 {
            let s = self.read_fresh(run.lba(i)).await?;
            run.masked(&mut crc, i, s);
            for (at, &b) in s.iter().enumerate() {
                let m = run.mask(i, at);
                set = set.saturating_add((b & m).count_ones());
                clear = clear.saturating_add((!b & m).count_ones());
            }
        }
        Ok((crc.value(), set, clear))
    }
}

/// The cluster of the folder that holds the directory sector `lba`, which is in the heap.
fn folder_cluster(lba: u64, heap_start: u64, heap: Heap) -> u32 {
    let shift = heap.cluster_bytes_shift.saturating_sub(9);
    let index = lba.saturating_sub(heap_start).checked_shr(shift).unwrap_or(0);
    u32::try_from(index).unwrap_or(u32::MAX).saturating_add(2)
}

/// What recovery read afresh, past what the slot holds.
#[allow(clippy::struct_excessive_bools, reason = "each answers one check")]
#[derive(Debug, Clone, Copy)]
struct Seen {
    /// Whether the folder's cluster holding the slot is allocated.
    folder: bool,
    /// The run's bits set and clear.
    set: u32,
    clear: u32,
    /// Whether the run's bitmap sectors are as planned outside the run's bits.
    bits_as_planned: bool,
    /// Whether every bit of the run is set and the run's first sector is what the append
    /// writes there.
    first_ours: bool,
    /// Whether the slot's sector is as planned outside the slot.
    dir_as_planned: bool,
    /// Whether the slot's bytes are as planned.
    slot_as_planned: bool,
}

/// What recovery decides.
#[allow(clippy::large_enum_variant, reason = "made and matched once")]
#[derive(Debug)]
enum Judged {
    Found(Found),
    /// Repair the slot, free the run, or both; `leaked` if some of the run's bits stay set.
    Undo {
        repair: bool,
        release: bool,
        leaked: bool,
    },
}

/// Recovery's decision, in the order [`Volume::recover`] gives it, from what the slot holds
/// and what else it read.
fn judge(state: SlotState, seen: Seen) -> Judged {
    let leaked = seen.set != 0;
    if !seen.folder {
        return Judged::Found(Found::NotCommitted { leaked });
    }
    let all_set = seen.clear == 0;
    let repair = match state {
        SlotState::Ours(e) if all_set => {
            return Judged::Found(if seen.first_ours {
                Found::Committed(e)
            } else {
                Found::NotCommitted { leaked: false }
            })
        }
        SlotState::Ours(_) => return Judged::Found(Found::Damaged(Damage::Unallocated)),
        SlotState::Torn if !seen.dir_as_planned => {
            return Judged::Found(Found::Damaged(Damage::TornSlot))
        }
        SlotState::Torn => true,
        SlotState::Free | SlotState::Other => false,
    };
    // The run is the append's and no set names it: the commit never went out (the slot as
    // planned, or torn), and nothing else in its sector moved or took it.
    let release = all_set
        && seen.first_ours
        && seen.bits_as_planned
        && seen.dir_as_planned
        && (repair || seen.slot_as_planned);
    let leaked = leaked && !release;
    if repair || release {
        Judged::Undo { repair, release, leaked }
    } else {
        Judged::Found(Found::NotCommitted { leaked })
    }
}

/// What the slot of `sector` holds.
fn slot_state(sector: &[u8; SECTOR_SIZE], slot: Slot, record: &Record, heap: Heap) -> SlotState {
    if slot.first_in_use(sector).is_none() {
        return SlotState::Free;
    }
    // A valid set anywhere in the slot is something's; only entries that make none are torn.
    let Some((i, entry)) = valid_set(sector, slot, heap) else {
        return if torn_commit(sector, slot) { SlotState::Torn } else { SlotState::Other };
    };
    let ours = entry.first_cluster() == record.first_cluster
        && name_hash(entry.name().iter().copied()) == record.name_hash
        && entry.is_contiguous()
        && !entry.is_dir()
        && heap.clusters_for(entry.data_len()) == u64::from(record.clusters);
    if ours && i == 0 {
        SlotState::Ours(entry)
    } else {
        SlotState::Other
    }
}

/// Whether the slot of `sector` is torn: entries in use that make no valid set, and that a
/// torn commit can leave.
pub(crate) fn torn(sector: &[u8; SECTOR_SIZE], slot: Slot, heap: Heap) -> bool {
    slot.first_in_use(sector).is_some()
        && valid_set(sector, slot, heap).is_none()
        && torn_commit(sector, slot)
}

/// Whether the entries in use in the slot of `sector` are ones a commit torn in two can leave:
/// each of the type the commit writes in its place, and a file entry that counts other than the
/// slot's secondaries only alone, its count torn away. Another writer's set that runs into the
/// slot, or on past it, is not.
fn torn_commit(sector: &[u8; SECTOR_SIZE], slot: Slot) -> bool {
    let bytes = sector.get(slot.range()).unwrap_or(&[]);
    let (entries, _) = bytes.as_chunks::<ENTRY_SIZE>();
    let in_use = |e: &Raw| e[0] & 0x80 != 0;
    let types = entries.iter().enumerate().all(|(j, e)| {
        !in_use(e)
            || e[0]
                == match j {
                    0 => FILE,
                    1 => STREAM,
                    _ => NAME,
                }
    });
    let count = match entries.split_first() {
        Some((first, rest)) if in_use(first) => {
            usize::from(first[1]) == rest.len() || !rest.iter().any(in_use)
        }
        _ => true,
    };
    types && count
}

/// The first valid entry set in the slot of `sector`, and the index in the slot of its first
/// entry.
fn valid_set(sector: &[u8; SECTOR_SIZE], slot: Slot, heap: Heap) -> Option<(usize, Entry)> {
    let bytes = sector.get(slot.range()).unwrap_or(&[]);
    let (entries, _) = bytes.as_chunks::<ENTRY_SIZE>();
    entries.iter().enumerate().find_map(|(i, e)| {
        (e[0] == FILE)
            .then(|| parse_set(entries.get(i..).unwrap_or(&[]), heap))
            .flatten()
            .map(|s| (i, s))
    })
}

/// The entry set at the start of `entries`, if it is a valid one wholly inside them.
fn parse_set(entries: &[Raw], heap: Heap) -> Option<Entry> {
    let (primary, rest) = entries.split_first()?;
    let mut b = Builder::new(primary).ok()?;
    for e in rest {
        if b.complete() {
            break;
        }
        b.add(e).ok()?;
    }
    if !b.complete() {
        return None;
    }
    b.finish(heap).ok()
}

impl<D: BlockDeviceWrite> Volume<D> {
    /// Carries out an [`Undo`] that [`recover`](Volume::recover) found, on the volume it was
    /// found on, with nothing written since: the torn slot back to unused entries, then the
    /// run's bits back to free. Each write is checked by the undo's [`Verifier`] and shown to
    /// `guard` first, and read back after.
    ///
    /// # Errors
    ///
    /// [`WriteError::VolumeDirty`], [`WriteError::MediaFailure`], [`WriteError::WrongVolume`]
    /// or [`WriteError::Changed`] before any write; a device error, [`WriteError::Guard`],
    /// [`WriteError::Violation`] or [`WriteError::ReadBack`]. Recovery can be run again after
    /// any of them.
    pub async fn undo<G: Guard>(
        &mut self,
        undo: &Undo,
        guard: &mut G,
    ) -> Result<(), WriteError<D::Error>> {
        self.writable()?;
        self.same_volume(undo.serial, undo.boot_checksum, undo.volume_start)?;
        let (slot, heap) = (undo.slot, self.heap());
        let s = self.read_fresh(slot.lba).await?;
        // The slot's sector is still as recovery found it: as planned around the slot, and the
        // slot torn if it repairs it, else as planned.
        let in_slot =
            if undo.repair.is_some() { torn(s, slot, heap) } else { slot.crc(s) == undo.slot_crc };
        if slot.outside_crc(s) != undo.dir_crc || !in_slot {
            return Err(WriteError::Changed);
        }
        if let Some(run) = undo.release {
            let (masked, _, clear) = self.run_bits(run).await?;
            if masked != undo.bitmap_crc || clear != 0 {
                return Err(WriteError::Changed);
            }
        }
        let mut verifier = undo.verifier();
        let mut index = 0u64;
        while let Some((lba, kind)) = undo.write(index) {
            let before = self.read_fresh(lba).await?;
            let mut after = [0u8; SECTOR_SIZE];
            verifier.build(before, &mut after).map_err(WriteError::Violation)?;
            self.put(&mut verifier, guard, index, (lba, kind), &after).await?;
            self.read_back(lba, &after).await?;
            index = index.saturating_add(1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::checksum_entry;
    use crate::entry::tests::HEAP;
    use crate::plan::EntrySet;
    use crate::Timestamp;

    /// The append's: a run of two 4 KiB clusters from cluster 10, its slot four entries.
    fn record() -> Record {
        Record {
            serial: 1,
            boot_checksum: 2,
            first_cluster: 10,
            clusters: 2,
            bitmap_crc: 0,
            first_sector_crc: 0,
            dir_sector: 100,
            dir_crc: 0,
            slot_crc: 0,
            name_hash: name_hash(b"a.fit".iter().map(|&b| u16::from(b))),
            slot: 4,
            entries: 4,
            blank: false,
        }
    }

    fn slot() -> Slot {
        Slot { lba: 100, index: 4, entries: 4, blank: false }
    }

    /// A sector whose slot holds a set for `first` and `len` at entry `at` of the slot, with
    /// `edit` applied to the set before its checksum is made.
    fn sector(first: u32, len: u64, at: usize, edit: impl Fn(&mut [Raw])) -> [u8; SECTOR_SIZE] {
        let t = Timestamp::new(2026, 1, 1, 0, 0, 0).unwrap();
        let set = EntrySet::new(b"a.fit", first, len, t, t);
        let mut raw: [Raw; 3] = [[0; ENTRY_SIZE]; 3];
        raw.copy_from_slice(set.entries());
        edit(&mut raw);
        let sum = raw.iter().enumerate().fold(0, |s, (i, e)| checksum_entry(s, e, i == 0));
        raw[0][2..4].copy_from_slice(&sum.to_le_bytes());
        let mut s = [0u8; SECTOR_SIZE];
        for (i, e) in raw.iter().enumerate() {
            let o = (4 + at + i) * ENTRY_SIZE;
            s[o..o + ENTRY_SIZE].copy_from_slice(e);
        }
        s
    }

    fn state(s: &[u8; SECTOR_SIZE]) -> &'static str {
        state_in(slot(), s)
    }

    fn state_in(slot: Slot, s: &[u8; SECTOR_SIZE]) -> &'static str {
        match slot_state(s, slot, &record(), HEAP) {
            SlotState::Free => "free",
            SlotState::Ours(_) => "ours",
            SlotState::Other => "other",
            SlotState::Torn => "torn",
        }
    }

    #[test]
    fn a_record_puts_each_field_at_its_offset_and_reads_back() {
        let r = Record {
            serial: 0x0403_0201,
            boot_checksum: 0x0807_0605,
            first_cluster: 0x0C0B_0A09,
            clusters: 0x100F_0E0D,
            bitmap_crc: 0x1413_1211,
            first_sector_crc: 0x1817_1615,
            dir_sector: 0x201F_1E1D_1C1B_1A19,
            dir_crc: 0x2423_2221,
            slot_crc: 0x2827_2625,
            name_hash: 0x2A29,
            slot: 0x2B,
            entries: 0x2C,
            blank: true,
        };
        let b = r.to_bytes();
        let want: [u8; RECORD_LEN] = core::array::from_fn(|i| match i {
            44 => 1,
            45 => RECORD_VERSION,
            _ => u8::try_from(i + 1).unwrap(),
        });
        assert_eq!(b, want);
        assert_eq!(Record::from_bytes(&b), Some(r));
        let r = Record { blank: false, ..r };
        assert_eq!(r.to_bytes()[44], 0);
        assert_eq!(Record::from_bytes(&r.to_bytes()), Some(r));
        // The checksum alone tells two records apart.
        let other = Record { boot_checksum: 0, ..r };
        assert_eq!(&other.to_bytes()[4..8], &[0; 4]);
        assert_ne!(Record::from_bytes(&other.to_bytes()), Some(r));
    }

    #[test]
    fn bytes_with_another_version_or_a_blank_flag_past_1_are_no_record() {
        let b = record().to_bytes();
        for (at, v) in [(45, 0), (45, 2), (44, 2), (44, 0xFF)] {
            let mut bad = b;
            bad[at] = v;
            assert_eq!(Record::from_bytes(&bad), None, "{at}: {v}");
        }
    }

    #[test]
    fn only_a_set_at_the_slots_start_naming_the_run_is_ours() {
        let none = |_: &mut [Raw]| {};
        assert_eq!(state(&[0; SECTOR_SIZE]), "free");
        assert_eq!(state(&sector(10, 5000, 0, none)), "ours");
        // Each of the run's properties alone, wrong, makes it another's.
        assert_eq!(state(&sector(10, 5000, 1, none)), "other", "not at the start");
        assert_eq!(state(&sector(11, 5000, 0, none)), "other", "first cluster");
        let renamed = |r: &mut [Raw]| {
            r[2][2] = b'b';
            let h = name_hash(b"b.fit".iter().map(|&b| u16::from(b)));
            r[1][4..6].copy_from_slice(&h.to_le_bytes());
        };
        assert_eq!(state(&sector(10, 5000, 0, renamed)), "other", "another name");
        assert_eq!(state(&sector(10, 9000, 0, none)), "other", "length");
        assert_eq!(state(&sector(10, 4096, 0, none)), "other", "length");
        let chained = |r: &mut [Raw]| r[1][1] = 0x01;
        assert_eq!(state(&sector(10, 5000, 0, chained)), "other", "a FAT chain");
        let dir = |r: &mut [Raw]| {
            r[0][4] = 0x10;
            r[1][8..16].copy_from_slice(&8192u64.to_le_bytes());
            r[1][24..32].copy_from_slice(&8192u64.to_le_bytes());
        };
        assert_eq!(state(&sector(10, 8192, 0, none)), "ours");
        assert_eq!(state(&sector(10, 8192, 0, dir)), "other", "a directory");
    }

    #[test]
    fn only_entries_a_torn_commit_leaves_are_torn() {
        // A slot of three, the set's length: what the commit writes, torn, is torn.
        let three = Slot { entries: 3, ..slot() };
        let mut torn = sector(10, 5000, 0, |_| {});
        torn[4 * ENTRY_SIZE + 2] ^= 1;
        assert_eq!(state_in(three, &torn), "torn", "its checksum torn");
        let mut half = [0u8; SECTOR_SIZE];
        half[5 * ENTRY_SIZE] = STREAM;
        assert_eq!(state_in(three, &half), "torn", "its file entry still unused");
        let mut lone = [0u8; SECTOR_SIZE];
        lone[4 * ENTRY_SIZE] = FILE;
        lone[4 * ENTRY_SIZE + 1] = 7;
        assert_eq!(state_in(three, &lone), "torn", "its count torn away");
        // Another writer's entries: a set longer than the slot, one that spills into it, or
        // one that starts inside it, is not.
        assert_eq!(state(&torn), "other", "a count other than the slot's");
        for (at, t) in [(0, NAME), (0, STREAM), (1, FILE), (2, STREAM)] {
            let mut s = [0u8; SECTOR_SIZE];
            s[(4 + at) * ENTRY_SIZE] = t;
            assert_eq!(state_in(three, &s), "other", "{t:#x} at {at}");
        }
    }
}
