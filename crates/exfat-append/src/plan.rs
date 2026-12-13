//! The append plan: where a new file goes, which sectors change and in what order, and the
//! entry set that names it. Making one only reads.

use core::convert::Infallible;

use crate::crc::Crc32;
use crate::dir::{self, Dir, Item, Pos, Sets, Walk};
use crate::drive::{Core, Put, Sector, Step};
use crate::entry::{
    checksum_entry, in_use, name_char_allowed, name_hash, Raw, Timestamp, ENTRY_SIZE, FILE, NAME,
    NAME_CHARS_PER_ENTRY, STREAM,
};
use crate::le::byte;
use crate::open::Opened;
use crate::recover::Record;
use crate::target::AppendDir;
use crate::verify::Verifier;
use crate::write::{Source, WriteError, WriteKind};
use crate::{BlockDevice, Lba, Refusal, Volume, SECTOR_BYTES, SECTOR_SIZE};

/// Entries in a sector.
#[allow(clippy::cast_possible_truncation, reason = "16, checked at compile time")]
pub(crate) const PER_SECTOR: u8 = (SECTOR_SIZE / ENTRY_SIZE) as u8;
/// The longest file an append writes, 1 GiB: an append counts its bytes in 32 bits, well
/// inside them.
pub const MAX_APPEND_LEN: u32 = 1 << 30;

/// The longest name the crate appends, in characters: its entry set, a file entry, a stream
/// extension and the name's entries, must fit one sector.
pub const MAX_APPEND_NAME: usize = (PER_SECTOR as usize - 2) * NAME_CHARS_PER_ENTRY as usize;

/// The entries of the set of a name `name_len` characters long.
pub(crate) fn set_entries(name_len: usize) -> u8 {
    u8::try_from(name_len.div_ceil(NAME_CHARS_PER_ENTRY.into()).saturating_add(2))
        .unwrap_or(u8::MAX)
}
/// Bits in a sector of the allocation bitmap.
const BITS_PER_SECTOR: u32 = 8 * SECTOR_BYTES;

/// `VolumeFlags` bits the write side refuses.
const VOLUME_DIRTY: u16 = 0x02;
const MEDIA_FAILURE: u16 = 0x04;

/// `FileAttributes` of a new file: archive.
const ATTR_ARCHIVE: u16 = 0x20;
/// `GeneralSecondaryFlags`: `AllocationPossible` and `NoFatChain`.
const CONTIGUOUS: u8 = 0x03;

/// A run of clusters and where their bits are in the allocation bitmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BitRun {
    /// The bitmap's first device sector.
    pub bitmap_lba: Lba,
    pub first: u32,
    pub clusters: u32,
}

impl BitRun {
    /// The run's first bit: cluster 2 is bit 0.
    fn start_bit(self) -> u32 {
        self.first.saturating_sub(2)
    }

    /// The bitmap's sectors holding the run's bits: the first's index from the bitmap's start,
    /// and how many.
    pub(crate) fn sectors(self) -> (u32, u32) {
        let first = self.start_bit() / BITS_PER_SECTOR;
        let last =
            self.start_bit().saturating_add(self.clusters.saturating_sub(1)) / BITS_PER_SECTOR;
        (first, last.saturating_sub(first).saturating_add(1))
    }

    /// The device sector of the run's `i`th bitmap sector.
    pub(crate) fn lba(self, i: u32) -> Lba {
        self.bitmap_lba.saturating_add(self.sectors().0).saturating_add(i)
    }

    /// The bits of byte `at` of the run's `i`th bitmap sector that are the run's.
    pub(crate) fn mask(self, i: u32, at: usize) -> u8 {
        let byte_bit = self
            .sectors()
            .0
            .saturating_add(i)
            .saturating_mul(BITS_PER_SECTOR)
            .saturating_add(u32::try_from(at).unwrap_or(u32::MAX).saturating_mul(8));
        let start = self.start_bit();
        let end = start.saturating_add(self.clusters);
        // The byte's bits below the run's end and not below its start; at most 8 each.
        let below = |bit: u32| {
            let n = bit.saturating_sub(byte_bit).min(8);
            1u32.checked_shl(n).unwrap_or(0).saturating_sub(1)
        };
        u8::try_from(below(end) & !below(start)).unwrap_or(0)
    }
}

/// The run's bitmap sectors, fed in order: their CRC with the run's bits as 0, and how many of
/// the run's bits are set and clear.
#[derive(Debug, Clone)]
pub(crate) struct RunBits {
    run: BitRun,
    /// The run's bitmap sector read next.
    i: u32,
    crc: Crc32,
    pub set: u32,
    pub clear: u32,
}

impl RunBits {
    pub(crate) fn new(run: BitRun) -> Self {
        RunBits { run, i: 0, crc: Crc32::new(), set: 0, clear: 0 }
    }

    /// The device sector it needs next, or `None` once it has read them all.
    pub(crate) fn need(&self) -> Option<Lba> {
        (self.i < self.run.sectors().1).then(|| self.run.lba(self.i))
    }

    /// Takes the sector [`need`](Self::need) named.
    pub(crate) fn feed(&mut self, s: &Sector) {
        let (run, i) = (self.run, self.i);
        for (at, &b) in s.iter().enumerate() {
            let m = run.mask(i, at);
            self.crc.byte(b & !m);
            self.set = self.set.saturating_add((b & m).count_ones());
            self.clear = self.clear.saturating_add((!b & m).count_ones());
        }
        self.i = i.saturating_add(1);
    }

    /// The CRC of the sectors read, with the run's bits as 0.
    pub(crate) fn masked(&self) -> u32 {
        self.crc.value()
    }
}

/// Where the entry set goes: a run of unused entries in one directory sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Slot {
    pub lba: Lba,
    /// The first entry's index in the sector.
    pub index: u8,
    pub entries: u8,
    /// Whether every byte of the slot was zero when planned, so the end of the directory was
    /// in it.
    pub blank: bool,
}

impl Slot {
    /// The slot's bytes in its sector.
    pub(crate) fn range(self) -> core::ops::Range<usize> {
        let start = usize::from(self.index).saturating_mul(ENTRY_SIZE);
        start..start.saturating_add(usize::from(self.entries).saturating_mul(ENTRY_SIZE))
    }

    /// The index in the sector of the slot's first entry that is in use, if any.
    pub(crate) fn first_in_use(self, sector: &[u8; SECTOR_SIZE]) -> Option<u8> {
        let entries = sector.get(self.range()).unwrap_or(&[]).chunks(ENTRY_SIZE);
        let i = entries.into_iter().position(|e| e.first().is_some_and(|&t| in_use(t)))?;
        Some(u8::try_from(i).unwrap_or(0).saturating_add(self.index))
    }

    /// The CRC-32 of the slot's bytes in a sector.
    pub(crate) fn crc(self, sector: &[u8; SECTOR_SIZE]) -> u32 {
        crate::crc::crc32(sector.get(self.range()).unwrap_or(&[]))
    }

    /// The CRC-32 of a sector's bytes outside the slot.
    pub(crate) fn outside_crc(self, sector: &[u8; SECTOR_SIZE]) -> u32 {
        let r = self.range();
        let mut crc = Crc32::new();
        for (i, &b) in sector.iter().enumerate() {
            if !r.contains(&i) {
                crc.byte(b);
            }
        }
        crc.value()
    }
}

/// A file's entry set, built: a file entry, a stream extension and its name's entries.
#[derive(Clone)]
pub struct EntrySet {
    raw: [Raw; PER_SECTOR as usize],
    count: u8,
}

impl EntrySet {
    /// Its entries, 32 bytes each, as they are written.
    #[must_use]
    pub fn entries(&self) -> &[Raw] {
        self.raw.get(..usize::from(self.count)).unwrap_or(&[])
    }

    /// Builds the set of a contiguous file named `name` (ASCII, at most
    /// [`MAX_APPEND_NAME`] characters) of `len` bytes from `first`.
    pub(crate) fn new(
        name: &[u8],
        first: u32,
        len: u64,
        created: Timestamp,
        modified: Timestamp,
    ) -> Self {
        let count = set_entries(name.len()).min(PER_SECTOR);
        let mut raw = [[0u8; ENTRY_SIZE]; PER_SECTOR as usize];
        let (c, m) = (created.raw(), modified.raw());
        let mut file = [0u8; ENTRY_SIZE];
        put(&mut file, 0, &[FILE, count.saturating_sub(1)]);
        put(&mut file, 4, &ATTR_ARCHIVE.to_le_bytes());
        put(&mut file, 8, &c.0.to_le_bytes());
        put(&mut file, 12, &m.0.to_le_bytes());
        // The last access, which has no 10-millisecond field, is the modification.
        put(&mut file, 16, &m.0.to_le_bytes());
        put(&mut file, 20, &[c.1, m.1, c.2, m.2, m.2]);
        let mut stream = [0u8; ENTRY_SIZE];
        let hash = name_hash(name.iter().map(|&b| u16::from(b)));
        put(&mut stream, 0, &[STREAM, CONTIGUOUS, 0, u8::try_from(name.len()).unwrap_or(0)]);
        put(&mut stream, 4, &hash.to_le_bytes());
        put(&mut stream, 8, &len.to_le_bytes());
        put(&mut stream, 20, &first.to_le_bytes());
        put(&mut stream, 24, &len.to_le_bytes());
        let mut slots = raw.iter_mut();
        if let Some(s) = slots.next() {
            *s = file;
        }
        if let Some(s) = slots.next() {
            *s = stream;
        }
        for (s, chunk) in slots.zip(name.chunks(NAME_CHARS_PER_ENTRY.into())) {
            s[0] = NAME;
            for (i, &ch) in chunk.iter().enumerate() {
                put(s, i.saturating_mul(2).saturating_add(2), &[ch, 0]);
            }
        }
        let mut set = EntrySet { raw, count };
        let sum =
            set.entries().iter().enumerate().fold(0, |sum, (i, e)| checksum_entry(sum, e, i == 0));
        if let Some(f) = set.raw.first_mut() {
            put(f, 2, &sum.to_le_bytes());
        }
        set
    }
}

impl core::fmt::Debug for EntrySet {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("EntrySet").field("entries", &self.count).finish_non_exhaustive()
    }
}

fn put(entry: &mut Raw, at: usize, bytes: &[u8]) {
    if let Some(to) = entry.get_mut(at..at.saturating_add(bytes.len())) {
        to.copy_from_slice(bytes);
    }
}

/// Finds the first run of free clusters, fed the bitmap a sector at a time in order.
#[derive(Debug, Clone)]
pub(crate) struct RunSearch {
    need: u32,
    /// Clusters in the heap: bits past them are not clusters.
    count: u32,
    /// The bit the next byte fed starts at.
    next: u32,
    run_start: u32,
    run_len: u32,
}

impl RunSearch {
    pub(crate) fn new(need: u32, count: u32) -> Self {
        RunSearch { need, count, next: 0, run_start: 0, run_len: 0 }
    }

    /// Feeds the bitmap's next bytes, and returns the run's first cluster once found.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Option<u32> {
        for &b in bytes {
            for k in 0..8u32 {
                let bit = self.next;
                if bit >= self.count {
                    return None;
                }
                self.next = bit.saturating_add(1);
                if b.checked_shr(k).unwrap_or(0) & 1 != 0 {
                    self.run_len = 0;
                    continue;
                }
                if self.run_len == 0 {
                    self.run_start = bit;
                }
                self.run_len = self.run_len.saturating_add(1);
                if self.run_len >= self.need {
                    return Some(self.run_start.saturating_add(2));
                }
            }
        }
        None
    }
}

/// Finds the first slot for an entry set: `need` unused entries in one sector, none of them
/// after the end of the directory, fed the directory's unused entries in order. Entries in use
/// need not be fed: a run is unused entries at adjacent positions of one sector.
#[derive(Debug, Clone)]
pub(crate) struct SlotSearch {
    need: u8,
    run: Option<(Pos, u8)>,
    found: Option<Pos>,
}

impl SlotSearch {
    pub(crate) fn new(need: u8) -> Self {
        SlotSearch { need, run: None, found: None }
    }

    /// An unused entry at `pos`.
    pub(crate) fn unused(&mut self, pos: Pos) {
        let run = match self.run {
            Some((start, len))
                if start.lba == pos.lba
                    && u16::from(start.index).saturating_add(len.into())
                        == u16::from(pos.index) =>
            {
                (start, len.saturating_add(1))
            }
            _ => (pos, 1),
        };
        self.run = Some(run);
        if self.found.is_none() && run.1 >= self.need {
            self.found = Some(run.0);
        }
    }

    /// The end of the directory at `pos`, in `sector`: it and the unused entries after it in
    /// the sector may hold the set.
    pub(crate) fn end(&mut self, pos: Pos, sector: &[u8; SECTOR_SIZE]) {
        for index in pos.index..PER_SECTOR {
            let t = byte(sector, usize::from(index).saturating_mul(ENTRY_SIZE));
            if in_use(t) {
                break;
            }
            self.unused(Pos { lba: pos.lba, index });
        }
    }

    pub(crate) fn found(&self) -> Option<Pos> {
        self.found
    }
}

/// The source's bytes the run's sector `j` holds of a file of `len` bytes: from where, and how
/// many. The rest of the sector is zeros.
pub(crate) fn source(len: u32, j: u32) -> (u32, usize) {
    let offset = j.saturating_mul(SECTOR_BYTES);
    let n = usize::try_from(len.saturating_sub(offset)).unwrap_or(SECTOR_SIZE);
    (offset, n.min(SECTOR_SIZE))
}

/// Which write of an append's list a write is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum What {
    /// The run's `i`th bitmap sector: its bits set.
    Bits(u32),
    /// The run's sector `j`: the file's bytes from the source.
    Data(u32),
    /// The end of the directory to its sector's end: unused entries that are not the end.
    Pad(Slot),
    /// The slot: the entry set. The commit, the list's last.
    Commit(Slot),
}

impl What {
    pub(crate) fn kind(self) -> WriteKind {
        match self {
            What::Bits(_) => WriteKind::Bitmap,
            What::Data(_) => WriteKind::Data,
            What::Pad(_) | What::Commit(_) => WriteKind::Directory,
        }
    }
}

/// An append, planned: the free run for the file, the slot for its entry set, the entry set,
/// and the sector writes in the order they go out. Make one with
/// [`Volume::plan_append`]; carry it out with [`Volume::append`].
///
/// Its writes are, in order:
///
/// 1. the allocation bitmap's sectors holding the run's bits, each with only those bits set;
/// 2. the run's sectors, the file's bytes and zeros after its end;
/// 3. after the run reads back, only if the end of the directory is too near its sector's end
///    for the set: that sector, its entries from the end on changed from unused to unused but
///    not the end, so the end moves to the next sector, where the slot is;
/// 4. the directory sector holding the slot, with only the slot's entries changed, to the new
///    entry set. This write commits the file.
#[derive(Clone, PartialEq, Eq)]
pub struct Plan {
    pub(crate) serial: u32,
    pub(crate) boot_checksum: u32,
    pub(crate) volume_start: Lba,
    pub(crate) run: BitRun,
    pub(crate) data_lba: Lba,
    /// log2 of the sectors in a cluster.
    pub(crate) cluster_shift: u8,
    pub(crate) slot: Slot,
    /// The end of the directory's entries to its sector's end, padded with unused entries
    /// before the commit when the slot is the next sector's start.
    pub(crate) pad: Option<Slot>,
    /// At most [`MAX_APPEND_LEN`].
    pub(crate) len: u32,
    name: [u8; MAX_APPEND_NAME],
    name_len: u8,
    created: Timestamp,
    modified: Timestamp,
    pub(crate) bitmap_crc: u32,
    pub(crate) dir_crc: u32,
    /// The CRC-32 of the slot's bytes, unused, as planned.
    pub(crate) slot_crc: u32,
    pub(crate) first_sector_crc: u32,
}

impl core::fmt::Debug for Plan {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Plan")
            .field("name", &self.name())
            .field("len", &self.len)
            .field("first_cluster", &self.run.first)
            .field("clusters", &self.run.clusters)
            .field("directory_lba", &self.slot.lba)
            .field("slot", &self.slot.index)
            .finish_non_exhaustive()
    }
}

impl Plan {
    /// The file's name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.name
            .get(..usize::from(self.name_len))
            .and_then(|n| core::str::from_utf8(n).ok())
            .unwrap_or("")
    }

    /// The file's length in bytes: its `ValidDataLength` and `DataLength`.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.len
    }

    /// Always `false`: an append is never of an empty file.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The run's first cluster.
    #[must_use]
    pub fn first_cluster(&self) -> u32 {
        self.run.first
    }

    /// The clusters in the run.
    #[must_use]
    pub fn clusters(&self) -> u32 {
        self.run.clusters
    }

    /// The run's sectors: the first device sector and how many.
    #[must_use]
    pub fn data_sectors(&self) -> (u32, u32) {
        (self.data_lba, self.run.clusters.checked_shl(self.cluster_shift.into()).unwrap_or(0))
    }

    /// The allocation bitmap's sectors the run's bits are in: the first device sector and how
    /// many, one or more.
    #[must_use]
    pub fn bitmap_sectors(&self) -> (u32, u32) {
        (self.run.lba(0), self.run.sectors().1)
    }

    /// The directory sector the entry set goes in.
    #[must_use]
    pub fn directory_sector(&self) -> u32 {
        self.slot.lba
    }

    /// The slot: the first entry's index in the directory sector, and the entries.
    #[must_use]
    pub fn slot(&self) -> (u8, u8) {
        (self.slot.index, self.slot.entries)
    }

    /// The directory sector padded before the commit, if any, and the first entry padded.
    #[must_use]
    pub fn padding(&self) -> Option<(u32, u8)> {
        self.pad.map(|p| (p.lba, p.index))
    }

    /// The entry set the commit writes into the slot.
    #[must_use]
    pub fn entry_set(&self) -> EntrySet {
        let name = self.name.get(..usize::from(self.name_len)).unwrap_or(&[]);
        EntrySet::new(name, self.run.first, self.len.into(), self.created, self.modified)
    }

    /// How many sector writes the append makes.
    #[must_use]
    pub fn writes(&self) -> u32 {
        self.run
            .sectors()
            .1
            .saturating_add(self.data_sectors().1)
            .saturating_add(u32::from(self.pad.is_some()))
            .saturating_add(1)
    }

    /// The `index`th sector write, from 0: its device sector and what it is for, or `None` past
    /// the last.
    #[must_use]
    pub fn write(&self, index: u32) -> Option<(u32, WriteKind)> {
        self.step(index).map(|(lba, what)| (lba, what.kind()))
    }

    /// The `index`th sector write, from 0: its device sector and which write of the list it is.
    /// The one place a write's index is read.
    pub(crate) fn step(&self, index: u32) -> Option<(Lba, What)> {
        let bitmap = self.run.sectors().1;
        let (data_lba, data) = self.data_sectors();
        if index < bitmap {
            Some((self.run.lba(index), What::Bits(index)))
        } else if let Some(j) = index.checked_sub(bitmap).filter(|&j| j < data) {
            Some((data_lba.saturating_add(j), What::Data(j)))
        } else {
            match (index.checked_sub(bitmap.saturating_add(data)), self.pad) {
                (Some(0), Some(pad)) => Some((pad.lba, What::Pad(pad))),
                (Some(0), None) | (Some(1), Some(_)) => {
                    Some((self.slot.lba, What::Commit(self.slot)))
                }
                _ => None,
            }
        }
    }

    /// The source's bytes the run's sector `j` holds; see [`source`].
    pub(crate) fn source(&self, j: u32) -> Put {
        let (offset, n) = source(self.len, j);
        Put::Source { offset, n }
    }

    /// What the caller keeps, somewhere that survives a reset, from before the append's first
    /// write until it has finished or recovery has resolved it.
    #[must_use]
    pub fn record(&self) -> Record {
        Record {
            serial: self.serial,
            boot_checksum: self.boot_checksum,
            first_cluster: self.run.first,
            clusters: self.run.clusters,
            bitmap_crc: self.bitmap_crc,
            first_sector_crc: self.first_sector_crc,
            dir_sector: self.slot.lba.saturating_sub(self.volume_start),
            dir_crc: self.dir_crc,
            slot_crc: self.slot_crc,
            name_hash: name_hash(self.name().bytes().map(u16::from)),
            slot: self.slot.index,
            entries: self.slot.entries,
            blank: self.slot.blank,
        }
    }

    /// A verifier for the plan's writes, to check each before it goes out; see [`Verifier`].
    #[must_use]
    pub fn verifier(&self) -> Verifier<'_> {
        Verifier::append(self)
    }
}

/// Whether a name can be appended: 1 to [`MAX_APPEND_NAME`] ASCII characters, each allowed,
/// the last neither a dot nor a space, which FatFs and Windows drop from a name they look up.
fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_APPEND_NAME
        && name.bytes().all(|b| b.is_ascii() && name_char_allowed(b.into()))
        && !name.ends_with(['.', ' '])
}

/// The write side refuses a volume whose `VolumeDirty` or `MediaFailure` flag is set.
pub(crate) fn writable<E, S>(v: &Opened) -> Result<(), WriteError<E, S>> {
    let flags = v.geometry.volume_flags();
    if flags & VOLUME_DIRTY != 0 {
        Err(WriteError::VolumeDirty)
    } else if flags & MEDIA_FAILURE != 0 {
        Err(WriteError::MediaFailure)
    } else {
        Ok(())
    }
}

impl<D: BlockDevice> Volume<D> {
    /// Plans appending the file `name` of `len` bytes to `dir`, created and last modified at
    /// the times given; the last access is the modification. Every cluster of `dir`, and of
    /// each directory above it, was allocated when [`Volume::append_dir`] found it, and an
    /// append takes only clusters free in the bitmap, so the run is never one of theirs. It
    /// reads, and writes nothing:
    ///
    /// - the whole directory, every entry set checked, to see the name is not there and to
    ///   find the first slot: unused entries for the set, inside one sector, none after the
    ///   end of the directory; and no entry after the end in use;
    /// - the allocation bitmap from its start until the first run of free clusters long
    ///   enough, so at most the whole bitmap;
    /// - the run's bitmap sectors and the slot's sector again, for the [`Record`]'s checks;
    /// - the source's first sector, whose CRC the record keeps so that recovery can tell a run
    ///   of its own.
    ///
    /// # Errors
    ///
    /// Before anything else: [`WriteError::VolumeDirty`] or [`WriteError::MediaFailure`];
    /// [`WriteError::StaleDirectory`]; [`WriteError::InvalidName`];
    /// [`WriteError::EmptyFile`]; [`WriteError::TooLarge`]. Then, as it reads: a device error;
    /// a [`Refusal`](crate::Refusal) for a malformed entry set; [`WriteError::NameExists`];
    /// [`Refusal::EntryAfterEnd`](crate::Refusal::EntryAfterEnd); [`WriteError::NoSlot`];
    /// [`WriteError::NoSpace`]; the source's error.
    pub async fn plan_append<S: Source>(
        &mut self,
        dir: &AppendDir,
        name: &str,
        len: u32,
        created: Timestamp,
        modified: Timestamp,
        source: &mut S,
    ) -> Result<Plan, WriteError<D::Error, S::Error>> {
        writable(&self.v)?;
        let dir = self.target(dir)?;
        if !name_ok(name) {
            return Err(WriteError::InvalidName);
        }
        if len == 0 {
            return Err(WriteError::EmptyFile);
        }
        let g = self.v.geometry;
        let clusters = u32::try_from(g.heap().clusters_for(len.into()))
            .ok()
            .filter(|&c| c <= g.cluster_count() && len <= MAX_APPEND_LEN)
            .ok_or(WriteError::TooLarge)?;
        let mut planning = Planning::new(dir, name.as_bytes(), clusters);
        self.run(&mut planning).await?;
        // Borrowed, not moved out of the future: a move there is a `memmove`.
        let Some(found) = &planning.found else { return Err(WriteError::NoSlot) };
        let first_sector_crc =
            self.first_sector_crc(source, len).await.map_err(WriteError::Source)?;
        let mut stored = [0u8; MAX_APPEND_NAME];
        if let Some(s) = stored.get_mut(..name.len()) {
            s.copy_from_slice(name.as_bytes());
        }
        Ok(Plan {
            serial: g.serial(),
            boot_checksum: g.boot_checksum(),
            volume_start: g.start,
            run: found.run,
            data_lba: g.cluster_lba(found.run.first),
            cluster_shift: g.boot.cluster_shift,
            slot: found.slot,
            pad: found.pad,
            len,
            name: stored,
            name_len: u8::try_from(name.len()).unwrap_or(0),
            created,
            modified,
            bitmap_crc: found.bitmap_crc,
            dir_crc: found.dir_crc,
            slot_crc: found.slot_crc,
            first_sector_crc,
        })
    }
}

/// What planning finds on the volume.
struct Found {
    run: BitRun,
    slot: Slot,
    pad: Option<Slot>,
    bitmap_crc: u32,
    dir_crc: u32,
    slot_crc: u32,
}

/// Planning, stepped a sector at a time: the directory, for the name and a slot; then the
/// bitmap, for a run; then the sectors whose CRCs the record keeps.
struct Planning<'a> {
    name: &'a [u8],
    /// The entries of the new file's set.
    entries: u8,
    clusters: u32,
    /// The slot, and the end of the directory to pad first, once the directory is read.
    slot: (Pos, Option<Pos>),
    phase: Phase,
    found: Option<Found>,
}

#[allow(clippy::large_enum_variant, reason = "no allocation; one phase at a time, in place")]
enum Phase {
    /// The directory, every entry set in it; the slot search is fed its unused entries.
    Dir { walk: Walk, sets: Sets, search: SlotSearch },
    /// Past the end-of-directory entry at `end`, every entry to the directory's last cluster,
    /// each of which must be unused. `after` is the walk as it stood at the end.
    Rest { rest: Walk, after: Walk, end: Pos, search: SlotSearch },
    /// The first entry of the sector after the end's: the slot, when the end is too near its
    /// sector's end for the set.
    NextSector { walk: Walk, end: Pos },
    /// The bitmap's sector `i`, searched for the first run long enough.
    Run { search: RunSearch, i: u32 },
    /// The run's bitmap sectors, into their CRC with the run's bits as 0.
    RunCrc(RunBits),
    /// The slot's sector.
    Slot { run: BitRun, crc: u32 },
}

impl<'a> Planning<'a> {
    fn new(dir: Dir, name: &'a [u8], clusters: u32) -> Self {
        let entries = set_entries(name.len());
        Planning {
            name,
            entries,
            clusters,
            slot: (Pos::default(), None),
            found: None,
            phase: Phase::Dir {
                walk: Walk::new(dir),
                sets: Sets::default(),
                search: SlotSearch::new(entries),
            },
        }
    }

    /// The directory is read and the slot found: the bitmap comes next, the phase returned.
    fn slot_found<E, S>(
        &mut self,
        v: &Opened,
        slot: Option<(Pos, Option<Pos>)>,
    ) -> Result<Phase, WriteError<E, S>> {
        self.slot = slot.ok_or(WriteError::NoSlot)?;
        let search = RunSearch::new(self.clusters, v.geometry.cluster_count());
        Ok(Phase::Run { search, i: 0 })
    }

    /// The sector the phase needs, moving through phases that need none.
    fn need<E, S>(&mut self, v: &Opened) -> Result<Step, WriteError<E, S>> {
        let g = &v.geometry;
        // Each turn names a sector or moves to a later phase, so at most once a phase.
        loop {
            match &mut self.phase {
                Phase::Dir { walk, sets, search } => {
                    if let Some(lba) = dir::need(walk, sets, g)? {
                        return Ok(Step::Read(lba));
                    }
                    // The directory's last cluster, with no end-of-directory entry.
                    let slot = search.found().map(|s| (s, None));
                    self.phase = self.slot_found(v, slot)?;
                }
                Phase::Rest { rest, after, end, search } => {
                    if let Some(lba) = rest.need(g)? {
                        return Ok(Step::Read(lba));
                    }
                    if let Some(s) = search.found() {
                        self.phase = self.slot_found(v, Some((s, None)))?;
                    } else {
                        let (walk, end) = (after.clone(), *end);
                        self.phase = Phase::NextSector { walk, end };
                    }
                }
                Phase::NextSector { walk, .. } => match walk.need(g)? {
                    Some(lba) => return Ok(Step::Read(lba)),
                    None => self.phase = self.slot_found(v, None)?,
                },
                Phase::Run { i, .. } => {
                    if u64::from(*i) >= v.bitmap.data_len.div_ceil(SECTOR_SIZE as u64) {
                        return Err(WriteError::NoSpace);
                    }
                    return Ok(Step::Read(v.bitmap_lba().saturating_add(*i)));
                }
                Phase::RunCrc(bits) => {
                    if let Some(lba) = bits.need() {
                        return Ok(Step::Read(lba));
                    }
                    self.phase = Phase::Slot { run: bits.run, crc: bits.masked() };
                }
                Phase::Slot { .. } => return Ok(Step::Read(self.slot.0.lba)),
            }
        }
    }

    /// Takes the sector the phase named.
    fn take<E, S>(
        &mut self,
        v: &Opened,
        sector: &Sector,
    ) -> Result<Option<Found>, WriteError<E, S>> {
        let g = &v.geometry;
        match &mut self.phase {
            Phase::Dir { walk, sets, search } => match dir::item(walk, sets, g, sector)? {
                Some(Item::File(e)) if e.may_be(self.name) => return Err(WriteError::NameExists),
                Some(Item::Unused(pos)) => search.unused(pos),
                Some(Item::End(end)) => {
                    // The end and the unused entries after it in its sector may hold the set.
                    search.end(end, sector);
                    let (rest, after, search) = (walk.clone(), walk.clone(), search.clone());
                    self.phase = Phase::Rest { rest, after, end, search };
                }
                Some(Item::File(_) | Item::Root(..)) | None => {}
            },
            Phase::Rest { rest, .. } => {
                if rest.feed(g, sector)?.is_some_and(|raw| in_use(byte(&raw, 0))) {
                    return Err(Refusal::EntryAfterEnd.into());
                }
            }
            Phase::NextSector { walk, end } => {
                if walk.feed(g, sector)?.is_some() && walk.last.lba != end.lba {
                    let mut tail = SlotSearch::new(self.entries);
                    tail.end(walk.last, sector);
                    let slot = tail.found().map(|s| (s, Some(*end)));
                    self.phase = self.slot_found(v, slot)?;
                }
            }
            Phase::Run { search, i } => match search.feed(sector) {
                Some(first) => {
                    let run = BitRun { bitmap_lba: v.bitmap_lba(), first, clusters: self.clusters };
                    self.phase = Phase::RunCrc(RunBits::new(run));
                }
                None => *i = i.saturating_add(1),
            },
            Phase::RunCrc(bits) => bits.feed(sector),
            Phase::Slot { run, crc } => {
                let (pos, pad) = self.slot;
                let mut slot =
                    Slot { lba: pos.lba, index: pos.index, entries: self.entries, blank: false };
                slot.blank = sector.get(slot.range()).is_some_and(|s| s.iter().all(|&b| b == 0));
                return Ok(Some(Found {
                    run: *run,
                    slot,
                    pad: pad.map(|p| Slot {
                        lba: p.lba,
                        index: p.index,
                        entries: PER_SECTOR.saturating_sub(p.index),
                        blank: false,
                    }),
                    bitmap_crc: *crc,
                    dir_crc: slot.outside_crc(sector),
                    slot_crc: slot.crc(sector),
                }));
            }
        }
        Ok(None)
    }
}

impl<E, S> Core<WriteError<E, S>> for Planning<'_> {
    type W = Infallible;

    fn start(&mut self, v: &Opened) -> Result<Step, WriteError<E, S>> {
        self.need(v)
    }

    fn feed(&mut self, v: &Opened, sector: &Sector) -> Result<Step, WriteError<E, S>> {
        self.found = self.take(v, sector)?;
        if self.found.is_some() {
            return Ok(Step::Done);
        }
        self.need(v)
    }
}

#[cfg(test)]
#[allow(clippy::many_single_char_names, clippy::cast_possible_truncation)]
mod tests {
    use super::*;
    use crate::entry::tests::HEAP;
    use crate::entry::Builder;
    use std::vec::Vec;

    fn time() -> Timestamp {
        Timestamp::new(2026, 12, 1, 9, 30, 1).unwrap().with_millisecond(250).unwrap()
    }

    #[test]
    fn an_entry_set_reads_back_through_the_reader() {
        let t = time().with_utc_offset(-300).unwrap();
        let m = Timestamp::new(2026, 12, 1, 10, 45, 58).unwrap().with_utc_offset(-300).unwrap();
        for name in
            ["a", "2026-12-01-09-30-00.fit", &"x".repeat(15), &"y".repeat(16), &"z".repeat(210)]
        {
            let set = EntrySet::new(name.as_bytes(), 7, 5000, t, m);
            assert_eq!(
                std::format!("{set:?}"),
                std::format!("EntrySet {{ entries: {}, .. }}", set.entries().len())
            );
            let raw = set.entries();
            assert_eq!(raw.len(), 2 + name.len().div_ceil(15), "{name}");
            let mut b = Builder::new(&raw[0]).unwrap();
            for e in &raw[1..] {
                b.add(e).unwrap();
            }
            assert!(b.complete());
            let e = b.finish(HEAP).unwrap();
            assert!(e.name_is(name.as_bytes()));
            assert_eq!((e.first_cluster(), e.len(), e.data_len()), (7, 5000, 5000));
            assert!(e.is_contiguous() && !e.is_dir());
            assert_eq!(e.attributes(), 0x20);
            assert_eq!(e.created(), t);
            assert_eq!(e.modified(), m);
            // The last access is the modification, without its 10-millisecond part.
            let a = e.accessed();
            assert_eq!((a.year(), a.month(), a.day(), a.hour(), a.minute()), (2026, 12, 1, 10, 45));
            assert_eq!(a.second(), 58);
            assert_eq!(a.utc_offset_minutes(), Some(-300));
            // Every byte the specification reserves is zero.
            assert_eq!(&raw[0][6..8], &[0, 0]);
            assert_eq!(&raw[0][25..32], &[0; 7]);
            assert_eq!(raw[1][2], 0);
            assert_eq!(&raw[1][6..8], &[0, 0]);
            assert_eq!(&raw[1][16..20], &[0; 4]);
            for n in &raw[2..] {
                assert_eq!(n[1], 0);
            }
        }
    }

    #[test]
    fn an_entry_sets_bytes_are_as_the_specification_lays_them_out() {
        let t = Timestamp::new(2026, 12, 1, 9, 30, 0).unwrap().with_utc_offset(60).unwrap();
        let set = EntrySet::new(b"ab", 0x1234_5678, 0x0102_0304_0506, t, t);
        let r = set.entries();
        assert_eq!(r.len(), 3);
        assert_eq!(&r[0][..2], &[0x85, 2]);
        assert_eq!(&r[0][4..6], &[0x20, 0]);
        let raw = t.raw().0.to_le_bytes();
        assert_eq!(&r[0][8..12], &raw);
        assert_eq!(&r[0][12..16], &raw);
        assert_eq!(&r[0][16..20], &raw);
        assert_eq!(&r[0][20..25], &[0, 0, 0x84, 0x84, 0x84]);
        assert_eq!(&r[1][..4], &[0xC0, 3, 0, 2]);
        let hash = crate::checksum::add16(
            crate::checksum::add16(
                crate::checksum::add16(crate::checksum::add16(0, b'A'), 0),
                b'B',
            ),
            0,
        );
        assert_eq!(&r[1][4..6], &hash.to_le_bytes());
        assert_eq!(&r[1][8..16], &0x0102_0304_0506u64.to_le_bytes());
        assert_eq!(&r[1][20..24], &0x1234_5678u32.to_le_bytes());
        assert_eq!(&r[1][24..32], &0x0102_0304_0506u64.to_le_bytes());
        assert_eq!(&r[2][..6], &[0xC1, 0, b'a', 0, b'b', 0]);
        assert_eq!(&r[2][6..], &[0; 26]);
        // The checksum, as the specification computes it over the three entries.
        let mut sum: u16 = 0;
        for (i, b) in r.iter().flatten().enumerate() {
            if i != 2 && i != 3 {
                sum = (if sum & 1 != 0 { 0x8000 } else { 0 }) + (sum >> 1) + u16::from(*b);
            }
        }
        assert_eq!(&r[0][2..4], &sum.to_le_bytes());
    }

    fn bitmap(bits: &[bool]) -> Vec<u8> {
        let mut out = std::vec![0u8; bits.len().div_ceil(8)];
        for (i, &b) in bits.iter().enumerate() {
            if b {
                out[i / 8] |= 1 << (i % 8);
            }
        }
        out
    }

    fn search(bits: &[bool], need: u32, count: u32, chunk: usize) -> Option<u32> {
        let mut s = RunSearch::new(need, count);
        bitmap(bits).chunks(chunk).find_map(|c| s.feed(c))
    }

    #[test]
    fn the_run_search_finds_the_first_long_enough_run() {
        let b = |s: &str| s.chars().map(|c| c == '1').collect::<Vec<_>>();
        assert_eq!(search(&b("0000"), 1, 4, 1), Some(2));
        assert_eq!(search(&b("1000"), 1, 4, 1), Some(3));
        assert_eq!(search(&b("1011000111"), 3, 10, 1), Some(6));
        assert_eq!(search(&b("1011000111"), 4, 10, 1), None);
        assert_eq!(search(&b("1111111100000000"), 8, 16, 1), Some(10));
        // A run across bytes and across the chunks fed.
        assert_eq!(search(&b("1111110000001111"), 6, 16, 1), Some(8));
        // Bits past the heap's clusters are not free clusters.
        assert_eq!(search(&b("1111110000000000"), 6, 10, 2), None);
        assert_eq!(search(&b("1111110000000000"), 4, 10, 2), Some(8));
        assert_eq!(search(&b("1111111111111111"), 1, 16, 2), None);
        // A run of the whole heap.
        assert_eq!(search(&b("00000000000"), 11, 11, 3), Some(2));
    }

    #[test]
    fn the_run_search_against_a_naive_one() {
        let mut seed = 12345u32;
        for _ in 0..500 {
            let n = 1 + (seed % 200) as usize;
            let bits: Vec<bool> = (0..n)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    !(seed >> 16).is_multiple_of(3)
                })
                .collect();
            let need = 1 + (seed >> 8) % 4;
            let naive = (0..n)
                .find(|&i| i + need as usize <= n && bits[i..i + need as usize].iter().all(|&b| !b))
                .map(|i| i as u32 + 2);
            assert_eq!(search(&bits, need, n as u32, 1 + (seed as usize % 7)), naive);
        }
    }

    #[test]
    fn the_runs_bits_are_read_from_its_bitmap_sectors_and_no_other() {
        // A run over two bitmap sectors: half its bits set, the rest of the sectors all set.
        let run = BitRun { bitmap_lba: 100, first: 2 + 4092, clusters: 8 };
        let mut bits = RunBits::new(run);
        let mut read = Vec::new();
        while let Some(lba) = bits.need() {
            assert!(read.len() < 3, "{read:?}");
            read.push(lba);
            let mut s = [0xFF; SECTOR_SIZE];
            s[if lba == 100 { 511 } else { 0 }] = 0x0F;
            bits.feed(&s);
        }
        assert_eq!(read, [100, 101]);
        assert_eq!((bits.set, bits.clear), (4, 4));
    }

    #[test]
    fn a_runs_bitmap_sectors_and_masks() {
        let run = BitRun { bitmap_lba: 100, first: 2, clusters: 1 };
        assert_eq!(run.sectors(), (0, 1));
        assert_eq!((run.lba(0), run.mask(0, 0), run.mask(0, 1)), (100, 1, 0));
        let run = BitRun { bitmap_lba: 100, first: 2 + 4095, clusters: 2 };
        assert_eq!(run.sectors(), (0, 2));
        assert_eq!((run.lba(0), run.lba(1)), (100, 101));
        assert_eq!(run.mask(0, 511), 0x80);
        assert_eq!(run.mask(1, 0), 0x01);
        assert_eq!(run.mask(0, 510), 0);
        let run = BitRun { bitmap_lba: 100, first: 2 + 4096 + 3, clusters: 10 };
        assert_eq!(run.sectors(), (1, 1));
        assert_eq!(run.lba(0), 101);
        assert_eq!((run.mask(0, 0), run.mask(0, 1), run.mask(0, 2)), (0xF8, 0x1F, 0));
        // Every bit of the run is in exactly one mask, and no other bit is.
        let run = BitRun { bitmap_lba: 0, first: 2 + 4000, clusters: 5000 };
        let (_, n) = run.sectors();
        assert_eq!(n, 3);
        let mut ones = 0u32;
        for i in 0..n {
            for at in 0..512 {
                let m = run.mask(i, at);
                ones += m.count_ones();
                for b in 0..8 {
                    let bit = (run.sectors().0 + i) * 4096 + at as u32 * 8 + b;
                    assert_eq!(m >> b & 1 == 1, (4000..9000).contains(&bit));
                }
            }
        }
        assert_eq!(ones, 5000);
    }

    fn pos(lba: Lba, index: u8) -> Pos {
        Pos { lba, index }
    }

    #[test]
    fn the_slot_search_wants_one_sector_and_nothing_after_the_end() {
        let zero = [0u8; SECTOR_SIZE];
        // A gap of three before the end does not hold four; the end does.
        let mut s = SlotSearch::new(4);
        for i in 0..3 {
            s.unused(pos(10, i));
        }
        // An entry in use at 3 breaks the run: the next unused one is not adjacent.
        s.end(pos(10, 7), &zero);
        assert_eq!(s.found(), Some(pos(10, 7)));
        // A gap that runs into the end counts as one run.
        let mut s = SlotSearch::new(4);
        s.unused(pos(10, 5));
        s.unused(pos(10, 6));
        s.end(pos(10, 7), &zero);
        assert_eq!(s.found(), Some(pos(10, 5)));
        // A run across two sectors does not hold a set.
        let mut s = SlotSearch::new(3);
        s.unused(pos(10, 14));
        s.unused(pos(10, 15));
        s.unused(pos(11, 0));
        assert_eq!(s.found(), None);
        s.unused(pos(11, 1));
        s.unused(pos(11, 2));
        assert_eq!(s.found(), Some(pos(11, 0)));
        // The end too near a sector's end leaves no slot: the next sector is after it.
        let mut s = SlotSearch::new(4);
        s.end(pos(10, 13), &zero);
        assert_eq!(s.found(), None);
        // The first slot wins.
        let mut s = SlotSearch::new(3);
        for i in 0..3 {
            s.unused(pos(10, i));
        }
        s.end(pos(12, 0), &zero);
        assert_eq!(s.found(), Some(pos(10, 0)));
        // Unused entries either side of one in use are two runs.
        let mut s = SlotSearch::new(3);
        for i in [0, 1, 3, 4] {
            s.unused(pos(10, i));
        }
        assert_eq!(s.found(), None);
        // An entry in use after the end, which only a malformed directory has, is not unused.
        let mut sector = [0u8; SECTOR_SIZE];
        sector[32 * 9] = 0x85;
        let mut s = SlotSearch::new(4);
        s.end(pos(10, 6), &sector);
        assert_eq!(s.found(), None);
        s.end(pos(10, 10), &sector);
        assert_eq!(s.found(), Some(pos(10, 10)));
        // Positions that skip an entry do not join.
        let mut s = SlotSearch::new(2);
        s.unused(pos(10, 1));
        s.unused(pos(10, 3));
        assert_eq!(s.found(), None);
    }

    #[test]
    fn names_that_can_be_appended() {
        assert!(name_ok("2026-12-01-09-30-00.fit"));
        assert!(name_ok(&"n".repeat(MAX_APPEND_NAME)));
        for bad in
            ["", "a/b", "caf\u{e9}", "a:b", "a*", "a\u{1}", "a?", "a\\b", "a|b", "a\"", "<", ">"]
        {
            assert!(!name_ok(bad), "{bad:?}");
        }
        for bad in [".", "..", "a.", "a "] {
            assert!(!name_ok(bad), "{bad:?}");
        }
        assert!(!name_ok(&"n".repeat(MAX_APPEND_NAME + 1)));
        // The longest name's set fills a sector.
        assert_eq!(set_entries(MAX_APPEND_NAME), PER_SECTOR);
        assert_eq!(set_entries(MAX_APPEND_NAME + 1), PER_SECTOR + 1);
    }
}
