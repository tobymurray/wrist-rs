//! The archive's files as a read-only FAT32 volume: a workout's FIT, or a capture's bytes. Nothing
//! of the volume is on the card: its boot sector, table and directories are made as they are read,
//! and a file's clusters are the units its record's run holds, but for a capture's marks.

use core::fmt::Write as _;

use embassy_futures::yield_now;
use wrist_flash::plan::crc32;
use wrist_logic::file_name::{FitName, Stamp};
use wrist_logic::time::civil_of_seconds;
use wrist_workout::record::local_start;
use wrist_workout::Nonce;

use crate::archive::{Error, Record, What};
use crate::card::Sector;
use crate::sector::AreaId;
use crate::shape::{is_marks, stream_units, units_of, Part, UNIT_SECTORS};
use crate::shared::{ErrorOf, Shared};
use crate::turns::{Pin, Reader};

/// The volume's name.
pub const LABEL: &str = "WRIST-RS";
const LABEL_BYTES: [u8; 11] = *b"WRIST-RS   ";
const FOLDER: [u8; 11] = *b"ACTIVITY   ";

const RESERVED: u32 = 32;
/// Table entries in a sector.
const PER_SECTOR: u32 = 128;
/// The fewest clusters that make a FAT32, a margin over the format's 65,525.
const FEWEST: u32 = 65_600;
const ROOT: u32 = 2;
const FIRST_FOLDER: u32 = 3;
const END: u32 = 0x0FFF_FFFF;
/// A directory's entries in a sector.
const ENTRY: usize = 32;
const ENTRIES: u32 = 16;
/// Entries each file has: a name's, then the file's own.
const PER_FILE: u32 = 4;
const NAME_ENTRIES: usize = 3;
/// Characters of a name in one entry.
const PIECE: usize = 13;
const READ_ONLY: u8 = 0x01;
const VOLUME: u8 = 0x08;
const DIRECTORY: u8 = 0x10;
const LONG_NAME: u8 = 0x0F;
const DELETED: u8 = 0xE5;

/// One of the volume's files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct File {
    seq: u32,
    /// The unit it starts at, from the workouts' first.
    start: u32,
    len: u32,
    start_utc: u32,
    /// A workout's, or `None` for a capture.
    nonce: Option<Nonce>,
    zone_quarters: Option<i8>,
    /// A workout's sport and sub-sport.
    sport: (u8, u8),
}

impl File {
    /// A place in a table.
    pub const EMPTY: Self = Self {
        seq: 0,
        start: 0,
        len: 0,
        start_utc: 0,
        nonce: None,
        zone_quarters: None,
        sport: (0, 0),
    };

    fn of(r: &Record, first: u32) -> Self {
        let (start_utc, nonce, zone_quarters, sport) = match r.what {
            What::Workout { header: h, .. } => {
                (h.start_utc, Some(h.nonce), h.zone_quarters, (h.sport, h.sub_sport))
            }
            What::Capture { capture: c, .. } => (c.start_utc, None, c.zone_quarters, (0, 0)),
        };
        let start = first.saturating_add(r.run.start);
        Self { seq: r.seq, start, len: r.len, start_utc, nonce, zone_quarters, sport }
    }

    /// Whether both are of one workout, and so have one name.
    fn names_as(&self, other: &Self) -> bool {
        self.nonce.is_some() && (self.nonce, self.start_utc) == (other.nonce, other.start_utc)
    }

    /// Its start by the clock where it was, as Unix seconds.
    fn local(&self) -> i64 {
        local_start(self.start_utc, self.zone_quarters)
    }

    /// The units from its start to its end, a capture's marks among them.
    fn units(&self) -> u32 {
        let units = units_of(self.len);
        if self.nonce.is_none() {
            stream_units(units)
        } else {
            units
        }
    }

    /// Whether `unit` of the data, among its own, holds marks and none of its bytes.
    fn passes(&self, unit: u32) -> bool {
        self.nonce.is_none() && is_marks(unit.saturating_sub(self.start))
    }
}

/// Puts in `table` the newest of `archive`'s files it holds, the newest first, but for records that do
/// not read; how many, and what keeps them from being let go. `first` is the unit its part starts at.
async fn fill<S: Shared>(
    archive: &S,
    first: u32,
    table: &mut [File],
) -> Result<(usize, Option<Pin>), ErrorOf<S>> {
    let (numbers, mut pin) = {
        let mut a = archive.hold().await?;
        let numbers = a.numbers();
        let pin = match &numbers {
            Some(all) => Some(a.pin(Reader::Drive, *all.start())?),
            None => None,
        };
        (numbers, pin)
    };
    let (mut n, mut oldest) = (0usize, None);
    for seq in numbers.into_iter().flatten().rev() {
        if n >= table.len() {
            break;
        }
        let record = archive.hold().await?.record(seq).await;
        match record {
            Ok(Some(r)) if r.len > 0 => {
                let file = File::of(&r, first);
                // `keep` may leave a workout in two records, the older short or not confirmed: the
                // newest has the name.
                let named = table.iter().take(n).any(|f| f.names_as(&file));
                if let Some(f) = table.get_mut(n).filter(|_| !named) {
                    *f = file;
                    (n, oldest) = (n.saturating_add(1), Some(seq));
                }
            }
            Ok(_) | Err(Error::Unread) => {}
            Err(e) => return Err(e),
        }
        yield_now().await;
    }
    match (&mut pin, oldest) {
        (Some(pin), Some(oldest)) => pin.raise(oldest),
        _ => pin = None,
    }
    Ok((n, pin))
}

/// The volume over the records its table holds, as the archive stood when it was opened. They are
/// kept from being let go for as long as it is there.
#[derive(Debug)]
pub struct Volume<'a> {
    /// By where they start.
    files: &'a [File],
    _pins: [Option<Pin>; 2],
    area: AreaId,
    /// The unit the captures' part starts at.
    captures: u32,
    /// Clusters the folder can take, and those it does.
    folder: u32,
    folder_used: u32,
    clusters: u32,
    table: u32,
}

impl<'a> Volume<'a> {
    /// The volume of the files of both parts of an archive, but for records that do not read: the
    /// captures', and the newest workouts that the rest of `table` holds. A part is held for one
    /// record at a time.
    ///
    /// # Errors
    ///
    /// The card's, or [`Error::InUse`] while there is another.
    pub async fn open<S: Shared>(
        workouts: &S,
        captures: &S,
        table: &'a mut [File],
    ) -> Result<Self, ErrorOf<S>> {
        let (area, shape) = {
            let a = workouts.hold().await?;
            (a.area(), a.shape())
        };
        let first = shape.units_to_captures();
        let units = first.saturating_add(shape.ring(Part::Captures).units());
        let (of_captures, captures_pin) = fill(captures, first, table).await?;
        let rest = table.get_mut(of_captures..).unwrap_or_default();
        let (of_workouts, workouts_pin) = fill(workouts, 0, rest).await?;
        let n = of_captures.saturating_add(of_workouts);
        let capacity = u32::try_from(table.len()).unwrap_or(u32::MAX);
        let files = table.get_mut(..n).unwrap_or_default();
        // Oldest first, and the workouts before the captures.
        files.reverse();
        let (of_workouts, of_captures) =
            files.split_at_mut_checked(of_workouts).unwrap_or_default();
        sort_by_start(of_workouts, |f| f.start);
        sort_by_start(of_captures, |f| f.start);
        // Only a card made on purpose holds files that share units: the first has them.
        let (mut n, mut end) = (0usize, 0);
        for i in 0..files.len() {
            let Some(f) = files.get(i).copied().filter(|f| f.start >= end) else { continue };
            end = f.start.saturating_add(f.units());
            if let Some(kept) = files.get_mut(n) {
                *kept = f;
                n = n.saturating_add(1);
            }
        }
        let files = files.get(..n).unwrap_or_default();
        let folder_for = |files: u32| {
            files
                .saturating_add(1)
                .saturating_mul(PER_FILE)
                .div_ceil(ENTRIES.saturating_mul(UNIT_SECTORS))
        };
        let folder = folder_for(capacity);
        let clusters = units.saturating_add(folder).saturating_add(1).max(FEWEST);
        Ok(Self {
            _pins: [workouts_pin, captures_pin],
            area,
            captures: first,
            folder,
            folder_used: folder_for(u32::try_from(n).unwrap_or(u32::MAX)),
            clusters,
            table: clusters.saturating_add(ROOT).div_ceil(PER_SECTOR),
            files,
        })
    }

    /// Its length in sectors.
    #[must_use]
    pub fn sectors(&self) -> u32 {
        self.data().saturating_add(self.clusters.saturating_mul(UNIT_SECTORS))
    }

    /// How many files it has.
    #[must_use]
    pub fn files(&self) -> usize {
        self.files.len()
    }

    /// The sector the first cluster starts at.
    fn data(&self) -> u32 {
        self.table.saturating_mul(2).saturating_add(RESERVED)
    }

    /// The cluster unit 0 is.
    fn first_unit(&self) -> u32 {
        self.folder.saturating_add(FIRST_FOLDER)
    }

    /// The file whose run holds `unit`, or else the first after it.
    fn file_from(&self, unit: u32) -> Option<&File> {
        self.files.get(self.files.partition_point(|f| f.start.saturating_add(f.units()) <= unit))
    }

    fn file_at(&self, unit: u32) -> Option<&File> {
        self.file_from(unit).filter(|f| f.start <= unit)
    }

    /// Reads `out` from the volume's sector `at`.
    ///
    /// # Errors
    ///
    /// The card's, [`Error::Length`] past the volume's end, or [`Error::NoSuchRecord`].
    pub async fn read<S: Shared>(
        &self,
        workouts: &S,
        captures: &S,
        at: u32,
        out: &mut [Sector],
    ) -> Result<(), ErrorOf<S>> {
        let n = u32::try_from(out.len()).map_err(|_| Error::Length)?;
        if at.checked_add(n).is_none_or(|end| end > self.sectors()) {
            return Err(Error::Length);
        }
        let mut at = at;
        let mut rest = out;
        while !rest.is_empty() {
            let (here, take) = self.place(at);
            let take = usize::try_from(take).unwrap_or(usize::MAX).clamp(1, rest.len());
            let (now, later) =
                core::mem::take(&mut rest).split_at_mut_checked(take).ok_or(Error::Length)?;
            match here {
                Place::Card(f, sector) => {
                    let (archive, first) = match f.start.checked_sub(self.captures) {
                        Some(_) => (captures, self.captures),
                        None => (workouts, 0),
                    };
                    let mut archive = archive.hold().await?;
                    let start = f.start.saturating_sub(first);
                    if archive.area() != self.area || !archive.is_kept(f.seq, start) {
                        return Err(Error::NoSuchRecord);
                    }
                    let sector = sector.saturating_sub(first.saturating_mul(UNIT_SECTORS));
                    archive.index.read(sector, now).await?;
                }
                Place::Zero => now.fill(Sector::ZERO),
                Place::Made => {
                    for (at, s) in (at..).zip(now.iter_mut()) {
                        *s = Sector::ZERO;
                        self.make(at, s);
                        embassy_futures::yield_now().await;
                    }
                }
            }
            at = at.saturating_add(u32::try_from(take).unwrap_or(u32::MAX));
            rest = later;
        }
        Ok(())
    }

    /// What sector `at` is, and how many from there are the same.
    fn place(&self, at: u32) -> (Place, u32) {
        let units_at =
            self.data().saturating_add(self.folder.saturating_add(1).saturating_mul(UNIT_SECTORS));
        let Some(in_units) = at.checked_sub(units_at) else { return (Place::Made, 1) };
        let (unit, sector) =
            (in_units.wrapping_div(UNIT_SECTORS), in_units.wrapping_rem(UNIT_SECTORS));
        let until = |unit: u32| unit.saturating_mul(UNIT_SECTORS).saturating_sub(in_units);
        match self.file_from(unit) {
            Some(f) if f.start <= unit => {
                let of_unit = unit.saturating_mul(UNIT_SECTORS).saturating_add(sector);
                (Place::Card(*f, of_unit), until(f.start.saturating_add(f.units())))
            }
            Some(f) => (Place::Zero, until(f.start)),
            None => (Place::Zero, u32::MAX),
        }
    }

    fn make(&self, at: u32, out: &mut Sector) {
        if let Some(in_data) = at.checked_sub(self.data()) {
            let (cluster, sector) =
                (in_data.wrapping_div(UNIT_SECTORS), in_data.wrapping_rem(UNIT_SECTORS));
            match cluster.checked_sub(1) {
                None if sector == 0 => Self::root(out),
                None => {}
                Some(c) => self.listing(c.saturating_mul(UNIT_SECTORS).saturating_add(sector), out),
            }
            return;
        }
        if let Some(in_tables) = at.checked_sub(RESERVED) {
            self.links(in_tables.checked_rem(self.table).unwrap_or(0), out);
            return;
        }
        match at {
            0 | 6 => self.boot(out),
            1 | 7 => self.info(out),
            // The boot code's third sector: only its signature.
            2 | 8 => set(out, 510, &[0x55, 0xAA]),
            _ => {}
        }
    }

    fn boot(&self, out: &mut Sector) {
        set(out, 0, &[0xEB, 0x58, 0x90]);
        set(out, 3, b"WRIST-RS");
        set(out, 11, &512u16.to_le_bytes());
        set(out, 13, &[UNIT_SECTORS.to_le_bytes()[0]]);
        set(out, 14, &[RESERVED.to_le_bytes()[0], 0]);
        // Two tables, and the media byte of a disk that is not removable from its drive.
        set(out, 16, &[2]);
        set(out, 21, &[0xF8]);
        set(out, 24, &63u16.to_le_bytes());
        set(out, 26, &255u16.to_le_bytes());
        set(out, 32, &self.sectors().to_le_bytes());
        set(out, 36, &self.table.to_le_bytes());
        set(out, 44, &ROOT.to_le_bytes());
        set(out, 48, &1u16.to_le_bytes());
        set(out, 50, &6u16.to_le_bytes());
        set(out, 64, &[0x80, 0, 0x29]);
        set(out, 67, &crc32(&self.area.0).to_le_bytes());
        set(out, 71, &LABEL_BYTES);
        set(out, 82, b"FAT32   ");
        set(out, 510, &[0x55, 0xAA]);
    }

    fn info(&self, out: &mut Sector) {
        let used = self
            .files
            .iter()
            .fold(self.folder_used.saturating_add(1), |n, f| n.saturating_add(units_of(f.len)));
        set(out, 0, b"RRaA");
        set(out, 484, b"rrAa");
        set(out, 488, &self.clusters.saturating_sub(used).to_le_bytes());
        set(out, 492, &u32::MAX.to_le_bytes());
        set(out, 510, &[0x55, 0xAA]);
    }

    /// A sector of the table.
    fn links(&self, sector: u32, out: &mut Sector) {
        let first = sector.saturating_mul(PER_SECTOR);
        let (words, _) = out.0.as_chunks_mut::<4>();
        if first >= self.first_unit() {
            let unit = first.saturating_sub(self.first_unit());
            if self.file_from(unit).is_none_or(|f| f.start.saturating_sub(unit) >= PER_SECTOR) {
                return;
            }
        }
        for (cluster, word) in (first..).zip(words) {
            *word = self.link(cluster).to_le_bytes();
        }
    }

    fn link(&self, cluster: u32) -> u32 {
        let next = cluster.saturating_add(1);
        if let Some(unit) = cluster.checked_sub(self.first_unit()) {
            return match self.file_at(unit) {
                None => 0,
                Some(f) if f.passes(unit) => 0,
                Some(f) if unit.saturating_add(1) == f.start.saturating_add(f.units()) => END,
                Some(f) if f.passes(unit.saturating_add(1)) => next.saturating_add(1),
                Some(_) => next,
            };
        }
        match cluster {
            0 => 0x0FFF_FFF8,
            1 | ROOT => END,
            c => match c.saturating_sub(FIRST_FOLDER).saturating_add(1) {
                n if n < self.folder_used => next,
                n if n == self.folder_used => END,
                _ => 0,
            },
        }
    }

    fn root(out: &mut Sector) {
        let (entries, _) = out.0.as_chunks_mut::<ENTRY>();
        let [label, folder, ..] = entries else { return };
        *label = entry(LABEL_BYTES, VOLUME, 0, 0, 0);
        *folder = entry(FOLDER, DIRECTORY, 0, FIRST_FOLDER, 0);
    }

    /// A sector of the folder: itself and its parent, then each file.
    fn listing(&self, sector: u32, out: &mut Sector) {
        let (entries, _) = out.0.as_chunks_mut::<ENTRY>();
        let (files, _) = entries.as_chunks_mut::<{ PER_FILE as usize }>();
        let first = sector.saturating_mul(ENTRIES.wrapping_div(PER_FILE));
        for (n, entries) in (first..).zip(files) {
            match n.checked_sub(1) {
                None => {
                    *entries = [
                        entry(*b".          ", DIRECTORY, 0, FIRST_FOLDER, 0),
                        entry(*b"..         ", DIRECTORY, 0, 0, 0),
                        gone(),
                        gone(),
                    ];
                }
                Some(n) => {
                    if let Some(f) = usize::try_from(n).ok().and_then(|n| self.files.get(n)) {
                        *entries = self.entries(f);
                    }
                }
            }
        }
    }

    fn entries(&self, f: &File) -> [[u8; ENTRY]; PER_FILE as usize] {
        let mut short = Text::<11>::default();
        let kind = if f.nonce.is_some() { "FIT" } else { "BIN" };
        let _ = write!(short, "A{:07X}{kind}", f.seq & 0x0FFF_FFFF);
        let short = short.bytes;
        let check = short.iter().fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b));
        let name = name(f);
        let used = name.len.div_ceil(PIECE);
        // The last piece comes first.
        let piece =
            |n: usize| if n > 0 && n <= used { long(&name, n, n == used, check) } else { gone() };
        // A capture's first unit is marks.
        let first = f.start.saturating_add(u32::from(f.nonce.is_none()));
        let units = self.first_unit().saturating_add(first);
        [piece(3), piece(2), piece(1), entry(short, READ_ONLY, f.local(), units, f.len)]
    }
}

/// Sorts what is in the order it was written, which comes round to the part's start at most once:
/// turned to begin there it is in order already, and is sorted in far fewer looks.
fn sort_by_start<T>(files: &mut [T], mut start: impl FnMut(&T) -> u32) {
    let mut last = 0;
    let first = files.iter().position(|f| {
        let before = last;
        last = start(f);
        last < before
    });
    files.rotate_left(first.unwrap_or(0));
    files.sort_unstable_by_key(start);
}

type Name = Text<{ PIECE * NAME_ENTRIES }>;

const _: () = assert!(FitName::LONGEST <= PIECE * NAME_ENTRIES);

fn name(f: &File) -> Name {
    let mut name = Name::default();
    let stamp = Stamp::new(f.start_utc, f.zone_quarters);
    let _ = match f.nonce {
        Some(nonce) => write!(name, "{}", FitName::new(stamp, f.sport.0, f.sport.1, nonce)),
        None => write!(name, "{stamp}-capture-{}.bin", f.seq),
    };
    name
}

enum Place {
    /// This file's, and this sector from the workouts' first unit.
    Card(File, u32),
    /// In no file.
    Zero,
    Made,
}

fn set(out: &mut Sector, at: usize, bytes: &[u8]) {
    if let Some(to) = out.0.get_mut(at..at.saturating_add(bytes.len())) {
        to.copy_from_slice(bytes);
    }
}

fn gone() -> [u8; ENTRY] {
    let mut e = [0; ENTRY];
    if let Some(b) = e.first_mut() {
        *b = DELETED;
    }
    e
}

/// A directory entry, changed at `local`, or with no date for 0.
fn entry(name: [u8; 11], attributes: u8, local: i64, cluster: u32, len: u32) -> [u8; ENTRY] {
    let c = civil_of_seconds(local);
    let two = |hi: u16, mid: u8, mid_at: u32, lo: u8, hi_at: u32| {
        (hi.wrapping_shl(hi_at) | u16::from(mid).wrapping_shl(mid_at) | u16::from(lo)).to_le_bytes()
    };
    let [t0, t1] = two(u16::from(c.hour), c.minute, 5, c.second.wrapping_div(2), 11);
    let [d0, d1] = match c.year.checked_sub(1980) {
        Some(year @ 0..=127) => two(year, c.month, 5, c.day, 9),
        _ => [0; 2],
    };
    let [c0, c1, c2, c3] = cluster.to_le_bytes();
    let mut e = [0; ENTRY];
    let fields = [
        &name[..],
        &[attributes, 0, 0],
        &[t0, t1, d0, d1, d0, d1],
        &[c2, c3],
        &[t0, t1, d0, d1],
        &[c0, c1],
        &len.to_le_bytes(),
    ];
    for (to, from) in e.iter_mut().zip(fields.into_iter().flatten()) {
        *to = *from;
    }
    e
}

/// The `n`th entry of `name`, from 1.
fn long(name: &Name, n: usize, last: bool, check: u8) -> [u8; ENTRY] {
    // Where an entry has its characters, two bytes each.
    const AT: [usize; PIECE] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    let mut e = [0; ENTRY];
    let order = u8::try_from(n).unwrap_or(0) | if last { 0x40 } else { 0 };
    for (at, b) in [(0, order), (11, LONG_NAME), (13, check)] {
        if let Some(to) = e.get_mut(at) {
            *to = b;
        }
    }
    let from = n.saturating_sub(1).saturating_mul(PIECE);
    for (i, at) in (from..).zip(AT) {
        let c: [u8; 2] = match i.cmp(&name.len) {
            core::cmp::Ordering::Less => [name.bytes.get(i).copied().unwrap_or(b'_'), 0],
            core::cmp::Ordering::Equal => [0, 0],
            core::cmp::Ordering::Greater => [0xFF, 0xFF],
        };
        if let Some(to) = e.get_mut(at..at.saturating_add(2)) {
            to.copy_from_slice(&c);
        }
    }
    e
}

struct Text<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Default for Text<N> {
    fn default() -> Self {
        Self { bytes: [b' '; N], len: 0 }
    }
}

impl<const N: usize> core::fmt::Write for Text<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.len.saturating_add(s.len());
        self.bytes.get_mut(self.len..end).ok_or(core::fmt::Error)?.copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_came_round_are_sorted_in_a_few_passes() {
        for wrap in [0, 1, 700, 1023] {
            let mut starts: [u32; 1024] =
                core::array::from_fn(|i| (u32::try_from(i).unwrap() + wrap) % 1024);
            let mut looked = 0;
            sort_by_start(&mut starts, |&s| {
                looked += 1;
                s
            });
            assert!(starts.is_sorted());
            assert!(looked <= 4 * 1024, "{looked}");
        }
        let mut any = [5, 3, 9, 1, 7];
        sort_by_start(&mut any, |&s| s);
        assert_eq!(any, [1, 3, 5, 7, 9]);
    }
}
