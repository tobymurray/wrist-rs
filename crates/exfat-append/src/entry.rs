//! Directory entries: a file's entry set read into an [`Entry`], with its names and checks.

use crate::checksum::add16;
use crate::file::{Extent, File};
use crate::le::{byte, u16_at, u32_at, u64_at};
use crate::upcase::ascii_upcase;
use crate::{Dir, Refusal};

pub(crate) const ENTRY_SIZE: usize = 32;
pub(crate) type Raw = [u8; ENTRY_SIZE];

pub(crate) const END_OF_DIRECTORY: u8 = 0x00;
pub(crate) const BITMAP: u8 = 0x81;
pub(crate) const UPCASE: u8 = 0x82;
pub(crate) const LABEL: u8 = 0x83;
pub(crate) const FILE: u8 = 0x85;
pub(crate) const TEXFAT_PADDING: u8 = 0xA1;
pub(crate) const STREAM: u8 = 0xC0;
pub(crate) const NAME: u8 = 0xC1;

/// `InUse`, the type byte's top bit.
pub(crate) fn in_use(t: u8) -> bool {
    t & 0x80 != 0
}

/// `TypeCategory`, bit 6: a secondary entry.
pub(crate) fn is_secondary(t: u8) -> bool {
    t & 0x40 != 0
}

/// `TypeImportance`, bit 5: a benign entry, which an implementation that does not know it
/// skips.
pub(crate) fn is_benign(t: u8) -> bool {
    t & 0x20 != 0
}

const ATTR_DIRECTORY: u16 = 0x10;
const ALLOCATION_POSSIBLE: u8 = 0x01;
const NO_FAT_CHAIN: u8 = 0x02;
/// The longest name, in UTF-16 code units.
pub(crate) const MAX_NAME: usize = 255;
pub(crate) const NAME_CHARS_PER_ENTRY: u8 = 15;
/// The largest directory the specification allows.
pub(crate) const MAX_DIRECTORY: u64 = 256 << 20;

/// A time an entry records, in local time with its offset from UTC if the writer knew it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timestamp {
    raw: u32,
    ten_ms: u8,
    utc_offset: u8,
}

impl Timestamp {
    /// A timestamp for a new entry, in local time with no offset from UTC recorded: add one
    /// with [`with_utc_offset`](Self::with_utc_offset). `None` unless the year is 1980 to 2107
    /// and the rest a real date and time: the month 1 to 12, the day in that month, the hour
    /// 0 to 23, the minute and second 0 to 59.
    #[must_use]
    pub fn new(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<Self> {
        let years = year.checked_sub(1980).filter(|&y| y < 128)?;
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days = match month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => return None,
        };
        if day == 0 || day > days || hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        let raw = (u32::from(years) << 25)
            | (u32::from(month) << 21)
            | (u32::from(day) << 16)
            | (u32::from(hour) << 11)
            | (u32::from(minute) << 5)
            | u32::from(second >> 1);
        Some(Timestamp { raw, ten_ms: (second & 1).saturating_mul(100), utc_offset: 0 })
    }

    /// The same time with milliseconds past the second, 0 to 999, kept to 10 ms. `None` past
    /// 999.
    #[must_use]
    pub fn with_millisecond(self, millisecond: u16) -> Option<Self> {
        let tens = u8::try_from(millisecond / 10).ok().filter(|_| millisecond < 1000)?;
        Some(Timestamp {
            ten_ms: (self.ten_ms / 100).saturating_mul(100).saturating_add(tens),
            ..self
        })
    }

    /// The same time with its offset from UTC, in minutes: a multiple of 15 from -16 hours
    /// to +15:45, as exFAT stores it. `None` otherwise.
    #[must_use]
    pub fn with_utc_offset(self, minutes: i16) -> Option<Self> {
        if minutes % 15 != 0 {
            return None;
        }
        let quarters = i8::try_from(minutes / 15).ok().filter(|q| (-64..64).contains(q))?;
        Some(Timestamp { utc_offset: quarters.cast_unsigned() | 0x80, ..self })
    }

    /// The year, 1980 to 2107.
    #[must_use]
    pub fn year(&self) -> u16 {
        // Seven bits, so the sum stays below 2108.
        1980u16.saturating_add(u16::try_from(self.raw >> 25).unwrap_or(0))
    }

    /// The month, 1 to 12 in a well-formed timestamp; the crate does not check it.
    #[must_use]
    pub fn month(&self) -> u8 {
        self.field(21, 0x0F)
    }

    /// The day of the month, 1 to 31 in a well-formed timestamp.
    #[must_use]
    pub fn day(&self) -> u8 {
        self.field(16, 0x1F)
    }

    /// The hour, 0 to 23 in a well-formed timestamp.
    #[must_use]
    pub fn hour(&self) -> u8 {
        self.field(11, 0x1F)
    }

    /// The minute, 0 to 59 in a well-formed timestamp.
    #[must_use]
    pub fn minute(&self) -> u8 {
        self.field(5, 0x3F)
    }

    /// The second, 0 to 59 in a well-formed timestamp: the two-second count, plus the second
    /// the 10-millisecond increment adds, if any.
    #[must_use]
    pub fn second(&self) -> u8 {
        self.field(0, 0x1F).saturating_mul(2).saturating_add(u8::from(self.ten_ms >= 100))
    }

    /// Milliseconds past [`second`](Self::second), from the 10-millisecond increment.
    #[must_use]
    pub fn millisecond(&self) -> u16 {
        u16::from(self.ten_ms % 100).saturating_mul(10)
    }

    /// The offset from UTC in minutes, if the writer recorded one.
    #[must_use]
    pub fn utc_offset_minutes(&self) -> Option<i16> {
        // The low seven bits count 15 minutes, signed; the top bit says they are valid.
        (self.utc_offset & 0x80 != 0).then(|| {
            let quarters = i16::from((self.utc_offset << 1).cast_signed() >> 1);
            quarters.saturating_mul(15)
        })
    }

    /// The 32-bit timestamp as the entry stores it, the 10-millisecond increment and the UTC
    /// offset byte.
    #[must_use]
    pub fn raw(&self) -> (u32, u8, u8) {
        (self.raw, self.ten_ms, self.utc_offset)
    }

    fn field(self, shift: u32, mask: u32) -> u8 {
        u8::try_from(self.raw.checked_shr(shift).unwrap_or(0) & mask).unwrap_or(0)
    }
}

/// A file or directory, from its entry set: the file entry, its stream extension and its
/// name. Every check on the set passed before an `Entry` is made.
#[derive(Clone, PartialEq, Eq)]
pub struct Entry {
    pub(crate) name: [u16; MAX_NAME],
    pub(crate) name_len: u8,
    /// `NameHash` as stored.
    pub(crate) name_hash: u16,
    pub(crate) attributes: u16,
    pub(crate) extent: Extent,
    pub(crate) created: Timestamp,
    pub(crate) modified: Timestamp,
    pub(crate) accessed: Timestamp,
}

impl core::fmt::Debug for Entry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Entry")
            .field(
                "name",
                &core::char::decode_utf16(self.name().iter().copied())
                    .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect::<NameDisplay>(),
            )
            .field("attributes", &self.attributes)
            .field("extent", &self.extent)
            .finish_non_exhaustive()
    }
}

/// A name for `Debug`, without allocating: the first 64 characters.
struct NameDisplay([char; 64], usize);

impl FromIterator<char> for NameDisplay {
    fn from_iter<I: IntoIterator<Item = char>>(iter: I) -> Self {
        let mut d = NameDisplay(['\0'; 64], 0);
        for (slot, c) in d.0.iter_mut().zip(iter) {
            *slot = c;
            d.1 = d.1.saturating_add(1);
        }
        d
    }
}

impl core::fmt::Debug for NameDisplay {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        use core::fmt::Write;
        f.write_char('"')?;
        for &c in self.0.iter().take(self.1) {
            f.write_char(c)?;
        }
        f.write_char('"')
    }
}

impl Entry {
    /// The name in UTF-16, as stored.
    #[must_use]
    pub fn name(&self) -> &[u16] {
        self.name.get(..usize::from(self.name_len)).unwrap_or(&[])
    }

    /// Whether the name is `name`, ignoring ASCII case, as exFAT compares names. A name with
    /// characters outside ASCII matches no `name`.
    #[must_use]
    pub fn name_is(&self, name: &[u8]) -> bool {
        self.name().len() == name.len()
            && self
                .name()
                .iter()
                .zip(name)
                .all(|(&c, &n)| c < 0x80 && ascii_upcase(c) == ascii_upcase(n.into()))
    }

    /// Whether the name may be `name`, an ASCII name, compared as exFAT compares names: it
    /// is, ignoring ASCII case; or it has characters outside ASCII, which the crate cannot
    /// up-case, and the same length and `NameHash` as `name`.
    pub(crate) fn may_be(&self, name: &[u8]) -> bool {
        let n = self.name();
        self.name_is(name)
            || (n.len() == name.len()
                && n.iter().any(|&c| c >= 0x80)
                && self.name_hash == name_hash(name.iter().map(|&b| u16::from(b))))
    }

    /// Writes the name into `out` as ASCII and returns it, or `None` if the name has other
    /// characters or `out` is too short.
    #[must_use]
    pub fn ascii_name<'a>(&self, out: &'a mut [u8]) -> Option<&'a str> {
        let out = out.get_mut(..self.name().len())?;
        for (o, &c) in out.iter_mut().zip(self.name()) {
            *o = u8::try_from(c).ok().filter(u8::is_ascii)?;
        }
        core::str::from_utf8(out).ok()
    }

    /// `FileAttributes`: read-only 0x01, hidden 0x02, system 0x04, directory 0x10, archive
    /// 0x20.
    #[must_use]
    pub fn attributes(&self) -> u16 {
        self.attributes
    }

    /// Whether it is a directory.
    #[must_use]
    pub fn is_dir(&self) -> bool {
        self.attributes & ATTR_DIRECTORY != 0
    }

    /// `ValidDataLength`: the bytes a read returns.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.extent.valid_len
    }

    /// Whether it holds no valid data.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.extent.valid_len == 0
    }

    /// `DataLength`: the bytes allocated to it, at least [`len`](Self::len).
    #[must_use]
    pub fn data_len(&self) -> u64 {
        self.extent.data_len
    }

    /// `FirstCluster`, or 0 if it has no clusters.
    #[must_use]
    pub fn first_cluster(&self) -> u32 {
        self.extent.first_cluster
    }

    /// `NoFatChain`: its clusters are one run from [`first_cluster`](Self::first_cluster),
    /// and the FAT does not describe them.
    #[must_use]
    pub fn is_contiguous(&self) -> bool {
        self.extent.contiguous
    }

    /// When it was created.
    #[must_use]
    pub fn created(&self) -> Timestamp {
        self.created
    }

    /// When it was last modified.
    #[must_use]
    pub fn modified(&self) -> Timestamp {
        self.modified
    }

    /// When it was last accessed.
    #[must_use]
    pub fn accessed(&self) -> Timestamp {
        self.accessed
    }

    /// The directory, to list or search, or `None` if it is a file.
    #[must_use]
    pub fn dir(&self) -> Option<Dir> {
        self.is_dir().then(|| Dir::sized(self.extent))
    }

    /// The file, to read, or `None` if it is a directory.
    #[must_use]
    pub fn file(&self) -> Option<File> {
        (!self.is_dir()).then(|| File::new(self.extent))
    }
}

/// What the volume's geometry says about clusters, for checking an extent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Heap {
    pub cluster_count: u32,
    /// log2 of the cluster's size in bytes.
    pub cluster_bytes_shift: u32,
}

impl Heap {
    pub(crate) fn cluster_bytes(self) -> u64 {
        1u64.checked_shl(self.cluster_bytes_shift).unwrap_or(u64::MAX)
    }

    pub(crate) fn contains(self, cluster: u32) -> bool {
        cluster >= 2 && u64::from(cluster) <= u64::from(self.cluster_count).saturating_add(1)
    }

    /// The clusters `bytes` take, rounded up. A shift, not a division: clusters are a power of
    /// two, and a 64-bit division costs the target a library routine.
    pub(crate) fn clusters_for(self, bytes: u64) -> u64 {
        let whole = bytes.checked_shr(self.cluster_bytes_shift).unwrap_or(0);
        whole.saturating_add(u64::from(!self.is_whole(bytes)))
    }

    /// Whether `bytes` is whole clusters.
    pub(crate) fn is_whole(self, bytes: u64) -> bool {
        bytes & self.cluster_bytes().wrapping_sub(1) == 0
    }

    /// Whether `bytes` from `first` fit in the heap: as a run if `contiguous`, else as a chain
    /// no longer than the heap.
    pub(crate) fn fits(self, first: u32, bytes: u64, contiguous: bool) -> bool {
        let clusters = self.clusters_for(bytes);
        if !self.contains(first) || clusters > u64::from(self.cluster_count) {
            return false;
        }
        !contiguous
            || u64::from(first).saturating_add(clusters)
                <= u64::from(self.cluster_count).saturating_add(2)
    }
}

/// Builds a file entry set, a secondary at a time, checking as it goes; [`Builder::finish`]
/// checks the whole.
pub(crate) struct Builder {
    secondaries: u8,
    seen: u8,
    stored_checksum: u16,
    checksum: u16,
    attributes: u16,
    times: [Timestamp; 3],
    flags: u8,
    name_len: u8,
    name_hash: u16,
    name: [u16; MAX_NAME],
    names_seen: u8,
    valid_len: u64,
    data_len: u64,
    first_cluster: u32,
}

fn name_entries(name_len: u8) -> u8 {
    name_len.div_ceil(NAME_CHARS_PER_ENTRY)
}

impl Builder {
    /// Starts from a file entry (type 0x85).
    pub(crate) fn new(primary: &Raw) -> Result<Self, Refusal> {
        let secondaries = byte(primary, 1);
        if !(2..=18).contains(&secondaries) {
            return Err(Refusal::SecondaryCount(secondaries));
        }
        // The last access has no 10-millisecond increment.
        let time = |at: usize, ten_ms: Option<usize>, offset: usize| Timestamp {
            raw: u32_at(primary, at),
            ten_ms: ten_ms.map_or(0, |t| byte(primary, t)),
            utc_offset: byte(primary, offset),
        };
        Ok(Builder {
            secondaries,
            seen: 0,
            stored_checksum: u16_at(primary, 2),
            checksum: checksum_entry(0, primary, true),
            attributes: u16_at(primary, 4),
            times: [time(8, Some(20), 22), time(12, Some(21), 23), time(16, None, 24)],
            flags: 0,
            name_len: 0,
            name_hash: 0,
            name: [0; MAX_NAME],
            names_seen: 0,
            valid_len: 0,
            data_len: 0,
            first_cluster: 0,
        })
    }

    /// Whether every secondary the file entry counts has been added.
    pub(crate) fn complete(&self) -> bool {
        self.seen == self.secondaries
    }

    /// Adds the next secondary entry: the stream extension first, then the name's entries,
    /// then any benign secondaries.
    pub(crate) fn add(&mut self, raw: &Raw) -> Result<(), Refusal> {
        let t = byte(raw, 0);
        if !in_use(t) || !is_secondary(t) {
            return Err(Refusal::TruncatedSet);
        }
        let first = self.seen == 0;
        self.seen = self.seen.saturating_add(1);
        self.checksum = checksum_entry(self.checksum, raw, false);
        if first {
            if t != STREAM {
                return Err(Refusal::NoStreamExtension);
            }
            self.flags = byte(raw, 1);
            self.name_len = byte(raw, 3);
            self.name_hash = u16_at(raw, 4);
            self.valid_len = u64_at(raw, 8);
            self.first_cluster = u32_at(raw, 20);
            self.data_len = u64_at(raw, 24);
            if self.name_len == 0 {
                return Err(Refusal::NameLength);
            }
            if name_entries(self.name_len) > self.secondaries.saturating_sub(1) {
                return Err(Refusal::NameEntries);
            }
            return Ok(());
        }
        let names_wanted = name_entries(self.name_len);
        if self.names_seen < names_wanted {
            if t != NAME {
                return Err(Refusal::NameEntries);
            }
            let at = usize::from(self.names_seen).saturating_mul(NAME_CHARS_PER_ENTRY.into());
            let chars = (0..usize::from(NAME_CHARS_PER_ENTRY))
                .map(|i| u16_at(raw, i.saturating_mul(2).saturating_add(2)));
            for (slot, c) in self.name.iter_mut().skip(at).zip(chars) {
                *slot = c;
            }
            self.names_seen = self.names_seen.saturating_add(1);
            return Ok(());
        }
        if t == NAME {
            return Err(Refusal::NameEntries);
        }
        if !is_benign(t) {
            return Err(Refusal::UnknownCriticalSecondary(t));
        }
        Ok(())
    }

    /// Checks the set as a whole and makes the entry.
    pub(crate) fn finish(self, heap: Heap) -> Result<Entry, Refusal> {
        if self.checksum != self.stored_checksum {
            return Err(Refusal::SetChecksum);
        }
        let name = self.name.get(..usize::from(self.name_len)).unwrap_or(&[]);
        if name.iter().any(|&c| !name_char_allowed(c)) {
            return Err(Refusal::NameCharacter);
        }
        if name.iter().all(|&c| c < 0x80) && name_hash(name.iter().copied()) != self.name_hash {
            return Err(Refusal::NameHash);
        }
        if self.valid_len > self.data_len {
            return Err(Refusal::ValidDataLength);
        }
        let contiguous = self.flags & NO_FAT_CHAIN != 0;
        if self.data_len > 0
            && (self.flags & ALLOCATION_POSSIBLE == 0
                || !heap.fits(self.first_cluster, self.data_len, contiguous))
        {
            return Err(Refusal::FileCluster);
        }
        let is_dir = self.attributes & ATTR_DIRECTORY != 0;
        if is_dir
            && (self.data_len == 0
                || !heap.is_whole(self.data_len)
                || self.data_len > MAX_DIRECTORY
                || self.valid_len != self.data_len)
        {
            return Err(Refusal::DirectoryLength);
        }
        let first_cluster = if self.data_len == 0 { 0 } else { self.first_cluster };
        Ok(Entry {
            name: self.name,
            name_len: self.name_len,
            name_hash: self.name_hash,
            attributes: self.attributes,
            extent: Extent {
                first_cluster,
                data_len: self.data_len,
                valid_len: self.valid_len,
                contiguous,
            },
            created: self.times[0],
            modified: self.times[1],
            accessed: self.times[2],
        })
    }
}

/// Adds an entry to a set's checksum; the set's first entry leaves out its own checksum.
pub(crate) fn checksum_entry(mut sum: u16, raw: &Raw, primary: bool) -> u16 {
    for (i, &b) in raw.iter().enumerate() {
        if !(primary && (i == 2 || i == 3)) {
            sum = add16(sum, b);
        }
    }
    sum
}

/// The hash of an ASCII name: each character up-cased, low byte then high byte.
pub(crate) fn name_hash(name: impl Iterator<Item = u16>) -> u16 {
    name.fold(0, |h, c| {
        let [lo, hi] = ascii_upcase(c).to_le_bytes();
        add16(add16(h, lo), hi)
    })
}

/// Whether exFAT allows a character in a name.
pub(crate) fn name_char_allowed(c: u16) -> bool {
    c >= 0x20 && !matches!(c, 0x22 | 0x2A | 0x2F | 0x3A | 0x3C | 0x3E | 0x3F | 0x5C | 0x7C)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::vec::Vec;

    pub(crate) const HEAP: Heap = Heap { cluster_count: 1000, cluster_bytes_shift: 12 };

    #[test]
    fn a_timestamp_is_built_from_its_parts() {
        let t = Timestamp::new(2024, 2, 29, 23, 59, 59).unwrap();
        assert_eq!(
            (t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second()),
            (2024, 2, 29, 23, 59, 59)
        );
        assert_eq!(
            t.raw(),
            ((44 << 25) | (2 << 21) | (29 << 16) | (23 << 11) | (59 << 5) | 0x1D, 100, 0)
        );
        assert_eq!(t.millisecond(), 0);
        assert_eq!(t.utc_offset_minutes(), None);
        // The 10-millisecond field keeps the odd second and adds the milliseconds.
        let m = t.with_millisecond(999).unwrap();
        assert_eq!((m.raw().1, m.second(), m.millisecond()), (199, 59, 990));
        assert_eq!(
            Timestamp::new(2024, 2, 29, 0, 0, 58).unwrap().with_millisecond(10).unwrap().raw().1,
            1
        );
        assert_eq!(t.with_millisecond(1000), None);
        assert_eq!(t.with_millisecond(65535), None);
        // Offsets in quarter hours, the top bit marking one as valid.
        assert_eq!(t.with_utc_offset(-300).unwrap().raw().2, 0x80 | 0x6C);
        assert_eq!(t.with_utc_offset(60).unwrap().raw().2, 0x84);
        assert_eq!(t.with_utc_offset(0).unwrap().raw().2, 0x80);
        assert_eq!(t.with_utc_offset(0).unwrap().utc_offset_minutes(), Some(0));
        assert_eq!(t.with_utc_offset(945).unwrap().utc_offset_minutes(), Some(945));
        assert_eq!(t.with_utc_offset(-960).unwrap().utc_offset_minutes(), Some(-960));
        for bad in [960, -975, 10, -1] {
            assert_eq!(t.with_utc_offset(bad), None, "{bad}");
        }
        for (y, mo, d) in [
            (2023, 2, 29),
            (2100, 2, 29),
            (2024, 4, 31),
            (2024, 13, 1),
            (2024, 1, 0),
            (1979, 12, 31),
            (2108, 1, 1),
        ] {
            assert_eq!(Timestamp::new(y, mo, d, 0, 0, 0), None, "{y}-{mo}-{d}");
        }
        assert!(Timestamp::new(2000, 2, 29, 0, 0, 0).is_some());
        assert!(Timestamp::new(2107, 12, 31, 0, 0, 0).is_some());
        for (h, mi, s) in [(24, 0, 0), (0, 60, 0), (0, 0, 60)] {
            assert_eq!(Timestamp::new(2024, 1, 1, h, mi, s), None);
        }
    }

    /// A file entry set as FatFs writes one, its checksum and hash filled in.
    pub(crate) fn set(
        name: &str,
        attributes: u16,
        flags: u8,
        first: u32,
        valid: u64,
        data: u64,
    ) -> Vec<Raw> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let names = units.len().div_ceil(15);
        let mut file = [0u8; 32];
        file[0] = FILE;
        file[1] = u8::try_from(1 + names).unwrap();
        file[4..6].copy_from_slice(&attributes.to_le_bytes());
        file[8..12].copy_from_slice(&0x5B8C_6A21u32.to_le_bytes());
        file[12..16].copy_from_slice(&0x5B8C_6A21u32.to_le_bytes());
        file[20] = 150;
        file[22] = 0x80 | 0x7C; // UTC-1:00
        let mut stream = [0u8; 32];
        stream[0] = STREAM;
        stream[1] = flags;
        stream[3] = u8::try_from(units.len()).unwrap();
        stream[4..6].copy_from_slice(&name_hash(units.iter().copied()).to_le_bytes());
        stream[8..16].copy_from_slice(&valid.to_le_bytes());
        stream[20..24].copy_from_slice(&first.to_le_bytes());
        stream[24..32].copy_from_slice(&data.to_le_bytes());
        let mut out = std::vec![file, stream];
        for chunk in units.chunks(15) {
            let mut n = [0u8; 32];
            n[0] = NAME;
            for (i, c) in chunk.iter().enumerate() {
                n[2 + 2 * i..4 + 2 * i].copy_from_slice(&c.to_le_bytes());
            }
            out.push(n);
        }
        fix(&mut out);
        out
    }

    /// Recomputes a set's checksum after a test changes it.
    pub(crate) fn fix(set: &mut [Raw]) {
        let mut sum = checksum_entry(0, &set[0], true);
        for e in &set[1..] {
            sum = checksum_entry(sum, e, false);
        }
        set[0][2..4].copy_from_slice(&sum.to_le_bytes());
    }

    pub(crate) fn build(set: &[Raw]) -> Result<Entry, Refusal> {
        let mut b = Builder::new(&set[0])?;
        for e in &set[1..] {
            b.add(e)?;
        }
        assert!(b.complete());
        b.finish(HEAP)
    }

    #[test]
    fn a_good_set_reads_back() {
        let e = build(&set("2026-12-01-09-30-00.fit", 0x20, 3, 10, 5000, 8192)).unwrap();
        assert!(e.name_is(b"2026-12-01-09-30-00.FIT"));
        assert!(!e.name_is(b"2026-12-01-09-30-00.fi"));
        assert_eq!(e.ascii_name(&mut [0; 64]), Some("2026-12-01-09-30-00.fit"));
        assert_eq!(e.ascii_name(&mut [0; 4]), None);
        assert_eq!((e.len(), e.data_len(), e.first_cluster()), (5000, 8192, 10));
        assert!(e.is_contiguous() && !e.is_dir() && !e.is_empty());
        let t = e.created();
        assert_eq!((t.year(), t.month(), t.day()), (2025, 12, 12));
        assert_eq!((t.hour(), t.minute(), t.second(), t.millisecond()), (13, 17, 3, 500));
        assert_eq!(t.utc_offset_minutes(), Some(-60));
        assert_eq!(e.modified().utc_offset_minutes(), None);
        assert_eq!(e.accessed().raw(), (0, 0, 0));
    }

    #[test]
    fn entry_types_by_their_bits() {
        for t in [FILE, BITMAP, UPCASE, LABEL] {
            assert!(in_use(t) && !is_secondary(t) && !is_benign(t), "{t:#x}");
        }
        assert!(in_use(STREAM) && is_secondary(STREAM) && !is_benign(STREAM));
        assert!(in_use(NAME) && is_secondary(NAME) && !is_benign(NAME));
        assert!(
            in_use(TEXFAT_PADDING) && !is_secondary(TEXFAT_PADDING) && is_benign(TEXFAT_PADDING)
        );
        // A volume GUID is benign primary; a vendor extension benign secondary.
        assert!(!is_secondary(0xA0) && is_benign(0xA0));
        assert!(is_secondary(0xE0) && is_benign(0xE0));
        // A deleted file entry.
        assert!(!in_use(0x05));
    }

    #[test]
    fn utc_offsets_are_signed_quarter_hours() {
        let t = |o| Timestamp { raw: 0, ten_ms: 0, utc_offset: o };
        assert_eq!(t(0x80).utc_offset_minutes(), Some(0));
        assert_eq!(t(0x80 | 0x3F).utc_offset_minutes(), Some(63 * 15));
        assert_eq!(t(0x80 | 0x40).utc_offset_minutes(), Some(-64 * 15));
        assert_eq!(t(0xFF).utc_offset_minutes(), Some(-15));
        assert_eq!(t(0x7F).utc_offset_minutes(), None);
    }

    #[test]
    fn a_name_of_exactly_fifteen_and_of_255_characters() {
        let n15 = "a".repeat(15);
        assert_eq!(set(&n15, 0, 1, 2, 1, 1).len(), 3);
        assert!(build(&set(&n15, 0, 1, 2, 1, 1)).unwrap().name_is(n15.as_bytes()));
        let n255 = "b".repeat(255);
        let s = set(&n255, 0, 1, 2, 1, 1);
        assert_eq!(s.len(), 19);
        assert!(build(&s).unwrap().name_is(n255.as_bytes()));
    }

    #[test]
    fn a_non_ascii_name_reads_but_matches_no_ascii_name() {
        let e = build(&set("café", 0, 1, 2, 1, 1)).unwrap();
        assert_eq!(e.name(), &[0x63, 0x61, 0x66, 0xE9]);
        assert!(!e.name_is(b"cafe"));
        assert_eq!(e.ascii_name(&mut [0; 8]), None);
        // The first character past ASCII, even given as the same byte.
        let e = build(&set("a\u{80}", 0, 1, 2, 1, 1)).unwrap();
        assert!(!e.name_is(&[b'a', 0x80]));
    }

    #[test]
    fn a_non_ascii_names_hash_is_not_checked() {
        for name in ["café", "a\u{80}"] {
            let mut s = set(name, 0, 1, 2, 1, 1);
            s[1][4] ^= 1;
            fix(&mut s);
            assert!(build(&s).is_ok(), "{name}");
        }
    }

    #[test]
    fn an_empty_file_has_no_cluster() {
        let e = build(&set("empty", 0, 1, 77, 0, 0)).unwrap();
        assert_eq!(e.first_cluster(), 0);
        assert!(e.is_empty());
        assert!(build(&set("empty", 0, 0, 0, 0, 0)).is_ok());
    }

    #[test]
    fn refuses_each_malformed_set() {
        type Spoil = fn(&mut Vec<Raw>);
        let cases: &[(Spoil, Refusal)] = &[
            (|s| s[0][2] ^= 1, Refusal::SetChecksum),
            (|s| s[2][31] ^= 1, Refusal::SetChecksum),
            (
                |s| {
                    s[1][4] ^= 1;
                    fix(s);
                },
                Refusal::NameHash,
            ),
            (
                |s| {
                    s[2][2] = b'/';
                    fix(s);
                },
                Refusal::NameCharacter,
            ),
            (
                |s| {
                    s[2][2] = 0x1F;
                    fix(s);
                },
                Refusal::NameCharacter,
            ),
            (
                |s| {
                    s[1][8] = 0xFF;
                    s[1][9] = 0xFF;
                    fix(s);
                },
                Refusal::ValidDataLength,
            ),
            (
                |s| {
                    s[1][1] = 2;
                    fix(s);
                },
                Refusal::FileCluster,
            ),
            (
                |s| {
                    s[1][20..24].copy_from_slice(&1u32.to_le_bytes());
                    fix(s);
                },
                Refusal::FileCluster,
            ),
            (
                |s| {
                    s[1][20..24].copy_from_slice(&1002u32.to_le_bytes());
                    fix(s);
                },
                Refusal::FileCluster,
            ),
            // A run from cluster 1000 of three clusters ends past cluster 1001.
            (
                |s| {
                    s[1][20..24].copy_from_slice(&1000u32.to_le_bytes());
                    fix(s);
                },
                Refusal::FileCluster,
            ),
            (
                |s| {
                    s[1][3] = 0;
                    fix(s);
                },
                Refusal::NameLength,
            ),
            (
                |s| {
                    s[1][3] = 16;
                    fix(s);
                },
                Refusal::NameEntries,
            ),
        ];
        for (i, (spoil, why)) in cases.iter().enumerate() {
            let mut s = set("abc.fit", 0x20, 3, 2, 9000, 9000);
            spoil(&mut s);
            assert_eq!(build(&s), Err(*why), "case {i}");
        }
        // A chained file's clusters need only fit the heap, not run from the first.
        let mut s = set("abc.fit", 0x20, 1, 1000, 9000, 9000);
        fix(&mut s);
        assert!(build(&s).is_ok());
        let s = set("abc.fit", 0x20, 1, 1000, 4_096_001, 4_096_001);
        assert_eq!(build(&s), Err(Refusal::FileCluster));
    }

    #[test]
    fn refuses_out_of_place_secondaries() {
        assert_eq!(Builder::new(&set("a", 0, 1, 2, 1, 1)[0]).map(|_| ()), Ok(()));
        for count in [0u8, 1, 19, 255] {
            let mut s = set("a", 0, 1, 2, 1, 1);
            s[0][1] = count;
            assert_eq!(Builder::new(&s[0]).map(|_| ()), Err(Refusal::SecondaryCount(count)));
        }
        let s = set("abc", 0, 1, 2, 1, 1);
        // A name entry first.
        let mut b = Builder::new(&s[0]).unwrap();
        assert_eq!(b.add(&s[2]), Err(Refusal::NoStreamExtension));
        // An unused entry, and a primary, inside the set.
        for t in [0x00, 0x41, 0x85, 0xA0] {
            let mut b = Builder::new(&s[0]).unwrap();
            let mut e = s[1];
            e[0] = t;
            assert_eq!(b.add(&e), Err(Refusal::TruncatedSet), "{t:#x}");
        }
        // A stream extension where the name belongs.
        let mut b = Builder::new(&s[0]).unwrap();
        b.add(&s[1]).unwrap();
        assert_eq!(b.add(&s[1]), Err(Refusal::NameEntries));
        // One name entry too many, a benign secondary after the name, an unknown critical one.
        let mut s = set("abc", 0, 1, 2, 1, 1);
        s[0][1] = 3;
        let mut b = Builder::new(&s[0]).unwrap();
        b.add(&s[1]).unwrap();
        b.add(&s[2]).unwrap();
        assert_eq!(b.add(&s[2]), Err(Refusal::NameEntries));
        let mut benign = [0u8; 32];
        benign[0] = 0xE0;
        let mut b = Builder::new(&s[0]).unwrap();
        b.add(&s[1]).unwrap();
        b.add(&s[2]).unwrap();
        assert_eq!(b.add(&benign), Ok(()));
        assert!(b.complete());
        let mut critical = [0u8; 32];
        critical[0] = 0xC2;
        let mut b = Builder::new(&s[0]).unwrap();
        b.add(&s[1]).unwrap();
        b.add(&s[2]).unwrap();
        assert_eq!(b.add(&critical), Err(Refusal::UnknownCriticalSecondary(0xC2)));
        // Two name entries' worth of name in a set with room for one.
        let mut s = set("abc", 0, 1, 2, 1, 1);
        s[1][3] = 16;
        let mut b = Builder::new(&s[0]).unwrap();
        assert_eq!(b.add(&s[1]), Err(Refusal::NameEntries));
    }

    #[test]
    fn a_benign_secondary_counts_in_the_checksum() {
        let mut s = set("abc", 0, 1, 2, 1, 1);
        let mut benign = [0u8; 32];
        benign[0] = 0xE0;
        benign[5] = 7;
        s.push(benign);
        s[0][1] = 3;
        fix(&mut s);
        assert!(build(&s).is_ok());
        s[3][5] = 8;
        assert_eq!(build(&s), Err(Refusal::SetChecksum));
    }

    #[test]
    fn refuses_each_malformed_directory() {
        for (valid, data) in [(0, 0), (4095, 4096), (4096, 4097), (4097, 4097), (8192, 4096)] {
            let s = set("d", 0x10, 3, 2, valid, data);
            let why =
                if valid > data { Refusal::ValidDataLength } else { Refusal::DirectoryLength };
            assert_eq!(build(&s), Err(why), "{valid} {data}");
        }
        assert!(build(&set("d", 0x10, 3, 2, 4096, 4096)).unwrap().is_dir());
        let big = HEAP_BIG;
        let s = set("d", 0x10, 1, 2, MAX_DIRECTORY + 4096, MAX_DIRECTORY + 4096);
        let mut b = Builder::new(&s[0]).unwrap();
        s[1..].iter().for_each(|e| b.add(e).unwrap());
        assert_eq!(b.finish(big), Err(Refusal::DirectoryLength));
        let s = set("d", 0x10, 1, 2, MAX_DIRECTORY, MAX_DIRECTORY);
        let mut b = Builder::new(&s[0]).unwrap();
        s[1..].iter().for_each(|e| b.add(e).unwrap());
        assert!(b.finish(big).is_ok());
    }

    const HEAP_BIG: Heap = Heap { cluster_count: 100_000, cluster_bytes_shift: 12 };

    #[test]
    fn dir_and_file_are_each_refused_for_the_other() {
        let d = build(&set("d", 0x10, 3, 2, 4096, 4096)).unwrap();
        assert!(d.dir().is_some() && d.file().is_none());
        let f = build(&set("f", 0x20, 3, 2, 1, 1)).unwrap();
        assert!(f.file().is_some() && f.dir().is_none());
    }

    #[test]
    fn the_names_rules() {
        for c in [
            0u16,
            0x1F,
            u16::from(b'"'),
            u16::from(b'*'),
            u16::from(b'/'),
            u16::from(b':'),
            u16::from(b'<'),
            u16::from(b'>'),
            u16::from(b'?'),
            u16::from(b'\\'),
            u16::from(b'|'),
        ] {
            assert!(!name_char_allowed(c), "{c:#x}");
        }
        for c in [0x20u16, u16::from(b'.'), u16::from(b'-'), 0x7F, 0xE9, 0xFFFF] {
            assert!(name_char_allowed(c), "{c:#x}");
        }
        // The hash up-cases: these agree.
        assert_eq!(name_hash("abc".encode_utf16()), name_hash("ABC".encode_utf16()));
        assert_ne!(name_hash("abc".encode_utf16()), name_hash("abd".encode_utf16()));
    }

    #[test]
    fn debug_shows_the_name() {
        let e = build(&set("abc.fit", 0x20, 3, 2, 1, 1)).unwrap();
        let s = std::format!("{e:?}");
        assert!(s.contains("\"abc.fit\""), "{s}");
    }

    #[test]
    fn heap_bounds() {
        assert!(
            !HEAP.contains(1) && HEAP.contains(2) && HEAP.contains(1001) && !HEAP.contains(1002)
        );
        assert!(HEAP.fits(1001, 4096, true));
        assert!(!HEAP.fits(1001, 4097, true));
        assert!(HEAP.fits(1001, 4097, false));
        assert!(HEAP.fits(2, 4_096_000, true));
        assert!(!HEAP.fits(2, 4_096_001, false));
    }
}
