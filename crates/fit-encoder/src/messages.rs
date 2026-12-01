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
const INVALID_U32: u32 = 0xFFFF_FFFF;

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

/// Where a message's field values go, in table order.
pub(crate) trait FieldOut {
    fn u8(&mut self, v: u8);
    fn u16(&mut self, v: u16);
    fn u32(&mut self, v: u32);
    fn str(&mut self, v: &str);
    /// The field's "none": its base type's invalid value.
    fn none(&mut self);

    fn opt_u8(&mut self, v: Option<u8>) {
        match v {
            Some(v) => self.u8(v),
            None => self.none(),
        }
    }

    fn opt_u16(&mut self, v: Option<u16>) {
        match v {
            Some(v) => self.u16(v),
            None => self.none(),
        }
    }

    fn opt_u32(&mut self, v: Option<u32>) {
        match v {
            Some(v) => self.u32(v),
            None => self.none(),
        }
    }
}

/// A value a field cannot hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldError {
    StringTooLong,
    OutOfRange,
}

/// Bytes on their way to the sink.
pub(crate) trait Put {
    fn put(&mut self, bytes: &[u8]);
}

/// Lays field values out against a table.
pub(crate) struct Fields<'a, I> {
    defs: I,
    out: Option<&'a mut dyn Put>,
    refused: Option<FieldError>,
}

/// The byte a base type's "none" is made of.
const fn none_byte(base: u8) -> u8 {
    match base {
        base::STRING | base::UINT32Z => 0,
        _ => INVALID_U8,
    }
}

impl<'a, I: Iterator<Item = FieldDef>> Fields<'a, I> {
    /// With no `out`, it only checks the values.
    pub(crate) fn new(defs: I, out: Option<&'a mut dyn Put>) -> Self {
        Self { defs, out, refused: None }
    }

    /// The first value refused, if any.
    pub(crate) const fn refused(&self) -> Option<FieldError> {
        self.refused
    }

    fn put(&mut self, bytes: &[u8]) {
        if let Some(out) = self.out.as_deref_mut() {
            out.put(bytes);
        }
    }

    fn refuse(&mut self, e: FieldError) {
        self.refused.get_or_insert(e);
    }

    fn fill(&mut self, def: FieldDef) {
        for _ in 0..def.size {
            self.put(&[none_byte(def.base)]);
        }
    }

    fn number(&mut self, le: &[u8]) {
        let Some(def) = self.defs.next() else { return };
        let size = usize::from(def.size);
        let (value, rest) = le.split_at(size.min(le.len()));
        let is_none = value.len() == size && value.iter().all(|&b| b == none_byte(def.base));
        if rest.iter().any(|&b| b != 0) || is_none {
            self.refuse(FieldError::OutOfRange);
        }
        self.put(value);
        for _ in value.len()..size {
            self.put(&[0]);
        }
    }

    /// Writes every field not yet written as none.
    pub(crate) fn finish(mut self) {
        while let Some(def) = self.defs.next() {
            self.fill(def);
        }
    }
}

impl<I: Iterator<Item = FieldDef>> FieldOut for Fields<'_, I> {
    fn u8(&mut self, v: u8) {
        self.number(&[v]);
    }

    fn u16(&mut self, v: u16) {
        self.number(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.number(&v.to_le_bytes());
    }

    fn str(&mut self, v: &str) {
        let Some(def) = self.defs.next() else { return };
        let bytes = v.as_bytes();
        if bytes.len() >= usize::from(def.size) {
            self.refuse(FieldError::StringTooLong);
            return;
        }
        self.put(bytes);
        for _ in bytes.len()..usize::from(def.size) {
            self.put(&[0]);
        }
    }

    fn none(&mut self) {
        if let Some(def) = self.defs.next() {
            self.fill(def);
        }
    }
}

/// The sum of a table's sizes: a data message's length, without its header.
pub(crate) fn data_len(fields: impl Iterator<Item = FieldDef>) -> u32 {
    fields.map(|f| u32::from(f.size)).fold(0, u32::wrapping_add)
}

/// A message with one fixed table.
pub(crate) trait Message {
    const GLOBAL: u16;
    const FIELDS: &'static [FieldDef];
    /// The message's `timestamp` field, which compressed timestamps count from.
    fn timestamp(&self) -> Option<Timestamp>;
    /// Writes the fields in table order. `index` is the message's `message_index`, for those
    /// that have one.
    fn encode(&self, out: &mut dyn FieldOut, index: u16);
}

/// Identifies the file; the first message of every FIT file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileId {
    file_type: FileType,
    manufacturer: Manufacturer,
    product: u16,
    serial_number: Option<u32>,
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
        Self { file_type, manufacturer, product, serial_number: None, time_created }
    }

    /// The device's serial number, not 0, which is "none".
    #[must_use]
    pub const fn serial_number(mut self, serial_number: u32) -> Self {
        self.serial_number = Some(serial_number);
        self
    }
}

impl Message for FileId {
    const GLOBAL: u16 = 0;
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

    fn encode(&self, out: &mut dyn FieldOut, _: u16) {
        out.u8(self.file_type.get());
        out.u16(self.manufacturer.get());
        out.u16(self.product);
        out.opt_u32(self.serial_number);
        out.u32(self.time_created.fit());
    }
}

/// The longest `product_name`, in UTF-8 bytes; one more byte holds its terminating NUL.
pub const PRODUCT_NAME_MAX: usize = 19;

/// A device: the one that recorded the file, or a sensor it used.
///
/// The creator, given to [`Writer::start`](crate::Writer::start), is the file's `file_id` and
/// its first `device_info`.
///
/// ```
/// use fit_encoder::{Device, Manufacturer};
///
/// let watch = Device::new(Manufacturer::DEVELOPMENT, 1)
///     .serial_number(42)
///     .software_version(123) // 1.23
///     .product_name("My watch");
/// # let _ = watch;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device<'a> {
    pub(crate) manufacturer: Manufacturer,
    pub(crate) product: u16,
    pub(crate) serial_number: Option<u32>,
    pub(crate) software_version: Option<u16>,
    pub(crate) product_name: &'a str,
}

impl<'a> Device<'a> {
    /// A device by its manufacturer and the manufacturer's product number.
    #[must_use]
    pub const fn new(manufacturer: Manufacturer, product: u16) -> Self {
        Self {
            manufacturer,
            product,
            serial_number: None,
            software_version: None,
            product_name: "",
        }
    }

    /// Its serial number, not 0, which is "none".
    #[must_use]
    pub const fn serial_number(mut self, serial_number: u32) -> Self {
        self.serial_number = Some(serial_number);
        self
    }

    /// Its software version in hundredths: 123 is 1.23.
    #[must_use]
    pub const fn software_version(mut self, hundredths: u16) -> Self {
        self.software_version = Some(hundredths);
        self
    }

    /// Its name for display, up to [`PRODUCT_NAME_MAX`] bytes.
    #[must_use]
    pub const fn product_name(mut self, name: &'a str) -> Self {
        self.product_name = name;
        self
    }

    /// Its `device_info` at `timestamp` as device `index`.
    pub(crate) const fn info(&self, timestamp: Timestamp, index: u8) -> DeviceInfo<'a> {
        DeviceInfo {
            timestamp,
            device_index: index,
            manufacturer: Some(self.manufacturer),
            serial_number: self.serial_number,
            product: Some(self.product),
            software_version: self.software_version,
            product_name: self.product_name,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeviceInfo<'a> {
    timestamp: Timestamp,
    device_index: u8,
    manufacturer: Option<Manufacturer>,
    serial_number: Option<u32>,
    product: Option<u16>,
    software_version: Option<u16>,
    product_name: &'a str,
}

#[cfg(test)]
impl<'a> DeviceInfo<'a> {
    pub(crate) const fn new(timestamp: Timestamp) -> Self {
        Self {
            timestamp,
            device_index: 0,
            manufacturer: None,
            serial_number: None,
            product: None,
            software_version: None,
            product_name: "",
        }
    }

    pub(crate) const fn device_index(mut self, device_index: u8) -> Self {
        self.device_index = device_index;
        self
    }

    pub(crate) const fn manufacturer(mut self, manufacturer: Manufacturer) -> Self {
        self.manufacturer = Some(manufacturer);
        self
    }

    /// Its serial number; 0, the default, is "none".
    pub(crate) const fn serial_number(mut self, serial_number: u32) -> Self {
        self.serial_number = Some(serial_number);
        self
    }

    pub(crate) const fn product(mut self, product: u16) -> Self {
        self.product = Some(product);
        self
    }

    /// Its software version in hundredths: 123 is 1.23.
    pub(crate) const fn software_version(mut self, hundredths: u16) -> Self {
        self.software_version = Some(hundredths);
        self
    }

    /// A display name of up to [`PRODUCT_NAME_MAX`] UTF-8 bytes; a longer one fails the write.
    pub(crate) const fn product_name(mut self, name: &'a str) -> Self {
        self.product_name = name;
        self
    }
}

impl Message for DeviceInfo<'_> {
    const GLOBAL: u16 = 23;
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

    fn encode(&self, out: &mut dyn FieldOut, _: u16) {
        out.u32(self.timestamp.fit());
        out.u8(self.device_index);
        out.opt_u16(self.manufacturer.map(Manufacturer::get));
        out.opt_u32(self.serial_number);
        out.opt_u16(self.product);
        out.opt_u16(self.software_version);
        // An empty name is all NULs, the string's invalid value.
        out.str(self.product_name);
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
pub(crate) struct Event {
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

impl Message for Event {
    const GLOBAL: u16 = 21;
    const FIELDS: &'static [FieldDef] = &[
        field(TIMESTAMP, 4, base::UINT32),
        field(0, 1, base::ENUM), // event
        field(1, 1, base::ENUM), // event_type
    ];

    fn timestamp(&self) -> Option<Timestamp> {
        Some(self.timestamp)
    }

    fn encode(&self, out: &mut dyn FieldOut, _: u16) {
        out.u32(self.timestamp.fit());
        out.u8(self.event);
        out.u8(self.event_type);
    }
}

/// The fields a record has values for besides its timestamp, one bit each: its layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RecordFields(pub(crate) u32);

impl RecordFields {
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const HEART_RATE: Self = Self(1);

    pub(crate) const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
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

    /// The heart rate in beats per minute. 255 is FIT's "none", which writing refuses.
    #[must_use]
    pub const fn heart_rate(mut self, bpm: u8) -> Self {
        self.heart_rate = Some(bpm);
        self
    }

    pub(crate) const fn bpm(self) -> Option<u8> {
        self.heart_rate
    }

    /// The fields this record has values for, which are its layout.
    pub(crate) fn fields(self) -> RecordFields {
        if self.heart_rate.is_some() {
            RecordFields::HEART_RATE
        } else {
            RecordFields::NONE
        }
    }

    /// Writes the fields after the timestamp, in table order.
    pub(crate) fn encode(self, out: &mut dyn FieldOut) {
        if let Some(bpm) = self.heart_rate {
            out.u8(bpm);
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lap {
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

impl Message for Lap {
    const GLOBAL: u16 = 19;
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

    fn encode(&self, out: &mut dyn FieldOut, index: u16) {
        let (span, summary) = (&self.span, &self.summary);
        out.u16(index);
        out.u32(span.timestamp.fit());
        out.u8(event::LAP);
        out.u8(event::STOP);
        out.u32(span.start_time.fit());
        out.u32(span.total_elapsed_ms);
        out.u32(span.total_timer_ms);
        out.opt_u8(summary.avg_heart_rate);
        out.opt_u8(summary.max_heart_rate);
        out.opt_u8(summary.sport.map(Sport::get));
        out.opt_u8(summary.sub_sport.map(SubSport::get));
    }
}

/// One sport's part of the activity; one, for a single-sport activity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Session {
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

impl Message for Session {
    const GLOBAL: u16 = 18;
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

    fn encode(&self, out: &mut dyn FieldOut, index: u16) {
        let (span, summary) = (&self.span, &self.summary);
        out.u16(index);
        out.u32(span.timestamp.fit());
        out.u8(event::SESSION);
        out.u8(event::STOP);
        out.u32(span.start_time.fit());
        out.opt_u8(summary.sport.map(Sport::get));
        out.opt_u8(summary.sub_sport.map(SubSport::get));
        out.u32(span.total_elapsed_ms);
        out.u32(span.total_timer_ms);
        out.opt_u8(summary.avg_heart_rate);
        out.opt_u8(summary.max_heart_rate);
        out.u16(self.first_lap_index);
        out.u16(self.num_laps);
    }
}

/// The whole activity; exactly one per activity file, usually last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Activity {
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
    /// takes the local time out of range is refused.
    #[must_use]
    pub const fn utc_offset(mut self, seconds: i32) -> Self {
        self.utc_offset = Some(seconds);
        self
    }

    /// Out of range is "none", which writing refuses.
    fn local_timestamp(&self) -> Option<u32> {
        let offset = self.utc_offset?;
        Some(self.timestamp.fit().checked_add_signed(offset).unwrap_or(INVALID_U32))
    }
}

impl Message for Activity {
    const GLOBAL: u16 = 34;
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

    fn encode(&self, out: &mut dyn FieldOut, _: u16) {
        const MANUAL: u8 = 0;
        out.u32(self.timestamp.fit());
        out.u32(self.total_timer_ms);
        out.u16(self.num_sessions);
        out.u8(MANUAL);
        out.u8(event::ACTIVITY);
        out.u8(event::STOP);
        out.opt_u32(self.local_timestamp());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FileType, Manufacturer, Sport, SubSport, Timestamp};
    use std::vec;

    struct VecPut(std::vec::Vec<u8>);

    impl Put for VecPut {
        fn put(&mut self, bytes: &[u8]) {
            self.0.extend_from_slice(bytes);
        }
    }

    /// Counts the values a message gives, so a table and its `encode` cannot drift apart.
    struct Count(usize);

    impl FieldOut for Count {
        fn u8(&mut self, _: u8) {
            self.0 += 1;
        }
        fn u16(&mut self, _: u16) {
            self.0 += 1;
        }
        fn u32(&mut self, _: u32) {
            self.0 += 1;
        }
        fn str(&mut self, _: &str) {
            self.0 += 1;
        }
        fn none(&mut self) {
            self.0 += 1;
        }
    }

    fn refused<M: Message>(msg: &M, index: u16) -> Option<FieldError> {
        let mut fields = Fields::new(M::FIELDS.iter().copied(), None);
        msg.encode(&mut fields, index);
        fields.refused()
    }

    fn bytes<M: Message>(msg: &M, index: u16) -> std::vec::Vec<u8> {
        let mut count = Count(0);
        msg.encode(&mut count, index);
        assert_eq!(count.0, M::FIELDS.len(), "{}: a value per field", M::GLOBAL);
        let mut out = VecPut(vec![]);
        let mut fields = Fields::new(M::FIELDS.iter().copied(), Some(&mut out));
        msg.encode(&mut fields, index);
        assert_eq!(fields.refused(), None);
        fields.finish();
        assert_eq!(u32::try_from(out.0.len()).unwrap(), data_len(M::FIELDS.iter().copied()));
        out.0
    }

    const T: Timestamp = Timestamp::from_fit(0x1122_3344);
    const T2: Timestamp = Timestamp::from_fit(0x1122_3380);

    #[test]
    fn file_id() {
        let id = FileId::new(FileType::ACTIVITY, Manufacturer::DEVELOPMENT, 0x0102, T)
            .serial_number(0xAABB_CCDD);
        assert_eq!(
            bytes(&id, 0),
            [4, 0xFF, 0x00, 0x02, 0x01, 0xDD, 0xCC, 0xBB, 0xAA, 0x44, 0x33, 0x22, 0x11]
        );
        let no_serial = FileId::new(FileType::new(9), Manufacturer::new(1), 2, T);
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
        let long = DeviceInfo::new(T).product_name("0123456789abcdefghij");
        assert_eq!(refused(&long, 0), Some(FieldError::StringTooLong));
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
            .sport(Sport::RUNNING, SubSport::TREADMILL);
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
            .sport(Sport::TRAINING, SubSport::CARDIO_TRAINING)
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
    fn local_timestamp_out_of_range_is_refused() {
        let at = |t: u32, offset: i32| Activity::new(Timestamp::from_fit(t), 0).utc_offset(offset);
        assert_eq!(at(10, -11).local_timestamp(), Some(INVALID_U32));
        assert_eq!(at(10, -10).local_timestamp(), Some(0));
        assert_eq!(at(u32::MAX - 1, 1).local_timestamp(), Some(INVALID_U32));
        assert_eq!(at(u32::MAX - 2, 1).local_timestamp(), Some(u32::MAX - 1));
        assert_eq!(at(100, 3600).local_timestamp(), Some(3700));
        assert_eq!(Activity::new(T, 0).local_timestamp(), None);
        assert_eq!(refused(&at(10, -11), 0), Some(FieldError::OutOfRange));
    }

    #[test]
    fn record_layouts() {
        assert_eq!(Record::new(T).heart_rate(99).fields(), RecordFields::HEART_RATE);
        assert_eq!(Record::new(T).fields(), RecordFields::NONE);
        assert_eq!(record_fields(RecordFields::NONE).count(), 0);
        assert_eq!(
            record_fields(RecordFields::HEART_RATE).collect::<std::vec::Vec<_>>(),
            [field(3, 1, base::UINT8)]
        );
        assert!(!RecordFields::NONE.contains(RecordFields::HEART_RATE));
        assert!(RecordFields::HEART_RATE.contains(RecordFields::NONE));
    }

    #[test]
    fn values_fill_their_fields_exactly() {
        let defs = [
            field(0, 2, base::UINT16),
            field(1, 1, base::UINT8),
            field(2, 3, base::STRING),
            field(3, 4, base::UINT32Z),
            field(4, 2, base::UINT16),
            field(5, 1, base::ENUM),
        ];
        let mut out = VecPut(vec![]);
        let mut fields = Fields::new(defs.into_iter(), Some(&mut out));
        // Short and widened, a string, a none, then two left unwritten.
        fields.u8(7);
        fields.u32(9);
        fields.str("ab");
        fields.none();
        fields.finish();
        assert_eq!(
            fields_refused(&defs, |f| {
                f.u8(7);
                f.u32(9);
            }),
            None
        );
        assert_eq!(out.0, [7, 0, 9, b'a', b'b', 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF]);

        let mut out = VecPut(vec![]);
        let mut fields = Fields::new([field(0, 1, base::UINT8)].into_iter(), Some(&mut out));
        fields.u8(1);
        fields.u8(2);
        fields.str("x");
        fields.none();
        fields.finish();
        assert_eq!(out.0, [1], "values past the table are dropped");
    }

    fn fields_refused(
        defs: &[FieldDef],
        f: impl Fn(&mut Fields<'_, core::iter::Copied<core::slice::Iter<'_, FieldDef>>>),
    ) -> Option<FieldError> {
        let mut fields = Fields::new(defs.iter().copied(), None);
        f(&mut fields);
        fields.refused()
    }

    #[test]
    fn a_value_that_is_none_or_too_wide_is_refused() {
        let u8_ = [field(0, 1, base::UINT8)];
        let u16_ = [field(0, 2, base::UINT16)];
        let z = [field(0, 4, base::UINT32Z)];
        let e = Some(FieldError::OutOfRange);
        assert_eq!(fields_refused(&u8_, |f| f.u8(0xFF)), e);
        assert_eq!(fields_refused(&u8_, |f| f.u8(0xFE)), None);
        assert_eq!(fields_refused(&u8_, |f| f.u16(0x0100)), e);
        assert_eq!(fields_refused(&u8_, |f| f.u16(0x00FE)), None);
        assert_eq!(fields_refused(&u16_, |f| f.u16(0xFFFF)), e);
        assert_eq!(fields_refused(&u16_, |f| f.u8(0xFF)), None, "widened, it is 0x00FF");
        assert_eq!(fields_refused(&z, |f| f.u32(0)), e);
        assert_eq!(fields_refused(&z, |f| f.u32(u32::MAX)), None);
        assert_eq!(fields_refused(&z, |f| f.none()), None);
        // The first refusal is the one kept.
        let two = [field(0, 1, base::STRING), field(1, 1, base::UINT8)];
        assert_eq!(
            fields_refused(&two, |f| {
                f.str("x");
                f.u8(0xFF);
            }),
            Some(FieldError::StringTooLong)
        );
    }

    #[test]
    fn messages_refuse_none_as_a_value() {
        let e = Some(FieldError::OutOfRange);
        let id = |t| FileId::new(t, Manufacturer::DEVELOPMENT, 1, T);
        assert_eq!(refused(&id(FileType::new(255)), 0), e);
        assert_eq!(refused(&id(FileType::ACTIVITY).serial_number(0), 0), e);
        assert_eq!(
            refused(&FileId::new(FileType::ACTIVITY, Manufacturer::new(0xFFFF), 1, T), 0),
            e
        );
        assert_eq!(refused(&DeviceInfo::new(T).product(0xFFFF), 0), e);
        assert_eq!(refused(&Event::timer_start(Timestamp::from_fit(u32::MAX)), 0), e);
        let lap = Lap::new(T, T2, 0, 0);
        assert_eq!(refused(&lap.heart_rate(255, 255), 0), e);
        assert_eq!(refused(&lap.sport(Sport::new(255), SubSport::GENERIC), 0), e);
        assert_eq!(refused(&Lap::new(T, T2, u32::MAX, 0), 0), e);
        assert_eq!(
            refused(&Session::new(T, T2, 0, 0).sport(Sport::RUNNING, SubSport::new(255)), 0),
            e
        );
        assert_eq!(
            refused(&lap.heart_rate(254, 254).sport(Sport::new(254), SubSport::new(254)), 0),
            None
        );
    }

    #[test]
    fn strings_need_room_for_their_nul() {
        let defs = [field(0, 3, base::STRING)];
        let mut fields = Fields::new(defs.into_iter(), None);
        fields.str("abc");
        assert_eq!(fields.refused(), Some(FieldError::StringTooLong));
        let mut fields = Fields::new(defs.into_iter(), None);
        fields.str("ab");
        assert_eq!(fields.refused(), None);
    }
}
