//! The messages this crate writes, each a fixed table of fields.

use crate::types::{FileType, Manufacturer, Sport, SubSport, Timestamp};

/// Base types, from Table 7 of the FIT Protocol page: the base type field byte.
pub(crate) mod base {
    pub const ENUM: u8 = 0x00;
    pub const UINT8: u8 = 0x02;
    pub const STRING: u8 = 0x07;
    pub const UINT16: u8 = 0x84;
    pub const UINT32: u8 = 0x86;
    pub const UINT32Z: u8 = 0x8C;
}

/// Invalid values, from the same table.
const INVALID_U8: u8 = 0xFF;
const INVALID_U16: u16 = 0xFFFF;
const INVALID_U32: u32 = 0xFFFF_FFFF;
const INVALID_U32Z: u32 = 0;

/// The `timestamp` field number, which every message with a timestamp shares
/// (<https://developer.garmin.com/fit/cookbook/decoding-activity-files/>).
const TIMESTAMP: u8 = 253;
/// The `message_index` field number, shared by the summary messages.
const MESSAGE_INDEX: u8 = 254;

/// One field definition: field number, size in bytes, base type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FieldDef {
    pub num: u8,
    pub size: u8,
    pub base: u8,
}

const fn field(num: u8, size: u8, base: u8) -> FieldDef {
    FieldDef { num, size, base }
}

/// Local message types, one per message; the record types are under 4, which compressed
/// timestamp headers can name.
pub(crate) mod local {
    pub const RECORD: u8 = 0;
    pub const RECORD_COMPRESSED: u8 = 1;
    pub const EVENT: u8 = 2;
    pub const FILE_ID: u8 = 3;
    pub const DEVICE_INFO: u8 = 4;
    pub const LAP: u8 = 5;
    pub const SESSION: u8 = 6;
    pub const ACTIVITY: u8 = 7;
}

/// Room for the largest message, definition or data, with its record header.
pub(crate) const MAX_DATA: usize = 64;

/// A data message being assembled; writes beyond its room are dropped.
pub(crate) struct Buf {
    bytes: [u8; MAX_DATA],
    len: usize,
}

impl Buf {
    pub(crate) const fn new() -> Self {
        Self { bytes: [0; MAX_DATA], len: 0 }
    }

    pub(crate) fn put(&mut self, bytes: &[u8]) {
        let Some(end) = self.len.checked_add(bytes.len()) else { return };
        if let Some(dst) = self.bytes.get_mut(self.len..end) {
            dst.copy_from_slice(bytes);
            self.len = end;
        }
    }

    pub(crate) fn u8(&mut self, v: u8) {
        self.put(&[v]);
    }

    pub(crate) fn u16(&mut self, v: u16) {
        self.put(&v.to_le_bytes());
    }

    pub(crate) fn u32(&mut self, v: u32) {
        self.put(&v.to_le_bytes());
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or(&[])
    }
}

/// The sum of a table's sizes: a data message's length, without its header.
#[cfg(test)]
pub(crate) const fn data_len(fields: &[FieldDef]) -> usize {
    let mut i = 0;
    let mut n = 0;
    while i < fields.len() {
        n += fields[i].size as usize;
        i += 1;
    }
    n
}

/// A message with one fixed table.
pub(crate) trait Fixed {
    const GLOBAL: u16;
    const LOCAL: u8;
    const FIELDS: &'static [FieldDef];
    /// The message's `timestamp` field, which compressed timestamps count from.
    fn timestamp(&self) -> Option<Timestamp>;
    /// Writes the fields in table order. `index` is the message's `message_index`, for those
    /// that have one.
    fn encode(&self, buf: &mut Buf, index: u16) -> Result<(), FieldError>;
}

/// A value that does not fit its field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldError {
    StringTooLong,
}

/// Identifies the file; the first message of every FIT file.
///
/// ```
/// use fit_encoder::{FileId, FileType, Manufacturer, Timestamp};
///
/// let start = Timestamp::from_fit(1_133_481_600);
/// let id = FileId::new(FileType::Activity, Manufacturer::DEVELOPMENT, 1, start).serial_number(0x1234_5678);
/// # let _ = id;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileId {
    file_type: FileType,
    manufacturer: Manufacturer,
    product: u16,
    serial_number: u32,
    time_created: Timestamp,
}

impl FileId {
    /// A file of `file_type`, made by `manufacturer`'s `product` at `time_created`.
    #[must_use]
    pub const fn new(
        file_type: FileType,
        manufacturer: Manufacturer,
        product: u16,
        time_created: Timestamp,
    ) -> Self {
        Self { file_type, manufacturer, product, serial_number: INVALID_U32Z, time_created }
    }

    /// The device's serial number; 0, the default, is "none".
    #[must_use]
    pub const fn serial_number(mut self, serial_number: u32) -> Self {
        self.serial_number = serial_number;
        self
    }
}

impl Fixed for FileId {
    const GLOBAL: u16 = 0;
    const LOCAL: u8 = local::FILE_ID;
    const FIELDS: &'static [FieldDef] = &[
        field(0, 1, base::ENUM),    // type
        field(1, 2, base::UINT16),  // manufacturer
        field(2, 2, base::UINT16),  // product
        field(3, 4, base::UINT32Z), // serial_number
        field(4, 4, base::UINT32),  // time_created
    ];

    fn timestamp(&self) -> Option<Timestamp> {
        None
    }

    fn encode(&self, buf: &mut Buf, _: u16) -> Result<(), FieldError> {
        buf.u8(self.file_type.value());
        buf.u16(self.manufacturer.get());
        buf.u16(self.product);
        buf.u32(self.serial_number);
        buf.u32(self.time_created.fit());
        Ok(())
    }
}

/// The longest `product_name`, in UTF-8 bytes; one more byte holds its terminating NUL.
pub const PRODUCT_NAME_MAX: usize = 19;

/// The device, or a sensor, that recorded the file.
///
/// ```
/// use fit_encoder::{DeviceInfo, Manufacturer, Timestamp};
///
/// let info = DeviceInfo::new(Timestamp::from_fit(1_133_481_600))
///     .manufacturer(Manufacturer::DEVELOPMENT)
///     .product(1)
///     .software_version(123) // 1.23
///     .product_name("My watch");
/// # let _ = info;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceInfo<'a> {
    timestamp: Timestamp,
    device_index: u8,
    manufacturer: Option<Manufacturer>,
    serial_number: u32,
    product: Option<u16>,
    software_version: Option<u16>,
    product_name: &'a str,
}

impl<'a> DeviceInfo<'a> {
    /// The creator (`device_index` 0) at `timestamp`; every other field is invalid until set.
    #[must_use]
    pub const fn new(timestamp: Timestamp) -> Self {
        Self {
            timestamp,
            device_index: 0,
            manufacturer: None,
            serial_number: INVALID_U32Z,
            product: None,
            software_version: None,
            product_name: "",
        }
    }

    /// Which device this is: 0, the default, is the file's creator.
    #[must_use]
    pub const fn device_index(mut self, device_index: u8) -> Self {
        self.device_index = device_index;
        self
    }

    #[must_use]
    pub const fn manufacturer(mut self, manufacturer: Manufacturer) -> Self {
        self.manufacturer = Some(manufacturer);
        self
    }

    /// Its serial number; 0, the default, is "none".
    #[must_use]
    pub const fn serial_number(mut self, serial_number: u32) -> Self {
        self.serial_number = serial_number;
        self
    }

    #[must_use]
    pub const fn product(mut self, product: u16) -> Self {
        self.product = Some(product);
        self
    }

    /// Its software version in hundredths: 123 is 1.23.
    #[must_use]
    pub const fn software_version(mut self, hundredths: u16) -> Self {
        self.software_version = Some(hundredths);
        self
    }

    /// A display name of up to [`PRODUCT_NAME_MAX`] UTF-8 bytes; a longer one fails the write.
    #[must_use]
    pub const fn product_name(mut self, name: &'a str) -> Self {
        self.product_name = name;
        self
    }
}

impl Fixed for DeviceInfo<'_> {
    const GLOBAL: u16 = 23;
    const LOCAL: u8 = local::DEVICE_INFO;
    #[allow(clippy::cast_possible_truncation)]
    const FIELDS: &'static [FieldDef] = &[
        field(TIMESTAMP, 4, base::UINT32),
        field(0, 1, base::UINT8),                            // device_index
        field(2, 2, base::UINT16),                           // manufacturer
        field(3, 4, base::UINT32Z),                          // serial_number
        field(4, 2, base::UINT16),                           // product
        field(5, 2, base::UINT16),                           // software_version, scale 100
        field(27, PRODUCT_NAME_MAX as u8 + 1, base::STRING), // product_name
    ];

    fn timestamp(&self) -> Option<Timestamp> {
        Some(self.timestamp)
    }

    fn encode(&self, buf: &mut Buf, _: u16) -> Result<(), FieldError> {
        let name = self.product_name.as_bytes();
        if name.len() > PRODUCT_NAME_MAX {
            return Err(FieldError::StringTooLong);
        }
        buf.u32(self.timestamp.fit());
        buf.u8(self.device_index);
        buf.u16(self.manufacturer.map_or(INVALID_U16, Manufacturer::get));
        buf.u32(self.serial_number);
        buf.u16(self.product.unwrap_or(INVALID_U16));
        buf.u16(self.software_version.unwrap_or(INVALID_U16));
        // An empty name is all NULs, the string's invalid value.
        buf.put(name);
        for _ in name.len()..=PRODUCT_NAME_MAX {
            buf.u8(0);
        }
        Ok(())
    }
}

/// `event` values (the profile's `event` type) and `event_type` values used here.
mod event {
    pub const TIMER: u8 = 0;
    pub const SESSION: u8 = 8;
    pub const LAP: u8 = 9;
    pub const ACTIVITY: u8 = 26;
    pub const START: u8 = 0;
    pub const STOP: u8 = 1;
    pub const STOP_ALL: u8 = 4;
}

/// Something that happened at a moment: here, the timer starting or stopping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_field_names)]
pub struct Event {
    timestamp: Timestamp,
    event: u8,
    event_type: u8,
}

impl Event {
    /// The timer starts, or resumes after a pause.
    #[must_use]
    pub const fn timer_start(timestamp: Timestamp) -> Self {
        Self { timestamp, event: event::TIMER, event_type: event::START }
    }

    /// The timer stops: a pause.
    #[must_use]
    pub const fn timer_stop(timestamp: Timestamp) -> Self {
        Self { timestamp, event: event::TIMER, event_type: event::STOP }
    }

    /// Every timer stops: the end of the recording.
    #[must_use]
    pub const fn timer_stop_all(timestamp: Timestamp) -> Self {
        Self { timestamp, event: event::TIMER, event_type: event::STOP_ALL }
    }
}

impl Fixed for Event {
    const GLOBAL: u16 = 21;
    const LOCAL: u8 = local::EVENT;
    const FIELDS: &'static [FieldDef] = &[
        field(TIMESTAMP, 4, base::UINT32),
        field(0, 1, base::ENUM), // event
        field(1, 1, base::ENUM), // event_type
    ];

    fn timestamp(&self) -> Option<Timestamp> {
        Some(self.timestamp)
    }

    fn encode(&self, buf: &mut Buf, _: u16) -> Result<(), FieldError> {
        buf.u32(self.timestamp.fit());
        buf.u8(self.event);
        buf.u8(self.event_type);
        Ok(())
    }
}

/// Which fields every `record` carries besides its timestamp, combined with `|`.
///
/// ```
/// use fit_encoder::RecordFields;
///
/// let layout = RecordFields::HEART_RATE;
/// assert!(layout.contains(RecordFields::HEART_RATE));
/// assert!(!RecordFields::NONE.contains(RecordFields::HEART_RATE));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RecordFields(u32);

impl RecordFields {
    /// No field but the timestamp.
    pub const NONE: Self = Self(0);
    /// `heart_rate`, in beats per minute.
    pub const HEART_RATE: Self = Self(1);

    /// Whether every field of `other` is in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl core::ops::BitOr for RecordFields {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// The record fields after the timestamp, in table order, with their bits.
const RECORD_FIELDS: [(RecordFields, FieldDef); 1] =
    [(RecordFields::HEART_RATE, field(3, 1, base::UINT8))];

pub(crate) const RECORD_GLOBAL: u16 = 20;
pub(crate) const RECORD_TIMESTAMP: FieldDef = field(TIMESTAMP, 4, base::UINT32);

/// The record definition's fields for `layout`, in order, without the timestamp.
pub(crate) fn record_fields(layout: RecordFields) -> impl Iterator<Item = FieldDef> + Clone {
    RECORD_FIELDS.into_iter().filter(move |(bit, _)| layout.contains(*bit)).map(|(_, f)| f)
}

/// One moment's samples.
///
/// A record needs a value besides its timestamp; the encoder does not check that one is set.
///
/// ```
/// use fit_encoder::{Record, Timestamp};
///
/// let r = Record::new(Timestamp::from_fit(1_133_481_600)).heart_rate(128);
/// # let _ = r;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub(crate) timestamp: Timestamp,
    heart_rate: Option<u8>,
}

impl Record {
    /// A record at `timestamp` with no samples yet.
    #[must_use]
    pub const fn new(timestamp: Timestamp) -> Self {
        Self { timestamp, heart_rate: None }
    }

    /// The heart rate in beats per minute. 255 is the field's invalid value.
    #[must_use]
    pub const fn heart_rate(mut self, bpm: u8) -> Self {
        self.heart_rate = Some(bpm);
        self
    }

    /// The fields this record has values for.
    pub(crate) fn fields(self) -> RecordFields {
        if self.heart_rate.is_some() {
            RecordFields::HEART_RATE
        } else {
            RecordFields::NONE
        }
    }

    /// Writes `layout`'s fields after the timestamp; fields without a value are invalid.
    pub(crate) fn encode(self, buf: &mut Buf, layout: RecordFields) {
        if layout.contains(RecordFields::HEART_RATE) {
            buf.u8(self.heart_rate.unwrap_or(INVALID_U8));
        }
    }
}

/// The times every summary message (lap, session) requires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start_time: Timestamp,
    timestamp: Timestamp,
    total_elapsed_ms: u32,
    total_timer_ms: u32,
}

/// Heart rate and sport, which lap and session both summarise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Summary {
    avg_heart_rate: Option<u8>,
    max_heart_rate: Option<u8>,
    sport: Option<Sport>,
    sub_sport: Option<SubSport>,
}

impl Summary {
    const NONE: Self =
        Self { avg_heart_rate: None, max_heart_rate: None, sport: None, sub_sport: None };
}

/// One lap of a session.
///
/// ```
/// use fit_encoder::{Lap, Timestamp};
///
/// let start = Timestamp::from_fit(1_133_481_600);
/// let end = start.checked_add(600).unwrap();
/// let lap = Lap::new(start, end, 600_000, 540_000).heart_rate(131, 162);
/// # let _ = lap;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lap {
    span: Span,
    summary: Summary,
}

impl Lap {
    /// A lap from `start_time` to `timestamp`, lasting `total_elapsed_ms` of which the timer ran
    /// `total_timer_ms` (the elapsed time less pauses).
    #[must_use]
    pub const fn new(
        start_time: Timestamp,
        timestamp: Timestamp,
        total_elapsed_ms: u32,
        total_timer_ms: u32,
    ) -> Self {
        Self {
            span: Span { start_time, timestamp, total_elapsed_ms, total_timer_ms },
            summary: Summary::NONE,
        }
    }

    /// Average and maximum heart rate, in beats per minute.
    #[must_use]
    pub const fn heart_rate(mut self, avg: u8, max: u8) -> Self {
        self.summary.avg_heart_rate = Some(avg);
        self.summary.max_heart_rate = Some(max);
        self
    }

    /// The sport and its variant.
    #[must_use]
    pub const fn sport(mut self, sport: Sport, sub_sport: SubSport) -> Self {
        self.summary.sport = Some(sport);
        self.summary.sub_sport = Some(sub_sport);
        self
    }
}

impl Fixed for Lap {
    const GLOBAL: u16 = 19;
    const LOCAL: u8 = local::LAP;
    const FIELDS: &'static [FieldDef] = &[
        field(MESSAGE_INDEX, 2, base::UINT16),
        field(TIMESTAMP, 4, base::UINT32),
        field(0, 1, base::ENUM),   // event
        field(1, 1, base::ENUM),   // event_type
        field(2, 4, base::UINT32), // start_time
        field(7, 4, base::UINT32), // total_elapsed_time, scale 1000
        field(8, 4, base::UINT32), // total_timer_time, scale 1000
        field(15, 1, base::UINT8), // avg_heart_rate
        field(16, 1, base::UINT8), // max_heart_rate
        field(25, 1, base::ENUM),  // sport
        field(39, 1, base::ENUM),  // sub_sport
    ];

    fn timestamp(&self) -> Option<Timestamp> {
        Some(self.span.timestamp)
    }

    fn encode(&self, buf: &mut Buf, index: u16) -> Result<(), FieldError> {
        let (span, summary) = (&self.span, &self.summary);
        buf.u16(index);
        buf.u32(span.timestamp.fit());
        buf.u8(event::LAP);
        buf.u8(event::STOP);
        buf.u32(span.start_time.fit());
        buf.u32(span.total_elapsed_ms);
        buf.u32(span.total_timer_ms);
        buf.u8(summary.avg_heart_rate.unwrap_or(INVALID_U8));
        buf.u8(summary.max_heart_rate.unwrap_or(INVALID_U8));
        buf.u8(summary.sport.map_or(INVALID_U8, Sport::value));
        buf.u8(summary.sub_sport.map_or(INVALID_U8, SubSport::value));
        Ok(())
    }
}

/// One sport's part of the activity; one, for a single-sport activity.
///
/// ```
/// use fit_encoder::{Session, Sport, SubSport, Timestamp};
///
/// let start = Timestamp::from_fit(1_133_481_600);
/// let end = start.checked_add(3600).unwrap();
/// let session = Session::new(start, end, 3_600_000, 3_600_000)
///     .sport(Sport::Training, SubSport::CardioTraining)
///     .heart_rate(128, 171)
///     .laps(0, 1);
/// # let _ = session;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    span: Span,
    summary: Summary,
    first_lap_index: u16,
    num_laps: u16,
}

impl Session {
    /// A session from `start_time` to `timestamp`, lasting `total_elapsed_ms` of which the
    /// timer ran `total_timer_ms`. It covers one lap, the first, until [`Session::laps`] says
    /// otherwise.
    #[must_use]
    pub const fn new(
        start_time: Timestamp,
        timestamp: Timestamp,
        total_elapsed_ms: u32,
        total_timer_ms: u32,
    ) -> Self {
        Self {
            span: Span { start_time, timestamp, total_elapsed_ms, total_timer_ms },
            summary: Summary::NONE,
            first_lap_index: 0,
            num_laps: 1,
        }
    }

    /// Average and maximum heart rate, in beats per minute.
    #[must_use]
    pub const fn heart_rate(mut self, avg: u8, max: u8) -> Self {
        self.summary.avg_heart_rate = Some(avg);
        self.summary.max_heart_rate = Some(max);
        self
    }

    /// The sport and its variant.
    #[must_use]
    pub const fn sport(mut self, sport: Sport, sub_sport: SubSport) -> Self {
        self.summary.sport = Some(sport);
        self.summary.sub_sport = Some(sub_sport);
        self
    }

    /// The laps it covers: `count` laps from the lap with `message_index` `first`.
    #[must_use]
    pub const fn laps(mut self, first: u16, count: u16) -> Self {
        self.first_lap_index = first;
        self.num_laps = count;
        self
    }
}

impl Fixed for Session {
    const GLOBAL: u16 = 18;
    const LOCAL: u8 = local::SESSION;
    const FIELDS: &'static [FieldDef] = &[
        field(MESSAGE_INDEX, 2, base::UINT16),
        field(TIMESTAMP, 4, base::UINT32),
        field(0, 1, base::ENUM),    // event
        field(1, 1, base::ENUM),    // event_type
        field(2, 4, base::UINT32),  // start_time
        field(5, 1, base::ENUM),    // sport
        field(6, 1, base::ENUM),    // sub_sport
        field(7, 4, base::UINT32),  // total_elapsed_time, scale 1000
        field(8, 4, base::UINT32),  // total_timer_time, scale 1000
        field(16, 1, base::UINT8),  // avg_heart_rate
        field(17, 1, base::UINT8),  // max_heart_rate
        field(25, 2, base::UINT16), // first_lap_index
        field(26, 2, base::UINT16), // num_laps
    ];

    fn timestamp(&self) -> Option<Timestamp> {
        Some(self.span.timestamp)
    }

    fn encode(&self, buf: &mut Buf, index: u16) -> Result<(), FieldError> {
        let (span, summary) = (&self.span, &self.summary);
        buf.u16(index);
        buf.u32(span.timestamp.fit());
        buf.u8(event::SESSION);
        buf.u8(event::STOP);
        buf.u32(span.start_time.fit());
        buf.u8(summary.sport.map_or(INVALID_U8, Sport::value));
        buf.u8(summary.sub_sport.map_or(INVALID_U8, SubSport::value));
        buf.u32(span.total_elapsed_ms);
        buf.u32(span.total_timer_ms);
        buf.u8(summary.avg_heart_rate.unwrap_or(INVALID_U8));
        buf.u8(summary.max_heart_rate.unwrap_or(INVALID_U8));
        buf.u16(self.first_lap_index);
        buf.u16(self.num_laps);
        Ok(())
    }
}

/// The whole activity; exactly one per activity file, usually last.
///
/// ```
/// use fit_encoder::{Activity, Timestamp};
///
/// let end = Timestamp::from_fit(1_133_485_200);
/// let activity = Activity::new(end, 3_600_000).utc_offset(-5 * 3600);
/// # let _ = activity;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Activity {
    timestamp: Timestamp,
    total_timer_ms: u32,
    num_sessions: u16,
    utc_offset: Option<i32>,
}

impl Activity {
    /// An activity ending at `timestamp` whose timer ran `total_timer_ms`, of one session.
    #[must_use]
    pub const fn new(timestamp: Timestamp, total_timer_ms: u32) -> Self {
        Self { timestamp, total_timer_ms, num_sessions: 1, utc_offset: None }
    }

    /// How many sessions it has.
    #[must_use]
    pub const fn sessions(mut self, num_sessions: u16) -> Self {
        self.num_sessions = num_sessions;
        self
    }

    /// The local time zone's offset from UTC in seconds, written as `local_timestamp`. One that
    /// takes the local time out of range is left invalid.
    #[must_use]
    pub const fn utc_offset(mut self, seconds: i32) -> Self {
        self.utc_offset = Some(seconds);
        self
    }

    fn local_timestamp(&self) -> u32 {
        let Some(offset) = self.utc_offset else { return INVALID_U32 };
        // Out of range is invalid; so is u32::MAX itself.
        self.timestamp.fit().checked_add_signed(offset).unwrap_or(INVALID_U32)
    }
}

impl Fixed for Activity {
    const GLOBAL: u16 = 34;
    const LOCAL: u8 = local::ACTIVITY;
    const FIELDS: &'static [FieldDef] = &[
        field(TIMESTAMP, 4, base::UINT32),
        field(0, 4, base::UINT32), // total_timer_time, scale 1000
        field(1, 2, base::UINT16), // num_sessions
        field(2, 1, base::ENUM),   // type
        field(3, 1, base::ENUM),   // event
        field(4, 1, base::ENUM),   // event_type
        field(5, 4, base::UINT32), // local_timestamp
    ];

    fn timestamp(&self) -> Option<Timestamp> {
        Some(self.timestamp)
    }

    fn encode(&self, buf: &mut Buf, _: u16) -> Result<(), FieldError> {
        const MANUAL: u8 = 0;
        buf.u32(self.timestamp.fit());
        buf.u32(self.total_timer_ms);
        buf.u16(self.num_sessions);
        buf.u8(MANUAL);
        buf.u8(event::ACTIVITY);
        buf.u8(event::STOP);
        buf.u32(self.local_timestamp());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FileType, Manufacturer, Sport, SubSport, Timestamp};
    use std::vec;

    fn bytes<M: Fixed>(msg: &M, index: u16) -> std::vec::Vec<u8> {
        let mut buf = Buf::new();
        msg.encode(&mut buf, index).unwrap();
        let out = buf.as_slice().to_vec();
        assert_eq!(out.len(), data_len(M::FIELDS), "{} bytes against its table", M::GLOBAL);
        out
    }

    const T: Timestamp = Timestamp::from_fit(0x1122_3344);
    const T2: Timestamp = Timestamp::from_fit(0x1122_3380);

    #[test]
    fn file_id() {
        let id = FileId::new(FileType::Activity, Manufacturer::DEVELOPMENT, 0x0102, T)
            .serial_number(0xAABB_CCDD);
        assert_eq!(
            bytes(&id, 0),
            [4, 0xFF, 0x00, 0x02, 0x01, 0xDD, 0xCC, 0xBB, 0xAA, 0x44, 0x33, 0x22, 0x11]
        );
        let no_serial = FileId::new(FileType::Other(9), Manufacturer::new(1), 2, T);
        assert_eq!(bytes(&no_serial, 0), [9, 1, 0, 2, 0, 0, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
        assert_eq!(id.timestamp(), None);
    }

    #[test]
    fn device_info() {
        let info = DeviceInfo::new(T)
            .device_index(2)
            .manufacturer(Manufacturer::new(0x0304))
            .serial_number(7)
            .product(0x0506)
            .software_version(123)
            .product_name("Watch");
        let mut want = vec![0x44, 0x33, 0x22, 0x11, 2, 0x04, 0x03, 7, 0, 0, 0, 0x06, 0x05, 123, 0];
        want.extend_from_slice(b"Watch");
        want.resize(want.len() + 15, 0);
        assert_eq!(bytes(&info, 0), want);
        assert_eq!(info.timestamp(), Some(T));

        let mut empty =
            vec![0x44, 0x33, 0x22, 0x11, 0, 0xFF, 0xFF, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];
        empty.resize(empty.len() + 20, 0);
        assert_eq!(bytes(&DeviceInfo::new(T), 0), empty);
    }

    #[test]
    fn product_name_limit() {
        let longest = "0123456789abcdefghi";
        assert_eq!(longest.len(), PRODUCT_NAME_MAX);
        let out = bytes(&DeviceInfo::new(T).product_name(longest), 0);
        assert_eq!(out.last(), Some(&0));
        let mut buf = Buf::new();
        let long = DeviceInfo::new(T).product_name("0123456789abcdefghij");
        assert_eq!(long.encode(&mut buf, 0), Err(FieldError::StringTooLong));
        assert_eq!(buf.as_slice(), [0u8; 0]);
    }

    #[test]
    fn events() {
        let t = [0x44, 0x33, 0x22, 0x11];
        assert_eq!(bytes(&Event::timer_start(T), 0), [&t[..], &[0, 0]].concat());
        assert_eq!(bytes(&Event::timer_stop(T), 0), [&t[..], &[0, 1]].concat());
        assert_eq!(bytes(&Event::timer_stop_all(T), 0), [&t[..], &[0, 4]].concat());
        assert_eq!(Event::timer_start(T).timestamp(), Some(T));
    }

    #[test]
    fn lap() {
        let lap = Lap::new(T, T2, 0x0001_0203, 0x0004_0506)
            .heart_rate(120, 150)
            .sport(Sport::Running, SubSport::Treadmill);
        assert_eq!(
            bytes(&lap, 0x0102),
            [
                0x02, 0x01, 0x80, 0x33, 0x22, 0x11, 9, 1, 0x44, 0x33, 0x22, 0x11, 0x03, 0x02, 0x01,
                0x00, 0x06, 0x05, 0x04, 0x00, 120, 150, 1, 1
            ]
        );
        let bare = bytes(&Lap::new(T, T2, 0, 0), 0);
        assert_eq!(bare.get(20..), Some(&[0xFF; 4][..]));
        assert_eq!(lap.timestamp(), Some(T2));
    }

    #[test]
    fn session() {
        let session = Session::new(T, T2, 0x0001_0203, 0x0004_0506)
            .heart_rate(121, 151)
            .sport(Sport::Training, SubSport::CardioTraining)
            .laps(3, 4);
        assert_eq!(
            bytes(&session, 5),
            [
                5, 0, 0x80, 0x33, 0x22, 0x11, 8, 1, 0x44, 0x33, 0x22, 0x11, 10, 26, 0x03, 0x02,
                0x01, 0x00, 0x06, 0x05, 0x04, 0x00, 121, 151, 3, 0, 4, 0
            ]
        );
        let bare = bytes(&Session::new(T, T2, 0, 0), 0);
        assert_eq!(bare.get(12..14), Some(&[0xFF; 2][..]));
        assert_eq!(bare.get(22..), Some(&[0xFF, 0xFF, 0, 0, 1, 0][..]));
        assert_eq!(session.timestamp(), Some(T2));
    }

    #[test]
    fn activity() {
        let a = Activity::new(T2, 0x0004_0506).sessions(2).utc_offset(-0x80);
        assert_eq!(
            bytes(&a, 0),
            [
                0x80, 0x33, 0x22, 0x11, 0x06, 0x05, 0x04, 0x00, 2, 0, 0, 26, 1, 0x00, 0x33, 0x22,
                0x11
            ]
        );
        let none = bytes(&Activity::new(T2, 0), 0);
        assert_eq!(none.get(8..10), Some(&[1, 0][..]));
        assert_eq!(none.get(13..), Some(&[0xFF; 4][..]));
        assert_eq!(a.timestamp(), Some(T2));
    }

    #[test]
    fn local_timestamp_out_of_range_is_invalid() {
        let at = |t: u32, offset: i32| Activity::new(Timestamp::from_fit(t), 0).utc_offset(offset);
        assert_eq!(at(10, -11).local_timestamp(), INVALID_U32);
        assert_eq!(at(10, -10).local_timestamp(), 0);
        assert_eq!(at(u32::MAX - 1, 1).local_timestamp(), INVALID_U32);
        assert_eq!(at(u32::MAX - 2, 1).local_timestamp(), u32::MAX - 1);
        assert_eq!(at(100, 3600).local_timestamp(), 3700);
    }

    #[test]
    fn record_layouts() {
        let r = Record::new(T).heart_rate(99);
        assert_eq!(r.fields(), RecordFields::HEART_RATE);
        assert_eq!(Record::new(T).fields(), RecordFields::NONE);
        let mut buf = Buf::new();
        r.encode(&mut buf, RecordFields::HEART_RATE);
        Record::new(T).encode(&mut buf, RecordFields::HEART_RATE);
        r.encode(&mut buf, RecordFields::NONE);
        assert_eq!(buf.as_slice(), [99, 0xFF]);
        assert_eq!(record_fields(RecordFields::NONE).count(), 0);
        assert_eq!(
            record_fields(RecordFields::HEART_RATE | RecordFields::NONE)
                .collect::<std::vec::Vec<_>>(),
            [field(3, 1, base::UINT8)]
        );
        assert_eq!(RecordFields::HEART_RATE | RecordFields::HEART_RATE, RecordFields::HEART_RATE);
        assert!(!RecordFields::NONE.contains(RecordFields::HEART_RATE));
        assert!(RecordFields::HEART_RATE.contains(RecordFields::NONE));
    }

    #[test]
    fn buf_drops_what_does_not_fit() {
        let mut buf = Buf::new();
        buf.put(&[1; MAX_DATA]);
        buf.u8(2);
        assert_eq!(buf.as_slice(), [1; MAX_DATA]);
    }

    #[test]
    fn messages_fit_the_buffer() {
        for table in [
            FileId::FIELDS,
            DeviceInfo::FIELDS,
            Event::FIELDS,
            Lap::FIELDS,
            Session::FIELDS,
            Activity::FIELDS,
        ] {
            assert!(data_len(table) < MAX_DATA);
            assert!(6 + 3 * table.len() <= MAX_DATA);
        }
    }
}
