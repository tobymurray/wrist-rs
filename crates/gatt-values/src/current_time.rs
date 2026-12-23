//! The Current Time Service (CTS 1.1).

use core::fmt;
use core::ops::BitOr;

use crate::exact;

/// The Current Time Service's UUID.
pub const SERVICE: u16 = 0x1805;

/// A date and time on the Gregorian calendar, every field in range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateTime {
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

impl DateTime {
    /// The date and time given, if it exists: a year from 1582 to 9999, a day its month has, and
    /// a time from 00:00:00 to 23:59:59.
    #[must_use]
    pub const fn new(
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Option<Self> {
        if year < 1582
            || year > 9999
            || month < 1
            || month > 12
            || day < 1
            || hour > 23
            || minute > 59
            || second > 59
        {
            return None;
        }
        if day > days_in_month(year, month) {
            return None;
        }
        Some(Self { year, month, day, hour, minute, second })
    }

    /// From 1582 to 9999.
    #[must_use]
    pub const fn year(self) -> u16 {
        self.year
    }

    /// From 1, January, to 12.
    #[must_use]
    pub const fn month(self) -> u8 {
        self.month
    }

    /// From 1.
    #[must_use]
    pub const fn day(self) -> u8 {
        self.day
    }

    /// From 0 to 23.
    #[must_use]
    pub const fn hour(self) -> u8 {
        self.hour
    }

    /// From 0 to 59.
    #[must_use]
    pub const fn minute(self) -> u8 {
        self.minute
    }

    /// From 0 to 59.
    #[must_use]
    pub const fn second(self) -> u8 {
        self.second
    }

    /// The day of the week the date falls on.
    #[must_use]
    pub const fn weekday(self) -> Weekday {
        // Sakamoto's method; 0 is Sunday.
        let offset = match self.month {
            1 | 5 => 0,
            2 | 6 => 3,
            3 | 11 => 2,
            4 | 7 => 5,
            8 => 1,
            9 | 12 => 4,
            _ => 6,
        };
        let y = if self.month < 3 { self.year - 1 } else { self.year } as u32;
        match (y + y / 4 - y / 100 + y / 400 + offset + self.day as u32) % 7 {
            0 => Weekday::Sunday,
            1 => Weekday::Monday,
            2 => Weekday::Tuesday,
            3 => Weekday::Wednesday,
            4 => Weekday::Thursday,
            5 => Weekday::Friday,
            _ => Weekday::Saturday,
        }
    }
}

const fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A day of the week, numbered as CTS numbers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
#[allow(missing_docs)]
pub enum Weekday {
    Monday = 1,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

/// Why the time last changed. Bits CTS reserves are dropped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AdjustReason(u8);

impl AdjustReason {
    /// No reason given.
    pub const NONE: Self = Self(0);
    /// Set by hand.
    pub const MANUAL: Self = Self(0x01);
    /// Set from a reference, such as a phone or a radio clock.
    pub const EXTERNAL_REFERENCE: Self = Self(0x02);
    /// The time zone changed.
    pub const TIME_ZONE: Self = Self(0x04);
    /// Daylight saving time began or ended.
    pub const DST: Self = Self(0x08);
    const KNOWN: u8 = 0x0F;

    /// `bits`, without those CTS reserves.
    #[must_use]
    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & Self::KNOWN)
    }

    /// As the characteristic carries them.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether every reason in `other` is in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for AdjustReason {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Current Time: the local date and time, both known, and why it last changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CurrentTime {
    /// Local time.
    pub time: DateTime,
    /// The second's fraction, in 256ths.
    pub fractions256: u8,
    /// Why it last changed.
    pub reason: AdjustReason,
}

impl CurrentTime {
    /// The characteristic's UUID.
    pub const UUID: u16 = 0x2A2B;
    /// What a server that does not know the date serves (CTS 1.1 3.1.1).
    pub const UNKNOWN_BYTES: [u8; 10] = [0; 10];
}

/// The day of the week is worked out from the date.
impl From<CurrentTime> for [u8; 10] {
    fn from(c: CurrentTime) -> Self {
        let [year_lo, year_hi] = c.time.year.to_le_bytes();
        let t = c.time;
        [
            year_lo,
            year_hi,
            t.month,
            t.day,
            t.hour,
            t.minute,
            t.second,
            t.weekday() as u8,
            c.fractions256,
            c.reason.0,
        ]
    }
}

/// Refuses a date or time that does not exist, or that CTS marks unknown, and a day of the week
/// the date does not fall on; a day of the week of 0, unknown, is taken. Reserved reasons are
/// dropped.
impl TryFrom<&[u8]> for CurrentTime {
    type Error = Invalid;

    fn try_from(bytes: &[u8]) -> Result<Self, Invalid> {
        let [year_lo, year_hi, month, day, hour, minute, second, weekday, fractions256, reason] =
            exact(bytes, Invalid::Length)?;
        let year = u16::from_le_bytes([year_lo, year_hi]);
        // A leap year's January stands in for what is not known, so that what is known is checked.
        let stand_in = if year == 0 { 2000 } else { year };
        let time = DateTime::new(stand_in, month.max(1), day.max(1), hour, minute, second)
            .ok_or(Invalid::Field)?;
        if weekday > Weekday::Sunday as u8 {
            return Err(Invalid::Field);
        }
        if year == 0 || month == 0 || day == 0 {
            return Err(Invalid::Unknown);
        }
        if weekday != 0 && weekday != time.weekday() as u8 {
            return Err(Invalid::Field);
        }
        Ok(Self { time, fractions256, reason: AdjustReason::from_bits_truncate(reason) })
    }
}

/// A standard time's offset from UTC, in quarter hours, from -48 (UTC-12:00) to 56 (UTC+14:00).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimeZone(i8);

impl TimeZone {
    /// UTC+00:00.
    pub const UTC: Self = Self(0);
    const UNKNOWN: i8 = -128;

    /// An offset of `quarter_hours`, if in range.
    #[must_use]
    pub const fn new(quarter_hours: i8) -> Option<Self> {
        if quarter_hours >= -48 && quarter_hours <= 56 {
            Some(Self(quarter_hours))
        } else {
            None
        }
    }

    /// From -48 to 56.
    #[must_use]
    pub const fn quarter_hours(self) -> i8 {
        self.0
    }

    /// The offset in minutes.
    #[must_use]
    pub const fn minutes(self) -> i16 {
        self.0 as i16 * 15
    }
}

/// Daylight saving time's offset from standard time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
#[non_exhaustive]
pub enum DstOffset {
    /// Standard time.
    Standard = 0,
    /// Half an hour ahead.
    HalfHour = 2,
    /// An hour ahead.
    Daylight = 4,
    /// Two hours ahead.
    DoubleDaylight = 8,
}

impl DstOffset {
    const UNKNOWN: u8 = 255;

    /// The offset in minutes.
    #[must_use]
    pub const fn minutes(self) -> i16 {
        self as i16 * 15
    }
}

/// Local Time Information: the standard time zone and daylight saving time, either unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LocalTimeInformation {
    /// `None` when unknown.
    pub zone: Option<TimeZone>,
    /// `None` when unknown.
    pub dst: Option<DstOffset>,
}

impl LocalTimeInformation {
    /// The characteristic's UUID.
    pub const UUID: u16 = 0x2A0F;

    /// Local time's offset from UTC, standard time and daylight saving together, if both are
    /// known.
    #[must_use]
    pub const fn utc_offset_minutes(self) -> Option<i16> {
        match (self.zone, self.dst) {
            (Some(zone), Some(dst)) => Some(zone.minutes() + dst.minutes()),
            _ => None,
        }
    }
}

impl From<LocalTimeInformation> for [u8; 2] {
    fn from(l: LocalTimeInformation) -> Self {
        let [zone] = l.zone.map_or(TimeZone::UNKNOWN, TimeZone::quarter_hours).to_le_bytes();
        [zone, l.dst.map_or(DstOffset::UNKNOWN, |d| d as u8)]
    }
}

impl TryFrom<&[u8]> for LocalTimeInformation {
    type Error = Invalid;

    fn try_from(bytes: &[u8]) -> Result<Self, Invalid> {
        let [zone, dst] = exact(bytes, Invalid::Length)?;
        let zone = match i8::from_le_bytes([zone]) {
            TimeZone::UNKNOWN => None,
            q => Some(TimeZone::new(q).ok_or(Invalid::Field)?),
        };
        let dst = match dst {
            0 => Some(DstOffset::Standard),
            2 => Some(DstOffset::HalfHour),
            4 => Some(DstOffset::Daylight),
            8 => Some(DstOffset::DoubleDaylight),
            DstOffset::UNKNOWN => None,
            _ => return Err(Invalid::Field),
        };
        Ok(Self { zone, dst })
    }
}

/// Why bytes are not a Current Time or a Local Time Information, as the ATT error a server answers
/// the write with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Invalid {
    /// Not the characteristic's length.
    Length,
    /// A field out of range, a date that does not exist, or a day of the week it does not fall on.
    Field,
    /// A date the sender does not know.
    Unknown,
}

impl Invalid {
    /// Invalid Attribute Value Length (Core Vol 3 Part F 3.4.1.1), or Data field ignored (CTS 1.1
    /// 1.6), since a refused field is an ignored one.
    #[must_use]
    pub const fn att_error(self) -> u8 {
        match self {
            Self::Length => 0x0D,
            Self::Field | Self::Unknown => 0x80,
        }
    }
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Length => "not the characteristic's length",
            Self::Field => "a field CTS does not allow",
            Self::Unknown => "the date is not known",
        })
    }
}

impl core::error::Error for Invalid {}
