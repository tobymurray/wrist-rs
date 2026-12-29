//! Which `TAMP_BKPnR` holds what, clear of the registers stock firmware uses (`HARDWARE.md`).

use crate::workout::Ended;

/// The registers stock firmware reads or writes.
pub const STOCK: [u32; 23] = [0, 1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23];

/// How far the alarms are checked ([`crate::time::alarms::Checked`]).
pub const ALARMS: u32 = 4;
/// The zone and its next two changes, in [`crate::time::zone::Zone::encode`]'s order.
pub const ZONE: [u32; 5] = [24, 25, 26, 27, 28];
/// Who last set the calendar, the radio's choice, and a recording's end not yet seen.
pub const FLAGS: u32 = 29;
/// The receiver's last position, for its next first fix.
pub const REFERENCE: u32 = 30;
/// The local time the calendar was last set, seconds since 1970.
pub const LAST_SET_AT: u32 = 31;

/// Every register this image writes.
pub const OWNED: [u32; 9] = [ALARMS, ZONE[0], ZONE[1], ZONE[2], ZONE[3], ZONE[4], FLAGS, REFERENCE, LAST_SET_AT];

const FLAGS_TAG: u32 = 0x5700_0000;
const TAG_MASK: u32 = 0xFF00_0000;
const SOURCE_SHIFT: u32 = 4;
const SOURCE_MASK: u32 = 0b11 << SOURCE_SHIFT;
const RADIO: u32 = 1 << 6;
const ENDED_MASK: u32 = 0b11 << 7;
const ENDED_FULL: u32 = 1 << 7;
const ENDED_LOST: u32 = 2 << 7;

/// What [`FLAGS`] holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    /// 0 for no record, else the firmware's `rtc::Source`.
    pub source: u8,
    /// The Bluetooth radio was last chosen on.
    pub radio: bool,
    /// Why a recording nobody stopped ended, until the wearer has seen it.
    pub ended: Option<Ended>,
}

impl Flags {
    /// The word for [`FLAGS`].
    #[must_use]
    pub fn encode(self) -> u32 {
        let ended = match self.ended {
            None => 0,
            Some(Ended::Full) => ENDED_FULL,
            Some(Ended::Lost) => ENDED_LOST,
        };
        FLAGS_TAG | ((u32::from(self.source) << SOURCE_SHIFT) & SOURCE_MASK) | if self.radio { RADIO } else { 0 } | ended
    }

    /// From [`FLAGS`]; `None` without the tag.
    #[must_use]
    pub fn decode(w: u32) -> Option<Self> {
        (w & TAG_MASK == FLAGS_TAG).then(|| Self {
            source: u8::try_from((w & SOURCE_MASK) >> SOURCE_SHIFT).unwrap_or(0),
            radio: w & RADIO != 0,
            ended: match w & ENDED_MASK {
                ENDED_FULL => Some(Ended::Full),
                ENDED_LOST => Some(Ended::Lost),
                _ => None,
            },
        })
    }
}

const REFERENCE_SET: u32 = 1 << 31;
const LAT_STEPS: u32 = 18_000;
const LON_STEPS: u32 = 36_000;
/// 1e-7 degrees in a hundredth of a degree.
const STEP_E7: i32 = 100_000;

/// A position to a hundredth of a degree, in one word for [`REFERENCE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reference {
    lat_x100: i32,
    lon_x100: i32,
}

impl Reference {
    /// The nearest to a position in 1e-7 degrees.
    #[must_use]
    pub fn of(lat_e7: i32, lon_e7: i32) -> Self {
        let round = |e7: i32| e7.saturating_add(STEP_E7 / 2 * e7.signum()) / STEP_E7;
        let lon = round(lon_e7).clamp(-18_000, 18_000);
        Self { lat_x100: round(lat_e7).clamp(-9_000, 9_000), lon_x100: if lon == 18_000 { -18_000 } else { lon } }
    }

    /// Its position in 1e-7 degrees.
    #[must_use]
    pub const fn e7(self) -> (i32, i32) {
        (self.lat_x100 * STEP_E7, self.lon_x100 * STEP_E7)
    }

    /// The word for [`REFERENCE`].
    #[must_use]
    pub fn encode(self) -> u32 {
        let lat = self.lat_x100.saturating_add(9_000).unsigned_abs();
        let lon = self.lon_x100.saturating_add(18_000).unsigned_abs();
        REFERENCE_SET | lat << 16 | lon
    }

    /// From [`REFERENCE`]; `None` unless set and in range.
    #[must_use]
    pub fn decode(w: u32) -> Option<Self> {
        let (lat, lon) = ((w >> 16) & 0x7FFF, w & 0xFFFF);
        (w & REFERENCE_SET != 0 && lat <= LAT_STEPS && lon < LON_STEPS).then(|| Self {
            lat_x100: i32::try_from(lat).unwrap_or(0) - 9_000,
            lon_x100: i32::try_from(lon).unwrap_or(0) - 18_000,
        })
    }
}
