//! What the archive writes in a sector, all of it little-endian: a magic, the kind, the format's
//! version, the area's id, the record's number, the kind's own fields, and a CRC-32 at the end.

use wrist_flash::plan::crc32;

use crate::card::{Sector, SECTOR};
use crate::shape::Shape;

const MAGIC: [u8; 4] = *b"WRAR";
pub(crate) const VERSION: u8 = 2;
const CRC_AT: usize = SECTOR - 4;

/// An area's own number, new with each claim, so that nothing an earlier one left is taken for
/// this one's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AreaId(pub [u8; 16]);

/// The activity a record holds, as the watch's log names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// Its number in the log.
    pub id: u32,
    /// Its start, Unix seconds.
    pub start_utc: u32,
    /// The local zone at the start in quarter hours, if known.
    pub zone_quarters: Option<i8>,
    /// FIT's `sport`.
    pub sport: u8,
    /// FIT's `sub_sport`.
    pub sub_sport: u8,
    /// What its samples hold, as the log's header has it.
    pub channels: u16,
}

/// What a list says of an activity without reading its data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Seconds from the start to the end.
    pub duration: u32,
    pub laps: u32,
    /// Average and maximum.
    pub heart_rate: Option<(u8, u8)>,
}

/// A record's data: the FIT file from its first unit, then the log's own quad-words from the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Commit {
    pub fit_len: u32,
    pub fit_crc: u32,
    pub raw_len: u32,
    pub raw_crc: u32,
    pub facts: Facts,
}

/// Units `start` to `start + units` of the data, never past its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub start: u32,
    pub units: u32,
}

impl Run {
    pub(crate) fn end(self) -> u32 {
        self.start.saturating_add(self.units)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Intent {
    pub run: Run,
    /// The oldest record left once this one's run is taken.
    pub tail: u32,
    pub identity: Identity,
}

/// With the CRC of the intent it completes, and that one's run and tail, should the card lose it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Committed {
    pub intent: u32,
    pub run: Run,
    pub tail: u32,
    pub commit: Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    Superblock {
        /// The area's first sector on the card.
        place: u32,
        sectors: u32,
        slots: u32,
    },
    Intent(Intent),
    Commit(Committed),
    Exported,
}

impl Entry {
    const fn kind(&self) -> u8 {
        match self {
            Self::Superblock { .. } => 1,
            Self::Intent(_) => 2,
            Self::Commit(_) => 3,
            Self::Exported => 4,
        }
    }
}

/// What a sector reads as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Read {
    Ours {
        area: AreaId,
        seq: u32,
        entry: Entry,
    },
    /// Whole, and another version's.
    Version(u8),
    /// Blank, or whole and none of this crate's.
    Other,
    /// Neither: its CRC does not hold.
    Spoiled,
}

struct Put<'a> {
    rest: &'a mut [u8],
}

impl Put<'_> {
    fn bytes(&mut self, bytes: &[u8]) {
        if let Some((head, rest)) =
            core::mem::take(&mut self.rest).split_at_mut_checked(bytes.len())
        {
            head.copy_from_slice(bytes);
            self.rest = rest;
        }
    }

    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
}

struct Get<'a> {
    rest: &'a [u8],
}

impl Get<'_> {
    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.rest.split_first_chunk::<N>()?;
        self.rest = rest;
        Some(*head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.bytes::<1>().map(|[b]| b)
    }

    fn u32(&mut self) -> Option<u32> {
        self.bytes().map(u32::from_le_bytes)
    }
}

/// The CRC at a sector's end.
pub(crate) fn crc_of(s: &Sector) -> u32 {
    s.0.last_chunk().map_or(0, |c| u32::from_le_bytes(*c))
}

pub(crate) fn encode(area: AreaId, seq: u32, entry: &Entry) -> Sector {
    let mut s = Sector::ZERO;
    let mut p = Put { rest: s.0.get_mut(..CRC_AT).unwrap_or_default() };
    p.bytes(&MAGIC);
    p.bytes(&[entry.kind(), VERSION]);
    p.bytes(&area.0);
    p.u32(seq);
    match entry {
        Entry::Superblock { place, sectors, slots } => {
            for v in [place, sectors, slots] {
                p.u32(*v);
            }
        }
        Entry::Intent(i) => {
            for v in [i.run.start, i.run.units, i.tail, i.identity.id, i.identity.start_utc] {
                p.u32(v);
            }
            p.bytes(&i.identity.channels.to_le_bytes());
            p.bytes(&[i.identity.sport, i.identity.sub_sport]);
            p.bytes(&i.identity.zone_quarters.unwrap_or(i8::MIN).to_le_bytes());
        }
        Entry::Commit(Committed { intent, run, tail, commit: c }) => {
            for v in [
                *intent,
                run.start,
                run.units,
                *tail,
                c.fit_len,
                c.fit_crc,
                c.raw_len,
                c.raw_crc,
                c.facts.duration,
                c.facts.laps,
            ] {
                p.u32(v);
            }
            let (average, most) = c.facts.heart_rate.unwrap_or((0, 0));
            p.bytes(&[u8::from(c.facts.heart_rate.is_some()), average, most]);
        }
        Entry::Exported => {}
    }
    let crc = crc32(s.0.get(..CRC_AT).unwrap_or_default());
    if let Some(end) = s.0.last_chunk_mut() {
        *end = crc.to_le_bytes();
    }
    s
}

pub(crate) fn decode(s: &Sector) -> Read {
    if crc_of(s) == crc32(s.0.get(..CRC_AT).unwrap_or_default()) {
        fields(s).unwrap_or(Read::Other)
    } else if is_blank(s) {
        Read::Other
    } else {
        Read::Spoiled
    }
}

/// Whether `s` is all zeros or all ones, as a card that was never written, or was erased, reads.
pub(crate) fn is_blank(s: &Sector) -> bool {
    *s == Sector::ZERO || *s == Sector([0xFF; SECTOR])
}

fn fields(s: &Sector) -> Option<Read> {
    let mut g = Get { rest: &s.0 };
    if g.bytes()? != MAGIC {
        return None;
    }
    let (kind, version) = (g.u8()?, g.u8()?);
    if version != VERSION {
        return Some(Read::Version(version));
    }
    let (area, seq) = (AreaId(g.bytes()?), g.u32()?);
    let entry = match kind {
        1 => Entry::Superblock { place: g.u32()?, sectors: g.u32()?, slots: g.u32()? },
        2 => {
            let run = Run { start: g.u32()?, units: g.u32()? };
            let (tail, id, start_utc) = (g.u32()?, g.u32()?, g.u32()?);
            let channels = u16::from_le_bytes(g.bytes()?);
            let (sport, sub_sport) = (g.u8()?, g.u8()?);
            let zone_quarters = Some(i8::from_le_bytes(g.bytes()?)).filter(|&z| z != i8::MIN);
            Entry::Intent(Intent {
                run,
                tail,
                identity: Identity { id, start_utc, zone_quarters, sport, sub_sport, channels },
            })
        }
        3 => {
            let (intent, run, tail) =
                (g.u32()?, Run { start: g.u32()?, units: g.u32()? }, g.u32()?);
            let (fit_len, fit_crc, raw_len, raw_crc) = (g.u32()?, g.u32()?, g.u32()?, g.u32()?);
            let (duration, laps) = (g.u32()?, g.u32()?);
            let heart_rate = (g.u8()? != 0).then_some((g.u8()?, g.u8()?));
            Entry::Commit(Committed {
                intent,
                run,
                tail,
                commit: Commit {
                    fit_len,
                    fit_crc,
                    raw_len,
                    raw_crc,
                    facts: Facts { duration, laps, heart_rate },
                },
            })
        }
        4 => Entry::Exported,
        _ => return None,
    };
    Some(Read::Ours { area, seq, entry })
}

/// `s` as a superblock of the area at `place`: its id and shape, or the version of one this crate
/// does not read.
pub(crate) fn superblock(
    s: &Sector,
    place: u32,
    sectors: u32,
) -> Result<(AreaId, Shape), Option<u8>> {
    match decode(s) {
        Read::Ours { area, seq: 0, entry: Entry::Superblock { place: p, sectors: n, slots } }
            if (p, n) == (place, sectors) =>
        {
            Shape::new(n, slots).map(|shape| (area, shape)).ok_or(None)
        }
        Read::Version(v) => Err(Some(v)),
        _ => Err(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: AreaId = AreaId(*b"0123456789abcdef");

    fn entries() -> [Entry; 6] {
        let identity = Identity {
            id: 7,
            start_utc: 1_790_000_000,
            zone_quarters: Some(-20),
            sport: 10,
            sub_sport: 26,
            channels: 5,
        };
        let commit = Commit {
            fit_len: 1,
            fit_crc: 2,
            raw_len: 3,
            raw_crc: 4,
            facts: Facts { duration: 5, laps: 6, heart_rate: Some((120, 180)) },
        };
        [
            Entry::Superblock { place: 409_600, sectors: 204_800, slots: 4096 },
            Entry::Intent(Intent { run: Run { start: 11, units: 12 }, tail: 13, identity }),
            Entry::Intent(Intent {
                run: Run { start: 11, units: 12 },
                tail: 13,
                identity: Identity { zone_quarters: None, ..identity },
            }),
            Entry::Commit(Committed {
                intent: 14,
                run: Run { start: 1, units: 2 },
                tail: 8,
                commit,
            }),
            Entry::Commit(Committed {
                intent: 14,
                run: Run { start: 1, units: 2 },
                tail: 8,
                commit: Commit { facts: Facts { heart_rate: None, ..commit.facts }, ..commit },
            }),
            Entry::Exported,
        ]
    }

    #[test]
    fn each_entry_reads_back_as_written() {
        for entry in entries() {
            assert_eq!(decode(&encode(AREA, 9, &entry)), Read::Ours { area: AREA, seq: 9, entry });
        }
    }

    #[test]
    fn any_bit_changed_is_seen() {
        for entry in entries() {
            let good = encode(AREA, 9, &entry);
            for bit in 0..SECTOR * 8 {
                let mut bad = good;
                bad.0[bit / 8] ^= 1 << (bit % 8);
                assert_eq!(decode(&bad), Read::Spoiled, "bit {bit}");
            }
        }
    }

    #[test]
    fn blank_sectors_and_other_versions_are_not_ours() {
        assert_eq!(decode(&Sector::ZERO), Read::Other);
        assert_eq!(decode(&Sector([0xFF; SECTOR])), Read::Other);
        let mut newer = encode(AREA, 0, &entries()[0]);
        newer.0[5] = VERSION + 1;
        let crc = crc32(&newer.0[..CRC_AT]);
        newer.0[CRC_AT..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(superblock(&newer, 409_600, 204_800), Err(Some(VERSION + 1)));
    }

    #[test]
    fn a_superblock_is_ours_only_where_it_was_written() {
        let s = encode(AREA, 0, &entries()[0]);
        assert_eq!(
            superblock(&s, 409_600, 204_800),
            Ok((AREA, Shape::new(204_800, 4096).unwrap()))
        );
        assert_eq!(superblock(&s, 614_400, 204_800), Err(None));
        assert_eq!(superblock(&s, 409_600, 6_862_080), Err(None));
    }
}
