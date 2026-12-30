//! What the archive writes in a sector, all of it little-endian: a magic, the kind, the format's
//! version, the area's id, the record's number, the kind's own fields, and a CRC-32 at the end.

use wrist_flash::plan::{crc32, crc32_continue};
use wrist_workout::format::Channels;
use wrist_workout::marks::Area;
use wrist_workout::{Header, Nonce};

use crate::card::{Sector, SECTOR};
use crate::shape::Shape;

const MAGIC: [u8; 4] = *b"WRAR";
pub(crate) const VERSION: u8 = 3;
const CRC_AT: usize = SECTOR - 4;

/// An area's own number, new with each claim, so that nothing an earlier one left is taken for
/// this one's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AreaId(pub [u8; 16]);

impl AreaId {
    /// For a claim now: `draw` is a random number, without which two claims by one watch, each at
    /// the same uptime with its clock not set, would be alike, and the log's marks of the first taken
    /// for the second's.
    #[must_use]
    pub fn new(draw: u32, watch: &[u8], clock: i64, uptime: u64) -> Self {
        let made = crc32_continue(crc32_continue(u32::MAX, watch), &clock.to_le_bytes());
        let half = |low: u32, high: u32| u64::from(high) << 32 | u64::from(low);
        Self((u128::from(uptime) << 64 | u128::from(half(!made, draw))).to_le_bytes())
    }

    /// What the log's marks tell it by.
    #[must_use]
    pub fn digest(self) -> Area {
        let half = u128::from_le_bytes(self.0);
        #[allow(clippy::cast_possible_truncation, reason = "each half in turn")]
        Area(((half as u64) ^ ((half >> 64) as u64)).to_le_bytes())
    }
}

/// One part of a recording: bytes of the recorder's own, as they came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capture {
    /// The recorder's number for the recording.
    pub recording: u32,
    /// This part's place in it, from 0.
    pub part: u16,
    /// The recorder's word for what the bytes are.
    pub kind: u8,
    /// The part's start, Unix seconds.
    pub start_utc: u32,
    /// The local zone at the start in quarter hours, if known.
    pub zone_quarters: Option<i8>,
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

/// The log's own quad-words of a workout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Raw {
    pub len: u32,
    pub crc: u32,
}

/// A workout's data: the FIT file from its first unit, then the log's own quad-words from the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Commit {
    pub fit_len: u32,
    pub fit_crc: u32,
    pub raw: Raw,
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
    pub of: Of,
}

/// What a record was begun as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Of {
    Workout(Header),
    /// Given up: it only takes its number. Written as a workout's with nonce 0, and read from any
    /// number that is no nonce.
    Nothing,
    /// Its run has no units yet.
    Capture(Capture),
}

/// How a record was finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finish {
    Workout(Commit),
    Capture { len: u32, crc: u32, duration: u32 },
}

/// One unit's worth of a capture, once the card holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Chunk {
    /// The CRC of the capture's intent: a number may have been begun before.
    pub intent: u32,
    pub n: u32,
    /// Its bytes: a unit's, but for the last.
    pub len: u32,
    /// The whole unit's CRC.
    pub crc: u32,
    /// The CRC of the capture's bytes to its end.
    pub so_far: u32,
}

/// With the CRC of the intent it completes, and that one's run and tail, should the card lose it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Committed {
    pub intent: u32,
    pub run: Run,
    pub tail: u32,
    pub finish: Finish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    Superblock {
        /// The area's first sector on the card.
        place: u32,
        sectors: u32,
        /// The workouts' part's.
        slots: u32,
        capture_slots: u32,
        /// The captures' part's units.
        captures: u32,
    },
    Intent(Intent),
    Commit(Committed),
    /// With the length that was copied: more of a cut capture may read later.
    Exported {
        len: u32,
    },
    Chunk(Chunk),
}

impl Entry {
    const fn kind(&self) -> u8 {
        match self {
            Self::Superblock { .. } => 1,
            Self::Intent(Intent { of: Of::Workout(_) | Of::Nothing, .. }) => 2,
            Self::Commit(Committed { finish: Finish::Workout(_), .. }) => 3,
            Self::Exported { .. } => 4,
            Self::Intent(Intent { of: Of::Capture(_), .. }) => 5,
            Self::Chunk(_) => 6,
            Self::Commit(Committed { finish: Finish::Capture { .. }, .. }) => 7,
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

    fn zone(&mut self, quarters: Option<i8>) {
        self.bytes(&quarters.unwrap_or(i8::MIN).to_le_bytes());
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

    fn u16(&mut self) -> Option<u16> {
        self.bytes().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.bytes().map(u32::from_le_bytes)
    }

    fn i8(&mut self) -> Option<i8> {
        self.bytes().map(i8::from_le_bytes)
    }

    fn run(&mut self) -> Option<Run> {
        Some(Run { start: self.u32()?, units: self.u32()? })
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
        Entry::Superblock { place, sectors, slots, capture_slots, captures } => {
            for v in [place, sectors, slots, capture_slots, captures] {
                p.u32(*v);
            }
        }
        Entry::Intent(Intent { run, tail, of }) => {
            for v in [run.start, run.units, *tail] {
                p.u32(v);
            }
            match of {
                Of::Workout(h) => {
                    p.u32(h.nonce.get());
                    p.u32(h.start_utc);
                    p.bytes(&h.channels.bits().to_le_bytes());
                    p.bytes(&[h.sport, h.sub_sport]);
                    p.zone(h.zone_quarters);
                }
                Of::Nothing => {
                    p.bytes(&[0; 12]);
                    p.zone(None);
                }
                Of::Capture(c) => {
                    p.u32(c.recording);
                    p.u32(c.start_utc);
                    p.bytes(&c.part.to_le_bytes());
                    p.bytes(&[c.kind]);
                    p.zone(c.zone_quarters);
                }
            }
        }
        Entry::Commit(Committed { intent, run, tail, finish }) => {
            for v in [*intent, run.start, run.units, *tail] {
                p.u32(v);
            }
            match finish {
                Finish::Workout(Commit { fit_len, fit_crc, raw, facts }) => {
                    for v in [*fit_len, *fit_crc, raw.len, raw.crc, facts.duration, facts.laps] {
                        p.u32(v);
                    }
                    let (average, most) = facts.heart_rate.unwrap_or((0, 0));
                    p.bytes(&[u8::from(facts.heart_rate.is_some()), average, most]);
                }
                Finish::Capture { len, crc, duration } => {
                    for v in [len, crc, duration] {
                        p.u32(*v);
                    }
                }
            }
        }
        Entry::Exported { len } => p.u32(*len),
        Entry::Chunk(c) => {
            for v in [c.intent, c.n, c.len, c.crc, c.so_far] {
                p.u32(v);
            }
        }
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
    } else if s.is_blank() {
        Read::Other
    } else {
        Read::Spoiled
    }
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
        1 => Entry::Superblock {
            place: g.u32()?,
            sectors: g.u32()?,
            slots: g.u32()?,
            capture_slots: g.u32()?,
            captures: g.u32()?,
        },
        2 | 5 => {
            let (run, tail) = (g.run()?, g.u32()?);
            let (n, start_utc) = (g.u32()?, g.u32()?);
            let of = if kind == 2 {
                match Nonce::new(n) {
                    Some(nonce) => Of::Workout(Header {
                        nonce,
                        start_utc,
                        channels: Channels::from_bits(g.u16()?),
                        sport: g.u8()?,
                        sub_sport: g.u8()?,
                        zone_quarters: Some(g.i8()?).filter(|&z| z != i8::MIN),
                    }),
                    None => Of::Nothing,
                }
            } else {
                Of::Capture(Capture {
                    recording: n,
                    start_utc,
                    part: g.u16()?,
                    kind: g.u8()?,
                    zone_quarters: Some(g.i8()?).filter(|&z| z != i8::MIN),
                })
            };
            Entry::Intent(Intent { run, tail, of })
        }
        3 | 7 => {
            let (intent, run, tail) = (g.u32()?, g.run()?, g.u32()?);
            let finish = if kind == 3 {
                Finish::Workout(Commit {
                    fit_len: g.u32()?,
                    fit_crc: g.u32()?,
                    raw: Raw { len: g.u32()?, crc: g.u32()? },
                    facts: Facts {
                        duration: g.u32()?,
                        laps: g.u32()?,
                        heart_rate: (g.u8()? != 0).then_some((g.u8()?, g.u8()?)),
                    },
                })
            } else {
                Finish::Capture { len: g.u32()?, crc: g.u32()?, duration: g.u32()? }
            };
            Entry::Commit(Committed { intent, run, tail, finish })
        }
        4 => Entry::Exported { len: g.u32()? },
        6 => Entry::Chunk(Chunk {
            intent: g.u32()?,
            n: g.u32()?,
            len: g.u32()?,
            crc: g.u32()?,
            so_far: g.u32()?,
        }),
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
        Read::Ours {
            area,
            seq: 0,
            entry: Entry::Superblock { place: p, sectors: n, slots, capture_slots, captures },
        } if (p, n) == (place, sectors) => {
            Shape::new(n, slots, capture_slots, captures).map(|shape| (area, shape)).ok_or(None)
        }
        Read::Version(v) => Err(Some(v)),
        _ => Err(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: AreaId = AreaId(*b"0123456789abcdef");

    /// The first claim's marks are not the second's, whatever of the two is the same.
    #[test]
    fn no_two_claims_have_one_id_or_digest() {
        let watch = [3; 12];
        let id = AreaId::new(5, &watch, 0, 900);
        for other in [
            AreaId::new(6, &watch, 0, 900),
            AreaId::new(5, &[4; 12], 0, 900),
            AreaId::new(5, &watch, 1, 900),
            AreaId::new(5, &watch, 0, 901),
            AreaId::new(5, &watch, 0, 900 + (1 << 32)),
        ] {
            assert!(other != id && other.digest() != id.digest(), "{other:?}");
        }
    }

    fn entries() -> [Entry; 10] {
        let header = Header {
            nonce: Nonce::new(7).unwrap(),
            start_utc: 1_790_000_000,
            zone_quarters: Some(-20),
            sport: 10,
            sub_sport: 26,
            channels: Channels::from_bits(0x8005),
        };
        let commit = Commit {
            fit_len: 1,
            fit_crc: 2,
            raw: Raw { len: 3, crc: 4 },
            facts: Facts { duration: 5, laps: 6, heart_rate: Some((120, 180)) },
        };
        let capture = Capture {
            recording: 7,
            part: 700,
            kind: 3,
            start_utc: 1_790_000_000,
            zone_quarters: Some(22),
        };
        let run = Run { start: 11, units: 12 };
        let intent = |of| Entry::Intent(Intent { run, tail: 13, of });
        let finished = |finish| Entry::Commit(Committed { intent: 14, run, tail: 8, finish });
        [
            Entry::Superblock {
                place: 409_600,
                sectors: 204_800,
                slots: 4096,
                capture_slots: 128,
                captures: 11_264,
            },
            intent(Of::Workout(header)),
            intent(Of::Workout(Header { zone_quarters: None, ..header })),
            intent(Of::Nothing),
            intent(Of::Capture(capture)),
            finished(Finish::Workout(commit)),
            finished(Finish::Workout(Commit {
                facts: Facts { heart_rate: None, ..commit.facts },
                ..commit
            })),
            finished(Finish::Capture { len: 15, crc: 16, duration: 17 }),
            Entry::Exported { len: 18 },
            Entry::Chunk(Chunk { intent: 14, n: 1, len: 2, crc: 3, so_far: 4 }),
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
            Ok((AREA, Shape::new(204_800, 4096, 128, 11_264).unwrap()))
        );
        assert_eq!(superblock(&s, 614_400, 204_800), Err(None));
        assert_eq!(superblock(&s, 409_600, 6_862_080), Err(None));
    }
}
