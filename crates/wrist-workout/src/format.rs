//! The log as flash holds it: 16-byte quad-words, the unit the STM32U5 programs (RM0456 7.3.7),
//! each checked on its own so that a reset mid-program leaves one bad quad-word and nothing
//! else.
//!
//! Every quad-word is `kind, payload, CRC-16` (the CRC little-endian, over the kind and the
//! payload, seeded so that a zeroed quad-word fails too, and a page header's also with its
//! ring's size, so that a log of another size reads as damaged). A kind of `0xFF` is never
//! written, so an erased quad-word is never an entry; the payload may hold `0xFF`, as a heart
//! rate's "no reading" does, since the kind and the CRC tell data from erased flash.

use fit_encoder::Crc;

use crate::marks::{Area, Kept, Mark};
use crate::name::{Nonce, WorkoutId};
use crate::record::LapBy;

/// The bytes the flash programs at once.
pub const QUAD: usize = wrist_flash::plan::QUADWORD;
/// The bytes one erase clears.
pub const PAGE_BYTES: usize = wrist_flash::plan::PAGE_SIZE;
pub use wrist_flash::nor::QUADS_PER_PAGE;
/// The bytes an entry carries.
pub const PAYLOAD: usize = 13;
/// The frame bytes a quad-word of samples carries, after its first second's time.
pub const SAMPLE_BYTES: usize = PAYLOAD - 2;
/// Samples are timed from the start in 22 bits: a second this late or later is not stored.
pub const SAMPLE_TIME_LIMIT: u32 = 1 << 22;
/// The format this crate writes, in every page header.
pub const FORMAT_VERSION: u8 = 2;
/// The places for marks after an activity's header, each programmed once: an archive's, one of an
/// archive claimed since and [`Mark::Saved`], with one to spare for a reset.
pub const MARKS: u16 = 4;
/// The quad-words a start takes: the header and its marks' places.
pub(crate) const START_QUADS: u16 = 1 + MARKS;

/// Quad-word 0 of a page: its header.
pub(crate) const HEADER_QUAD: u16 = 0;
/// Entries fill the quad-words from here to [`LAST_ENTRY`].
pub(crate) const FIRST_ENTRY: u16 = 1;
pub(crate) const LAST_ENTRY: u16 = 502;
/// Retire marks the head takes before the page after it is erased, so that an ECC error in one
/// hides nothing.
pub const RETIRE_MARKS: usize = 2;
/// The head's retire marks go in its free quad-words up to here, from its next free entry: room
/// for the programs resets and errors spoil before [`RETIRE_MARKS`] read back.
pub(crate) const RETIRE_LAST: u16 = 510;
/// The header again, so that an ECC error in one copy loses nothing.
pub(crate) const HEADER_COPY_QUAD: u16 = 511;
/// Entries a page holds.
pub const ENTRIES_PER_PAGE: u16 = LAST_ENTRY - FIRST_ENTRY + 1;

const MAGIC: [u8; 4] = *b"WKLG";
const CRC_SEED: [u8; 2] = *b"wk";
const ERASED: u8 = 0xFF;

const KIND_PAGE: u8 = 0xD0;
const KIND_RETIRE: u8 = 0xDF;
/// An activity's header. Another layout of it takes another kind.
pub(crate) const KIND_ACTIVITY: u8 = 0xC0;
const KIND_PAUSE: u8 = 0xA0;
const KIND_RESUME: u8 = 0xA1;
const KIND_LAP: u8 = 0xA2;
const KIND_STOP: u8 = 0xA3;
const KIND_CLOSED: u8 = 0xA4;
const KIND_CLOCK: u8 = 0xA5;
const KIND_LAP_BY_DISTANCE: u8 = 0xA6;
// In the places after an activity's header.
const KIND_KEPT: u8 = 0xB0;
const KIND_SAVED: u8 = 0xB1;
const KIND_GIVEN_UP: u8 = 0xB2;
// Samples: a kind below `KIND_SAMPLES_END`, with `KIND_PARTIAL` if they fall short of a
// quad-word and the top of the first second's time in `TIME_HIGH`.
const KIND_PARTIAL: u8 = 0x40;
const KIND_SAMPLES_END: u8 = 0x80;
const TIME_HIGH: u8 = 0x3F;

/// No page continues an activity: the value `continuing` holds then.
const NONE_U32: u32 = u32::MAX;
/// The zone byte when the offset is unknown.
const NO_ZONE: i8 = i8::MIN;

/// What the samples of an activity hold each second, as a set of channels. Each channel has a
/// fixed width, so a frame (one second) is their sum and its layout is the channels in bit
/// order. A channel this crate does not know makes the activity undecodable rather than
/// misread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Channels(u16);

impl Channels {
    /// Heart rate: one byte, beats a minute, [`NO_READING`] when none arrived that second.
    pub const HEART_RATE: Self = Self(1);
    /// A rower's measurements: distance in centimetres (`u32`), speed in mm/s (`u16`), power in
    /// watts (`u16`) and strokes a minute (`u8`), little-endian, each all ones when missing.
    pub const ROWER: Self = Self(2);
    /// Latitude then longitude, each a little-endian `i32` of 1e-7 degrees, [`NO_POSITION`] for
    /// both without a fix.
    pub const POSITION: Self = Self(4);

    /// Each channel this crate knows, with its bytes in a frame, in bit order.
    const WIDTHS: [(Self, u8); 3] = [(Self::HEART_RATE, 1), (Self::ROWER, 9), (Self::POSITION, 8)];

    /// Channels from their bits, including any this crate does not know.
    #[must_use]
    pub const fn from_bits(bits: u16) -> Self {
        Self(bits)
    }

    /// The bits.
    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// These channels and `other`'s.
    #[must_use]
    pub const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether every channel of `other` is among these.
    #[must_use]
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The bytes of one second, or `None` with a channel this crate does not know or none.
    #[must_use]
    pub const fn frame_len(self) -> Option<u8> {
        let mut rest = self.0;
        let mut len: u8 = 0;
        let mut widths: &[(Self, u8)] = &Self::WIDTHS;
        while let Some((&(channel, width), tail)) = widths.split_first() {
            if rest & channel.0 != 0 {
                rest &= !channel.0;
                len = len.saturating_add(width);
            }
            widths = tail;
        }
        if rest != 0 || len == 0 {
            None
        } else {
            Some(len)
        }
    }

    /// Seconds one quad-word of samples holds, or `None` for a frame that does not fit one.
    #[must_use]
    pub const fn frames_per_quad(self) -> Option<u8> {
        match self.frame_len() {
            #[allow(clippy::cast_possible_truncation, reason = "SAMPLE_BYTES fits a u8")]
            Some(len) => match (SAMPLE_BYTES as u8).checked_div(len) {
                Some(0) | None => None,
                fit => fit,
            },
            None => None,
        }
    }
}

/// A heart rate byte for a second with no reading: no strap, no contact or nothing received.
/// Distinct from 0, which is what the strap sent.
pub const NO_READING: u8 = 0xFF;

/// Both coordinates of a second with no fix.
pub const NO_POSITION: i32 = i32::MAX;

/// A stored heart rate byte as a reading: neither [`NO_READING`] nor a strap's 0 for no contact.
#[must_use]
pub const fn reading(byte: u8) -> Option<u8> {
    match byte {
        NO_READING | 0 => None,
        bpm => Some(bpm),
    }
}

/// What an activity's header holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// The number drawn for the activity: with its start, its name.
    pub nonce: Nonce,
    /// The wall clock at the start, Unix seconds.
    pub start_utc: u32,
    /// FIT's `sport`.
    pub sport: u8,
    /// FIT's `sub_sport`.
    pub sub_sport: u8,
    /// What each second's sample holds.
    pub channels: Channels,
    /// The local zone's offset from UTC in quarter hours, if known.
    pub zone_quarters: Option<i8>,
}

impl Header {
    /// The activity's name.
    #[must_use]
    pub const fn id(&self) -> WorkoutId {
        WorkoutId { start_utc: self.start_utc, nonce: self.nonce }
    }
}

/// A marker: something that happened at a time, in seconds since the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    /// The timer paused.
    Pause,
    /// The timer resumed.
    Resume,
    /// A lap ended and the next began.
    Lap(LapBy),
    /// The activity ended.
    Stop,
    /// Recovery closed the activity at boot, at its last sample: a reset ended it.
    Closed,
}

/// One quad-word's meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// A page's header: where it falls in a ring of `ring` pages, and the activity it continues,
    /// by its nonce: a page header has no room for the whole name.
    Page { seq: u32, continuing: Option<Nonce>, ring: u16 },
    /// In the head: the page after it is being erased, and is not read.
    Retire,
    /// An activity starts.
    Activity(Header),
    /// `count` seconds of samples from `elapsed`, one frame after another, fewer than fill a
    /// quad-word.
    Samples { elapsed: u32, count: u8, bytes: [u8; SAMPLE_BYTES - 1] },
    /// A quad-word's worth of samples from `elapsed`, below [`SAMPLE_TIME_LIMIT`].
    FullSamples { elapsed: u32, bytes: [u8; SAMPLE_BYTES] },
    /// A marker at `elapsed` seconds.
    Marker { marker: Marker, elapsed: u32 },
    /// The wall clock was stepped by `delta` seconds at `elapsed`; the activity's own seconds
    /// are not.
    Clock { elapsed: u32, delta: i32 },
    /// In one of the [`MARKS`] places after an activity's header, of that activity.
    Mark(Mark),
}

/// What a quad-word read as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quad {
    /// All `0xFF`.
    Erased,
    /// Anything else that is not a whole entry: a torn write, a flipped bit, another format's
    /// data, or a read that failed.
    Invalid,
    /// A page header of a format this crate does not read.
    Foreign { version: u8 },
    /// An entry.
    Entry(Entry),
}

fn crc(q: &[u8; QUAD], ring: u16) -> u16 {
    let mut c = Crc::new();
    c.update(&CRC_SEED);
    if q[0] == KIND_PAGE {
        c.update(&ring.to_le_bytes());
    }
    c.update(q.get(..QUAD - 2).unwrap_or(&[]));
    c.value()
}

fn seal(kind: u8, payload: [u8; PAYLOAD], ring: u16) -> [u8; QUAD] {
    let mut q = [0u8; QUAD];
    q[0] = kind;
    if let Some(p) = q.get_mut(1..=PAYLOAD) {
        p.copy_from_slice(&payload);
    }
    let [lo, hi] = crc(&q, ring).to_le_bytes();
    (q[14], q[15]) = (lo, hi);
    q
}

fn u32_at(p: &[u8; PAYLOAD], at: usize) -> u32 {
    let mut b = [0u8; 4];
    if let Some(s) = at.checked_add(4).and_then(|end| p.get(at..end)) {
        b.copy_from_slice(s);
    }
    u32::from_le_bytes(b)
}

/// The first second's time in the payload's first two bytes and the kind's low six bits.
fn put_time(p: &mut [u8; PAYLOAD], elapsed: u32) -> u8 {
    let [lo, mid, high, _] = elapsed.to_le_bytes();
    (p[0], p[1]) = (lo, mid);
    high & TIME_HIGH
}

fn put_u32(p: &mut [u8; PAYLOAD], at: usize, v: u32) {
    if let Some(s) = at.checked_add(4).and_then(|end| p.get_mut(at..end)) {
        s.copy_from_slice(&v.to_le_bytes());
    }
}

impl Entry {
    /// The quad-word that holds this entry.
    #[must_use]
    pub fn encode(&self) -> [u8; QUAD] {
        let mut p = [0u8; PAYLOAD];
        let mut in_ring = 0;
        let kind = match *self {
            Self::Page { seq, continuing, ring } => {
                in_ring = ring;
                p[..4].copy_from_slice(&MAGIC);
                p[4] = FORMAT_VERSION;
                put_u32(&mut p, 5, seq);
                put_u32(&mut p, 9, continuing.map_or(NONE_U32, Nonce::get));
                KIND_PAGE
            }
            Self::Retire => KIND_RETIRE,
            Self::Activity(h) => {
                put_u32(&mut p, 0, h.nonce.get());
                put_u32(&mut p, 4, h.start_utc);
                p[8] = h.sport;
                p[9] = h.sub_sport;
                let [a, b] = h.channels.0.to_le_bytes();
                (p[10], p[11]) = (a, b);
                p[12] = h.zone_quarters.unwrap_or(NO_ZONE).to_le_bytes()[0];
                KIND_ACTIVITY
            }
            Self::Samples { elapsed, count, bytes } => {
                if let Some(s) = p.get_mut(2..PAYLOAD - 1) {
                    s.copy_from_slice(&bytes);
                }
                p[PAYLOAD - 1] = count;
                KIND_PARTIAL.saturating_add(put_time(&mut p, elapsed))
            }
            Self::FullSamples { elapsed, bytes } => {
                if let Some(s) = p.get_mut(2..) {
                    s.copy_from_slice(&bytes);
                }
                put_time(&mut p, elapsed)
            }
            Self::Marker { marker, elapsed } => {
                put_u32(&mut p, 0, elapsed);
                match marker {
                    Marker::Pause => KIND_PAUSE,
                    Marker::Resume => KIND_RESUME,
                    Marker::Lap(LapBy::Wearer) => KIND_LAP,
                    Marker::Lap(LapBy::Distance) => KIND_LAP_BY_DISTANCE,
                    Marker::Stop => KIND_STOP,
                    Marker::Closed => KIND_CLOSED,
                }
            }
            Self::Clock { elapsed, delta } => {
                put_u32(&mut p, 0, elapsed);
                put_u32(&mut p, 4, u32::from_le_bytes(delta.to_le_bytes()));
                KIND_CLOCK
            }
            Self::Mark(Mark::Kept(Kept { area, seq })) => {
                p[..8].copy_from_slice(&area.0);
                put_u32(&mut p, 8, seq);
                KIND_KEPT
            }
            Self::Mark(Mark::Saved) => KIND_SAVED,
            Self::Mark(Mark::GivenUp) => KIND_GIVEN_UP,
        };
        seal(kind, p, in_ring)
    }
}

impl Quad {
    /// What `q` holds, read in a ring of `ring` pages.
    #[must_use]
    pub fn decode(q: &[u8; QUAD], ring: u16) -> Self {
        if q.iter().all(|&b| b == ERASED) {
            return Self::Erased;
        }
        let [lo, hi] = crc(q, ring).to_le_bytes();
        if (q[14], q[15]) != (lo, hi) {
            return Self::Invalid;
        }
        let mut p = [0u8; PAYLOAD];
        if let Some(s) = q.get(1..=PAYLOAD) {
            p.copy_from_slice(s);
        }
        let marker = |marker| Self::Entry(Entry::Marker { marker, elapsed: u32_at(&p, 0) });
        let nonce = Nonce::new(u32_at(&p, 0));
        match q[0] {
            KIND_PAGE if p[..4] == MAGIC => {
                if p[4] != FORMAT_VERSION {
                    return Self::Foreign { version: p[4] };
                }
                let continuing = Nonce::new(u32_at(&p, 9));
                Self::Entry(Entry::Page { seq: u32_at(&p, 5), continuing, ring })
            }
            KIND_RETIRE => Self::Entry(Entry::Retire),
            KIND_ACTIVITY => nonce.map_or(Self::Invalid, |nonce| {
                Self::Entry(Entry::Activity(Header {
                    nonce,
                    start_utc: u32_at(&p, 4),
                    sport: p[8],
                    sub_sport: p[9],
                    channels: Channels(u16::from_le_bytes([p[10], p[11]])),
                    zone_quarters: Some(i8::from_le_bytes([p[12]])).filter(|&z| z != NO_ZONE),
                }))
            }),
            kind @ ..KIND_SAMPLES_END => {
                let elapsed = u32::from_le_bytes([p[0], p[1], kind & TIME_HIGH, 0]);
                let mut full = [0u8; SAMPLE_BYTES];
                if let Some(s) = p.get(2..) {
                    full.copy_from_slice(s);
                }
                if kind & KIND_PARTIAL == 0 {
                    return Self::Entry(Entry::FullSamples { elapsed, bytes: full });
                }
                let [bytes @ .., count] = full;
                if count == 0 || usize::from(count) >= SAMPLE_BYTES {
                    return Self::Invalid;
                }
                Self::Entry(Entry::Samples { elapsed, count, bytes })
            }
            KIND_PAUSE => marker(Marker::Pause),
            KIND_RESUME => marker(Marker::Resume),
            KIND_LAP => marker(Marker::Lap(LapBy::Wearer)),
            KIND_LAP_BY_DISTANCE => marker(Marker::Lap(LapBy::Distance)),
            KIND_STOP => marker(Marker::Stop),
            KIND_CLOSED => marker(Marker::Closed),
            KIND_CLOCK => Self::Entry(Entry::Clock {
                elapsed: u32_at(&p, 0),
                delta: i32::from_le_bytes(u32_at(&p, 4).to_le_bytes()),
            }),
            KIND_KEPT => {
                let mut area = [0; 8];
                area.copy_from_slice(&p[..8]);
                Self::Entry(Entry::Mark(Mark::Kept(Kept { area: Area(area), seq: u32_at(&p, 8) })))
            }
            KIND_SAVED => Self::Entry(Entry::Mark(Mark::Saved)),
            KIND_GIVEN_UP => Self::Entry(Entry::Mark(Mark::GivenUp)),
            _ => Self::Invalid,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RING: u16 = 4;

    fn every_kind() -> [Entry; 16] {
        let header = Header {
            nonce: Nonce::new(7).unwrap(),
            start_utc: 1_764_590_400,
            sport: 1,
            sub_sport: 45,
            channels: Channels::HEART_RATE,
            zone_quarters: Some(-20),
        };
        [
            Entry::Page { seq: 3, continuing: Nonce::new(7), ring: RING },
            Entry::Page { seq: u32::MAX - 1, continuing: None, ring: RING },
            Entry::Retire,
            Entry::Activity(header),
            Entry::Activity(Header { zone_quarters: None, ..header }),
            Entry::Samples { elapsed: 0, count: 10, bytes: [0xFF; SAMPLE_BYTES - 1] },
            Entry::Samples { elapsed: SAMPLE_TIME_LIMIT - 1, count: 1, bytes: [0; 10] },
            Entry::FullSamples { elapsed: 0x2A_0102, bytes: [7; SAMPLE_BYTES] },
            Entry::FullSamples { elapsed: SAMPLE_TIME_LIMIT - 1, bytes: [0xFF; SAMPLE_BYTES] },
            Entry::Marker { marker: Marker::Pause, elapsed: 0xFFFF_FFFE },
            Entry::Marker { marker: Marker::Closed, elapsed: 3 },
            Entry::Clock { elapsed: 9, delta: -3600 },
            Entry::Clock { elapsed: 9, delta: i32::MIN },
            Entry::Mark(Mark::Kept(Kept {
                area: Area([1, 2, 3, 4, 5, 6, 7, 0xFF]),
                seq: 0x0102_0304,
            })),
            Entry::Mark(Mark::Saved),
            Entry::Mark(Mark::GivenUp),
        ]
    }

    #[test]
    fn every_entry_reads_back() {
        for e in every_kind() {
            assert_eq!(Quad::decode(&e.encode(), RING), Quad::Entry(e), "{e:?}");
        }
        for m in [
            Marker::Pause,
            Marker::Resume,
            Marker::Lap(LapBy::Wearer),
            Marker::Lap(LapBy::Distance),
            Marker::Stop,
        ] {
            let e = Entry::Marker { marker: m, elapsed: 42 };
            assert_eq!(Quad::decode(&e.encode(), RING), Quad::Entry(e));
        }
    }

    #[test]
    fn erased_and_zeroed_flash_are_not_entries() {
        assert_eq!(Quad::decode(&[0xFF; QUAD], RING), Quad::Erased);
        assert_eq!(Quad::decode(&[0; QUAD], RING), Quad::Invalid);
    }

    /// Whole, but naming no activity: this crate never wrote it.
    #[test]
    fn a_header_without_a_nonce_is_not_an_entry() {
        for n in [0, u32::MAX] {
            let mut p = [0; PAYLOAD];
            put_u32(&mut p, 0, n);
            assert_eq!(Quad::decode(&seal(KIND_ACTIVITY, p, RING), RING), Quad::Invalid);
        }
    }

    #[test]
    fn a_single_bit_anywhere_is_caught() {
        for e in every_kind() {
            let q = e.encode();
            for byte in 0..QUAD {
                for bit in 0..8 {
                    let mut bad = q;
                    bad[byte] ^= 1 << bit;
                    assert_eq!(
                        Quad::decode(&bad, RING),
                        Quad::Invalid,
                        "{e:?} byte {byte} bit {bit}"
                    );
                }
            }
        }
    }

    /// A torn program leaves some of the bits it was clearing still set: never an entry.
    #[test]
    fn a_partly_programmed_quad_word_is_caught() {
        for e in every_kind() {
            let q = e.encode();
            for keep in 1..QUAD {
                let mut torn = [0xFF; QUAD];
                torn[..keep].copy_from_slice(&q[..keep]);
                if torn != q {
                    assert!(
                        matches!(Quad::decode(&torn, RING), Quad::Invalid | Quad::Erased),
                        "{e:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_kind_out_of_range_is_invalid() {
        for kind in [0x80u8, 0x9F, 0xA7, 0xAF, 0xB3, 0xC1, 0xD1, 0xFE] {
            assert_eq!(
                Quad::decode(&seal(kind, [0; PAYLOAD], RING), RING),
                Quad::Invalid,
                "{kind:#x}"
            );
        }
        for count in [0, 11, 0xFF] {
            let mut p = [0; PAYLOAD];
            p[PAYLOAD - 1] = count;
            assert_eq!(Quad::decode(&seal(0x7F, p, RING), RING), Quad::Invalid, "{count}");
        }
        let mut p = [0; PAYLOAD];
        p[..4].copy_from_slice(b"WKLX");
        assert_eq!(Quad::decode(&seal(KIND_PAGE, p, RING), RING), Quad::Invalid);
    }

    #[test]
    fn another_version_s_page_is_foreign() {
        let mut p = [0; PAYLOAD];
        p[..4].copy_from_slice(&MAGIC);
        p[4] = 0;
        assert_eq!(Quad::decode(&seal(KIND_PAGE, p, RING), RING), Quad::Foreign { version: 0 });
        p[4] = 1;
        assert_eq!(Quad::decode(&seal(KIND_PAGE, p, RING), RING), Quad::Foreign { version: 1 });
    }

    #[test]
    fn channels() {
        assert_eq!(Channels::HEART_RATE.frame_len(), Some(1));
        assert_eq!(Channels::HEART_RATE.frames_per_quad(), Some(11));
        assert_eq!(Channels::from_bits(0).frame_len(), None);
        assert_eq!(Channels::HEART_RATE.and(Channels::ROWER).frame_len(), Some(10));
        assert_eq!(Channels::HEART_RATE.and(Channels::ROWER).frames_per_quad(), Some(1));
        assert_eq!(Channels::from_bits(8).frames_per_quad(), None);
        assert_eq!(Channels::from_bits(2).bits(), 2);
    }

    #[test]
    fn a_page_header_reads_only_in_its_own_ring() {
        for ring in [2, 4, 58, 64, 256, u16::MAX] {
            let e = Entry::Page { seq: 1, continuing: None, ring };
            assert_eq!(Quad::decode(&e.encode(), ring), Quad::Entry(e));
            for other in 0..=u16::MAX {
                if other != ring {
                    assert_eq!(
                        Quad::decode(&e.encode(), other),
                        Quad::Invalid,
                        "{ring} in {other}"
                    );
                }
            }
        }
        let retire = Entry::Retire.encode();
        assert_eq!(Quad::decode(&retire, 2), Quad::decode(&retire, 58));
    }
}
