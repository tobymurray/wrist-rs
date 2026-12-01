//! The streaming encoder: header first, messages, CRC last.

use core::convert::Infallible;
use core::fmt;

use crate::crc::Crc;
use crate::messages::{
    local, record_fields, Activity, Buf, DeviceInfo, Event, FieldDef, FieldError, FileId, Fixed,
    Lap, Record, RecordFields, Session, RECORD_GLOBAL, RECORD_TIMESTAMP,
};
use crate::types::Timestamp;

/// The file header's length, its own CRC included.
pub const HEADER_SIZE: u32 = HEADER_LEN as u32;
const HEADER_LEN: u8 = 14;
/// The file CRC's length.
pub const CRC_SIZE: u32 = 2;

const PROTOCOL_VERSION: u8 = 0x20;

/// The whole file's length for `data_size` bytes of messages.
#[must_use]
pub const fn file_size(data_size: u32) -> Option<u32> {
    data_size.checked_add(HEADER_SIZE + CRC_SIZE)
}

/// Where the encoder's bytes go.
///
/// An `embedded_io::Write` adapts like this:
///
/// ```ignore
/// struct Io<W>(W);
/// impl<W: embedded_io::Write> fit_encoder::Sink for Io<W> {
///     type Error = W::Error;
///     fn write(&mut self, bytes: &[u8]) -> Result<(), W::Error> {
///         self.0.write_all(bytes)
///     }
/// }
/// ```
pub trait Sink {
    /// Why a write failed.
    type Error;

    /// Writes all of `bytes`, or fails.
    ///
    /// # Errors
    ///
    /// Whatever the sink cannot write.
    fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error>;
}

impl<S: Sink + ?Sized> Sink for &mut S {
    type Error = S::Error;

    fn write(&mut self, bytes: &[u8]) -> Result<(), S::Error> {
        (**self).write(bytes)
    }
}

/// A closure as a [`Sink`].
///
/// ```
/// use fit_encoder::{FnSink, Sink};
///
/// let mut seen = 0;
/// let mut sink = FnSink(|bytes: &[u8]| -> Result<(), ()> {
///     seen += bytes.len();
///     Ok(())
/// });
/// sink.write(b"abc").unwrap();
/// drop(sink);
/// assert_eq!(seen, 3);
/// ```
pub struct FnSink<F>(pub F);

impl<F: FnMut(&[u8]) -> Result<(), E>, E> Sink for FnSink<F> {
    type Error = E;

    fn write(&mut self, bytes: &[u8]) -> Result<(), E> {
        (self.0)(bytes)
    }
}

/// A [`Sink`] into a byte slice.
#[derive(Debug)]
pub struct SliceSink<'a> {
    buf: &'a mut [u8],
    len: usize,
}

/// A [`SliceSink`] had no room for a write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

impl<'a> SliceSink<'a> {
    /// Writes into `buf` from its start.
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    /// The bytes written so far.
    #[must_use]
    pub fn written(&self) -> &[u8] {
        self.buf.get(..self.len).unwrap_or(&[])
    }
}

impl Sink for SliceSink<'_> {
    type Error = Full;

    fn write(&mut self, bytes: &[u8]) -> Result<(), Full> {
        let end = self.len.checked_add(bytes.len()).ok_or(Full)?;
        let dst = self.buf.get_mut(self.len..end).ok_or(Full)?;
        dst.copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

/// A [`Sink`] that only counts, for [`Encoder::sizer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sizer;

impl Sink for Sizer {
    type Error = Infallible;

    fn write(&mut self, _: &[u8]) -> Result<(), Infallible> {
        Ok(())
    }
}

/// Why an encoder failed.
///
/// After [`Error::Sink`] the file is incomplete, and every later write that passes its other
/// checks returns [`Error::Poisoned`]: start again. After the other errors the encoder can go
/// on; [`Error::Overflow`] may have written the message's definition, which is harmless.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error<E> {
    /// The sink failed.
    Sink(E),
    /// A message would take the data past the size the header declared, or a sizer past
    /// `u32::MAX` bytes.
    Overflow {
        /// The size the header declared.
        declared: u32,
    },
    /// [`Encoder::finish`] found fewer bytes of messages than the header declared.
    SizeMismatch {
        /// The size the header declared.
        declared: u32,
        /// The size written.
        written: u32,
    },
    /// A record has a value for a field its encoder's [`RecordFields`] leaves out.
    FieldNotInLayout,
    /// A string is longer than its field.
    StringTooLong,
    /// A 65,536th lap or session: `message_index` has no value left for it.
    IndexFull,
    /// The sink failed earlier, perhaps partway through a message.
    Poisoned,
}

impl<E: fmt::Debug> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sink(e) => write!(f, "sink failed: {e:?}"),
            Self::Overflow { declared } => {
                write!(f, "messages exceed the declared data size of {declared} bytes")
            }
            Self::SizeMismatch { declared, written } => {
                write!(f, "declared {declared} bytes of messages, wrote {written}")
            }
            Self::FieldNotInLayout => f.write_str("record field not in the encoder's layout"),
            Self::StringTooLong => f.write_str("string longer than its field"),
            Self::IndexFull => f.write_str("no message_index left for another lap or session"),
            Self::Poisoned => f.write_str("the sink failed earlier; the file is incomplete"),
        }
    }
}

impl<E: fmt::Debug> core::error::Error for Error<E> {}

/// How an encoder writes.
///
/// ```
/// use fit_encoder::{Options, RecordFields};
///
/// let options = Options::new().record_fields(RecordFields::HEART_RATE).compressed_timestamps(true);
/// # let _ = options;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    record_fields: RecordFields,
    compressed_timestamps: bool,
    profile_version: u16,
}

impl Options {
    /// Records with heart rate, normal headers, profile version 21.00.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            record_fields: RecordFields::HEART_RATE,
            compressed_timestamps: false,
            profile_version: 2100,
        }
    }

    /// The fields each record carries besides its timestamp.
    #[must_use]
    pub const fn record_fields(mut self, fields: RecordFields) -> Self {
        self.record_fields = fields;
        self
    }

    /// Whether records less than 32 s after the previous timestamp put their time in the
    /// record header (FIT Protocol page, "Compressed Timestamp Header").
    #[must_use]
    pub const fn compressed_timestamps(mut self, on: bool) -> Self {
        self.compressed_timestamps = on;
        self
    }

    /// The profile version the header claims, as the header holds it.
    #[must_use]
    pub const fn profile_version(mut self, version: u16) -> Self {
        self.profile_version = version;
        self
    }
}

impl Default for Options {
    fn default() -> Self {
        Self::new()
    }
}

/// Writes one FIT file to a [`Sink`] as it goes, without seeking back.
///
/// The header comes first and holds the length of the messages, so that length must be known
/// before the first byte: write the same messages to [`Encoder::sizer`] first, then to
/// [`Encoder::new`] with its [`Encoder::data_size`]. Messages are fixed-size, so the sizer
/// needs the same messages, not the same values; with compressed timestamps it needs the same
/// timestamps too, since a record's size depends on the gap before it.
///
/// ```
/// use fit_encoder::*;
///
/// fn activity<S: Sink>(enc: &mut Encoder<S>, start: Timestamp) -> Result<(), Error<S::Error>> {
///     let end = start.checked_add(60).unwrap();
///     enc.file_id(&FileId::new(FileType::Activity, Manufacturer::DEVELOPMENT, 1, start))?;
///     enc.event(&Event::timer_start(start))?;
///     for s in 0..60 {
///         enc.record(&Record::new(start.checked_add(s).unwrap()).heart_rate(100))?;
///     }
///     enc.event(&Event::timer_stop_all(end))?;
///     enc.lap(&Lap::new(start, end, 60_000, 60_000))?;
///     enc.session(&Session::new(start, end, 60_000, 60_000).sport(Sport::Training, SubSport::CardioTraining))?;
///     enc.activity(&Activity::new(end, 60_000))
/// }
///
/// let start = Timestamp::from_unix(1_764_547_200).unwrap();
/// let options = Options::new();
/// let mut sizer = Encoder::sizer(options);
/// activity(&mut sizer, start).unwrap();
/// let size = sizer.data_size();
///
/// let mut buf = [0u8; 1024];
/// let mut enc = Encoder::new(SliceSink::new(&mut buf), options, size).unwrap();
/// activity(&mut enc, start).unwrap();
/// let sink = enc.finish().unwrap();
/// assert_eq!(sink.written().len() as u32, file_size(size).unwrap());
/// ```
#[derive(Debug)]
pub struct Encoder<S> {
    sink: S,
    options: Options,
    crc: Crc,
    /// The data size the header declared; `None` for a sizer.
    declared: Option<u32>,
    written: u32,
    /// Local message types whose definition has been written, one bit each.
    defined: u16,
    /// The last full timestamp written, which compressed timestamps count from.
    last_timestamp: Option<Timestamp>,
    laps: u16,
    sessions: u16,
    poisoned: bool,
}

impl Encoder<Sizer> {
    /// An encoder that writes nothing and counts the bytes of messages, for
    /// [`Encoder::new`]'s `data_size`.
    #[must_use]
    pub const fn sizer(options: Options) -> Self {
        Self::with(Sizer, options, None)
    }
}

impl<S: Sink> Encoder<S> {
    /// Writes the header for `data_size` bytes of messages to `sink`.
    ///
    /// # Errors
    ///
    /// [`Error::Sink`] if the sink fails.
    pub fn new(sink: S, options: Options, data_size: u32) -> Result<Self, Error<S::Error>> {
        let mut enc = Self::with(sink, options, Some(data_size));
        let mut header = [0u8; HEADER_LEN as usize];
        let [h0, h1, h2, h3, h4, h5, h6, h7, h8, h9, h10, h11, h12, h13] = &mut header;
        *h0 = HEADER_LEN;
        *h1 = PROTOCOL_VERSION;
        [*h2, *h3] = options.profile_version.to_le_bytes();
        [*h4, *h5, *h6, *h7] = data_size.to_le_bytes();
        [*h8, *h9, *h10, *h11] = *b".FIT";
        let mut crc = Crc::new();
        crc.update(&[*h0, *h1, *h2, *h3, *h4, *h5, *h6, *h7, *h8, *h9, *h10, *h11]);
        [*h12, *h13] = crc.value().to_le_bytes();
        // In the file CRC, but not in the data size.
        enc.sink.write(&header).map_err(Error::Sink)?;
        enc.crc.update(&header);
        Ok(enc)
    }

    const fn with(sink: S, options: Options, declared: Option<u32>) -> Self {
        Self {
            sink,
            options,
            crc: Crc::new(),
            declared,
            written: 0,
            defined: 0,
            last_timestamp: None,
            laps: 0,
            sessions: 0,
            poisoned: false,
        }
    }

    /// The bytes of messages written so far: neither header nor CRC.
    #[must_use]
    pub const fn data_size(&self) -> u32 {
        self.written
    }

    /// Writes the file CRC and returns the sink. A sizer writes nothing.
    ///
    /// # Errors
    ///
    /// [`Error::SizeMismatch`] if fewer bytes of messages were written than the header
    /// declared (no CRC is written; always so after a sink error), or [`Error::Sink`].
    pub fn finish(mut self) -> Result<S, Error<S::Error>> {
        if let Some(declared) = self.declared {
            if self.written != declared {
                return Err(Error::SizeMismatch { declared, written: self.written });
            }
            let crc = self.crc.value().to_le_bytes();
            self.sink.write(&crc).map_err(Error::Sink)?;
        }
        Ok(self.sink)
    }

    /// Writes a `file_id`, which must be the file's first message.
    ///
    /// # Errors
    ///
    /// [`Error::Sink`], [`Error::Overflow`] or [`Error::Poisoned`].
    pub fn file_id(&mut self, msg: &FileId) -> Result<(), Error<S::Error>> {
        self.fixed(msg, 0)
    }

    /// Writes a `device_info`.
    ///
    /// # Errors
    ///
    /// [`Error::StringTooLong`] for a long product name, [`Error::Sink`], [`Error::Overflow`] or
    /// [`Error::Poisoned`].
    pub fn device_info(&mut self, msg: &DeviceInfo<'_>) -> Result<(), Error<S::Error>> {
        self.fixed(msg, 0)
    }

    /// Writes an `event`.
    ///
    /// # Errors
    ///
    /// [`Error::Sink`], [`Error::Overflow`] or [`Error::Poisoned`].
    pub fn event(&mut self, msg: &Event) -> Result<(), Error<S::Error>> {
        self.fixed(msg, 0)
    }

    /// Writes a `lap`, numbering it after the laps before it.
    ///
    /// # Errors
    ///
    /// [`Error::IndexFull`] after 65,535 laps, [`Error::Sink`], [`Error::Overflow`] or [`Error::Poisoned`].
    pub fn lap(&mut self, msg: &Lap) -> Result<(), Error<S::Error>> {
        self.fixed(msg, Self::index(self.laps)?)?;
        self.laps = self.laps.wrapping_add(1);
        Ok(())
    }

    /// Writes a `session`, numbering it after the sessions before it.
    ///
    /// # Errors
    ///
    /// [`Error::IndexFull`] after 65,535 sessions, [`Error::Sink`], [`Error::Overflow`] or [`Error::Poisoned`].
    pub fn session(&mut self, msg: &Session) -> Result<(), Error<S::Error>> {
        self.fixed(msg, Self::index(self.sessions)?)?;
        self.sessions = self.sessions.wrapping_add(1);
        Ok(())
    }

    /// The `message_index` after `count` messages, unless it would be 0xFFFF, the invalid value.
    fn index(count: u16) -> Result<u16, Error<S::Error>> {
        if count == u16::MAX {
            Err(Error::IndexFull)
        } else {
            Ok(count)
        }
    }

    /// Writes the `activity`.
    ///
    /// # Errors
    ///
    /// [`Error::Sink`], [`Error::Overflow`] or [`Error::Poisoned`].
    pub fn activity(&mut self, msg: &Activity) -> Result<(), Error<S::Error>> {
        self.fixed(msg, 0)
    }

    /// Writes a `record` with the fields of [`Options::record_fields`].
    ///
    /// # Errors
    ///
    /// [`Error::FieldNotInLayout`] if the record has a value the layout has no field for;
    /// [`Error::Sink`], [`Error::Overflow`] or [`Error::Poisoned`].
    pub fn record(&mut self, msg: &Record) -> Result<(), Error<S::Error>> {
        let layout = self.options.record_fields;
        if !layout.contains(msg.fields()) {
            return Err(Error::FieldNotInLayout);
        }
        let t = msg.timestamp;
        let compressed = self.options.compressed_timestamps
            && self
                .last_timestamp
                .and_then(|last| t.fit().checked_sub(last.fit()))
                .is_some_and(|gap| gap < 32);
        let mut buf = Buf::new();
        if compressed {
            self.define(local::RECORD_COMPRESSED, RECORD_GLOBAL, record_fields(layout))?;
            #[allow(clippy::cast_possible_truncation)]
            let low = (t.fit() & 0x1F) as u8;
            buf.u8(0x80u8.wrapping_add(local::RECORD_COMPRESSED << 5).wrapping_add(low));
        } else {
            let fields = core::iter::once(RECORD_TIMESTAMP).chain(record_fields(layout));
            self.define(local::RECORD, RECORD_GLOBAL, fields)?;
            buf.u8(local::RECORD);
            buf.u32(t.fit());
        }
        msg.encode(&mut buf, layout);
        self.emit(buf.as_slice())?;
        self.last_timestamp = Some(t);
        Ok(())
    }

    fn fixed<M: Fixed>(&mut self, msg: &M, index: u16) -> Result<(), Error<S::Error>> {
        let mut buf = Buf::new();
        buf.u8(M::LOCAL);
        msg.encode(&mut buf, index).map_err(|e| match e {
            FieldError::StringTooLong => Error::StringTooLong,
        })?;
        self.define(M::LOCAL, M::GLOBAL, M::FIELDS.iter().copied())?;
        self.emit(buf.as_slice())?;
        if let Some(t) = msg.timestamp() {
            self.last_timestamp = Some(t);
        }
        Ok(())
    }

    /// Writes the definition of local message type `local` unless it has been written (FIT
    /// Protocol page, Table 4).
    fn define(
        &mut self,
        local: u8,
        global: u16,
        fields: impl Iterator<Item = FieldDef> + Clone,
    ) -> Result<(), Error<S::Error>> {
        let bit = 1u16 << local;
        if self.defined & bit != 0 {
            return Ok(());
        }
        let mut buf = Buf::new();
        let [g0, g1] = global.to_le_bytes();
        #[allow(clippy::cast_possible_truncation)]
        let n = fields.clone().count() as u8;
        buf.put(&[0x40u8.wrapping_add(local), 0, 0, g0, g1, n]);
        for f in fields {
            buf.put(&[f.num, f.size, f.base]);
        }
        self.emit(buf.as_slice())?;
        self.defined |= bit;
        Ok(())
    }

    /// Writes one whole message, if it fits in the declared size.
    fn emit(&mut self, bytes: &[u8]) -> Result<(), Error<S::Error>> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let end = u32::try_from(bytes.len()).ok().and_then(|n| self.written.checked_add(n));
        let end = match (end, self.declared) {
            (Some(end), Some(declared)) if end <= declared => end,
            (Some(end), None) => end,
            (_, declared) => {
                return Err(Error::Overflow { declared: declared.unwrap_or(u32::MAX) })
            }
        };
        if let Err(e) = self.sink.write(bytes) {
            self.poisoned = true;
            return Err(Error::Sink(e));
        }
        self.crc.update(bytes);
        self.written = end;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::RecordFields;
    use crate::types::{FileType, Manufacturer};
    use std::vec::Vec;

    #[derive(Default)]
    struct VecSink(Vec<u8>);

    impl Sink for VecSink {
        type Error = Infallible;
        fn write(&mut self, bytes: &[u8]) -> Result<(), Infallible> {
            self.0.extend_from_slice(bytes);
            Ok(())
        }
    }

    const T: Timestamp = Timestamp::from_fit(0x1122_3344);

    fn at(s: u32) -> Timestamp {
        Timestamp::from_fit(0x1122_3340 + s)
    }

    fn crc(bytes: &[u8]) -> u16 {
        let mut c = Crc::new();
        c.update(bytes);
        c.value()
    }

    /// Writes `f`'s messages sized, then for real, and returns the file.
    fn file(options: Options, f: impl Fn(&mut dyn FnMut(Step))) -> Vec<u8> {
        let mut sizer = Encoder::sizer(options);
        f(&mut |s| s.apply(&mut sizer));
        let size = sizer.data_size();
        let mut enc = Encoder::new(VecSink::default(), options, size).unwrap();
        f(&mut |s| s.apply(&mut enc));
        let out = enc.finish().unwrap().0;
        assert_eq!(u32::try_from(out.len()).unwrap(), file_size(size).unwrap());
        out
    }

    enum Step {
        Record(Record),
        Event(Event),
    }

    impl Step {
        fn apply<S: Sink<Error = Infallible>>(self, enc: &mut Encoder<S>) {
            match self {
                Step::Record(r) => enc.record(&r).unwrap(),
                Step::Event(e) => enc.event(&e).unwrap(),
            }
        }
    }

    #[test]
    fn header() {
        let enc =
            Encoder::new(VecSink::default(), Options::new().profile_version(0x0809), 0x0102_0304)
                .unwrap();
        let h = &enc.sink.0;
        assert_eq!(h[..12], [14, 0x20, 0x09, 0x08, 0x04, 0x03, 0x02, 0x01, b'.', b'F', b'I', b'T']);
        assert_eq!(u16::from_le_bytes([h[12], h[13]]), crc(&h[..12]));
        assert_eq!(enc.data_size(), 0);
        assert_eq!(Options::default(), Options::new());
        assert_eq!(Options::new().profile_version, 2100);
    }

    #[test]
    fn empty_file() {
        let out = Encoder::new(VecSink::default(), Options::new(), 0).unwrap().finish().unwrap().0;
        assert_eq!(out.len(), 16);
        assert_eq!(crc(&out), 0, "the file CRC covers the header");
    }

    #[test]
    fn definition_then_data_then_only_data() {
        let id = FileId::new(FileType::Activity, Manufacturer::DEVELOPMENT, 1, T);
        let mut enc = Encoder::sizer(Options::new());
        enc.file_id(&id).unwrap();
        let after_one = enc.data_size();
        enc.file_id(&id).unwrap();
        // Definition: header, 5 fixed bytes, 5 fields of 3; data: header and 13 bytes.
        assert_eq!(after_one, 1 + 5 + 15 + 14);
        assert_eq!(enc.data_size(), after_one + 14);

        let mut enc = Encoder::new(VecSink::default(), Options::new(), 2 * 14 + 21).unwrap();
        enc.file_id(&id).unwrap();
        enc.file_id(&id).unwrap();
        let out = enc.finish().unwrap().0;
        let data = &out[14..out.len() - 2];
        assert_eq!(
            data[..21],
            [0x43, 0, 0, 0, 0, 5, 0, 1, 0x00, 1, 2, 0x84, 2, 2, 0x84, 3, 4, 0x8C, 4, 4, 0x86]
        );
        assert_eq!(data[21], 0x03);
        assert_eq!(data[35], 0x03);
        assert_eq!(crc(&out), 0);
    }

    #[test]
    fn global_numbers_and_local_types() {
        let mut enc = Encoder::new(VecSink::default(), Options::new(), u32::MAX).unwrap();
        let mut defs = Vec::new();
        let mut take = |enc: &mut Encoder<VecSink>| {
            let def = enc.sink.0[14..].to_vec();
            enc.sink.0.truncate(14);
            defs.push((def[0], u16::from_le_bytes([def[3], def[4]]), def[5]));
        };
        enc.file_id(&FileId::new(FileType::Activity, Manufacturer::DEVELOPMENT, 1, T)).unwrap();
        take(&mut enc);
        enc.device_info(&DeviceInfo::new(T)).unwrap();
        take(&mut enc);
        enc.event(&Event::timer_start(T)).unwrap();
        take(&mut enc);
        enc.record(&Record::new(T).heart_rate(1)).unwrap();
        take(&mut enc);
        enc.lap(&Lap::new(T, T, 0, 0)).unwrap();
        take(&mut enc);
        enc.session(&Session::new(T, T, 0, 0)).unwrap();
        take(&mut enc);
        enc.activity(&Activity::new(T, 0)).unwrap();
        take(&mut enc);
        assert_eq!(
            defs,
            [
                (0x43, 0, 5),
                (0x44, 23, 7),
                (0x42, 21, 3),
                (0x40, 20, 2),
                (0x45, 19, 11),
                (0x46, 18, 13),
                (0x47, 34, 7)
            ]
        );
    }

    #[test]
    fn record_definitions() {
        let options = Options::new().compressed_timestamps(true);
        let out = file(options, |w| {
            w(Step::Record(Record::new(at(0)).heart_rate(60)));
            w(Step::Record(Record::new(at(1)).heart_rate(61)));
        });
        let data = &out[14..out.len() - 2];
        assert_eq!(
            data,
            [
                0x40,
                0,
                0,
                20,
                0,
                2,
                253,
                4,
                0x86,
                3,
                1,
                0x02, // record, full
                0x00,
                0x40,
                0x33,
                0x22,
                0x11,
                60, //
                0x41,
                0,
                0,
                20,
                0,
                1,
                3,
                1,
                0x02, // record, compressed
                0x80 | 0x20 | 1,
                61,
            ]
        );
    }

    #[test]
    fn compressed_timestamps() {
        let headers = |options: Options, steps: &[(u32, bool)]| {
            let out = file(options, |w| {
                for &(s, is_event) in steps {
                    w(if is_event {
                        Step::Event(Event::timer_start(at(s)))
                    } else {
                        Step::Record(Record::new(at(s)).heart_rate(70))
                    });
                }
            });
            // Data message headers, by skipping definitions and data of known length.
            let mut h = Vec::new();
            let mut i = 14;
            while i < out.len() - 2 {
                let b = out[i];
                h.push(b);
                i += match b {
                    b if b & 0x40 != 0 => 6 + 3 * out[i + 5] as usize,
                    b if b & 0x80 != 0 => 2,
                    0x00 => 6,
                    0x02 => 7,
                    b => panic!("{b:#x}"),
                };
            }
            h.into_iter().filter(|b| b & 0x40 == 0).collect::<Vec<_>>()
        };
        let on = Options::new().compressed_timestamps(true);
        // The first record has nothing to count from; then offsets wrap every 32 s.
        assert_eq!(
            headers(
                on,
                &[(0, false), (1, false), (31, false), (32, false), (32, false), (63, false)]
            ),
            [0x00, 0xA1, 0xA0 | 31, 0xA0, 0xA0, 0xA0 | 31]
        );
        // A gap of 32 s or a step back writes the full timestamp.
        assert_eq!(headers(on, &[(0, false), (32, false), (31, false)]), [0x00, 0x00, 0x00]);
        // Any message's timestamp is a reference.
        assert_eq!(
            headers(on, &[(5, true), (6, false), (40, true), (41, false)]),
            [0x02, 0xA6, 0x02, 0xA9]
        );
        // Off, every record is full.
        assert_eq!(headers(Options::new(), &[(0, false), (1, false)]), [0x00, 0x00]);
    }

    #[test]
    fn records_without_a_field_or_with_another_layout() {
        let none = Options::new().record_fields(RecordFields::NONE);
        let mut enc = Encoder::sizer(none);
        assert_eq!(enc.record(&Record::new(T).heart_rate(1)), Err(Error::FieldNotInLayout));
        assert_eq!(enc.data_size(), 0);
        enc.record(&Record::new(T)).unwrap();
        assert_eq!(enc.data_size(), 6 + 3 + 5);
        let mut enc = Encoder::sizer(Options::new());
        enc.record(&Record::new(T)).unwrap();
        assert_eq!(enc.data_size(), 6 + 6 + 6);
    }

    #[test]
    fn message_indexes_count_up() {
        let mut enc = Encoder::new(VecSink::default(), Options::new(), u32::MAX).unwrap();
        let mut index = |lap: bool| {
            enc.sink.0.truncate(14);
            // message_index is the first field: after the data header, `len` bytes from the end.
            let len = if lap {
                enc.lap(&Lap::new(T, T, 0, 0)).unwrap();
                24
            } else {
                enc.session(&Session::new(T, T, 0, 0)).unwrap();
                28
            };
            let d = &enc.sink.0[enc.sink.0.len() - len..];
            u16::from_le_bytes([d[0], d[1]])
        };
        let got: Vec<u16> = [true, true, false, true, false].map(&mut index).to_vec();
        assert_eq!(got, [0, 1, 0, 2, 1]);
    }

    #[test]
    fn size_errors() {
        let id = FileId::new(FileType::Activity, Manufacturer::DEVELOPMENT, 1, T);
        let mut enc = Encoder::new(VecSink::default(), Options::new(), 35).unwrap();
        enc.file_id(&id).unwrap();
        assert_eq!(enc.file_id(&id), Err(Error::Overflow { declared: 35 }));
        assert_eq!(enc.data_size(), 35);
        assert!(enc.finish().is_ok());

        let mut enc = Encoder::new(VecSink::default(), Options::new(), 36).unwrap();
        enc.file_id(&id).unwrap();
        assert_eq!(
            enc.finish().map(|s| s.0),
            Err(Error::SizeMismatch { declared: 36, written: 35 })
        );

        // A definition that does not fit fails before its data.
        let mut enc = Encoder::new(VecSink::default(), Options::new(), 20).unwrap();
        assert_eq!(enc.file_id(&id), Err(Error::Overflow { declared: 20 }));
        // So does data, without writing its header.
        let mut enc = Encoder::new(VecSink::default(), Options::new(), 21).unwrap();
        assert_eq!(enc.file_id(&id), Err(Error::Overflow { declared: 21 }));
        assert_eq!(enc.data_size(), 21);
        assert_eq!(enc.sink.0.len(), 14 + 21);
    }

    #[test]
    fn sizer_has_no_limit_and_writes_nothing() {
        let mut enc = Encoder::sizer(Options::new());
        for _ in 0..1000 {
            enc.record(&Record::new(T).heart_rate(1)).unwrap();
        }
        assert_eq!(enc.data_size(), 12 + 6 * 1000);
        assert_eq!(enc.finish(), Ok(Sizer));
        let mut s = Sizer;
        assert_eq!(s.write(&[1]), Ok(()));
    }

    #[test]
    fn overflowing_the_counter_is_an_error() {
        let mut enc = Encoder::sizer(Options::new());
        enc.written = u32::MAX - 3;
        assert_eq!(enc.event(&Event::timer_start(T)), Err(Error::Overflow { declared: u32::MAX }));
        enc.written = 0;
        enc.event(&Event::timer_start(T)).unwrap();
        enc.written = u32::MAX - 6;
        assert_eq!(enc.event(&Event::timer_start(T)), Err(Error::Overflow { declared: u32::MAX }));
        enc.written = u32::MAX - 7;
        enc.event(&Event::timer_start(T)).unwrap();
        assert_eq!(enc.data_size(), u32::MAX);
    }

    #[test]
    fn long_names_fail_before_any_byte() {
        let mut enc = Encoder::sizer(Options::new());
        let info = DeviceInfo::new(T).product_name("a name that is too long");
        assert_eq!(enc.device_info(&info), Err(Error::StringTooLong));
        assert_eq!(enc.data_size(), 0);
    }

    #[test]
    fn sink_errors() {
        let mut buf = [0u8; 20];
        let mut enc = Encoder::new(SliceSink::new(&mut buf), Options::new(), 100).unwrap();
        assert_eq!(enc.event(&Event::timer_start(T)), Err(Error::Sink(Full)));
        // The definition is written whole, or not at all.
        assert_eq!(enc.sink.written().len(), 14);
        assert_eq!(enc.data_size(), 0);

        assert_eq!(
            Encoder::new(SliceSink::new(&mut [0u8; 13]), Options::new(), 0).map(|_| ()),
            Err(Error::Sink(Full))
        );
        let mut short = [0u8; 15];
        let enc = Encoder::new(SliceSink::new(&mut short), Options::new(), 0).unwrap();
        assert_eq!(enc.finish().map(|_| ()), Err(Error::Sink(Full)));

        let mut calls = 0;
        let mut fails = FnSink(|_: &[u8]| {
            calls += 1;
            if calls > 1 {
                Err("no")
            } else {
                Ok(())
            }
        });
        let mut enc = Encoder::new(&mut fails, Options::new(), 100).unwrap();
        assert_eq!(enc.event(&Event::timer_start(T)), Err(Error::Sink("no")));
        // A retry cannot make a file of what the sink may have half written.
        assert_eq!(enc.event(&Event::timer_start(T)), Err(Error::Poisoned));
        assert_eq!(enc.data_size(), 0);
        assert_eq!(
            enc.finish().map(|_| ()),
            Err(Error::SizeMismatch { declared: 100, written: 0 })
        );
    }

    #[test]
    fn message_indexes_run_out_before_the_invalid_value() {
        let mut enc = Encoder::sizer(Options::new());
        enc.laps = u16::MAX - 1;
        enc.sessions = u16::MAX - 1;
        enc.lap(&Lap::new(T, T, 0, 0)).unwrap();
        enc.session(&Session::new(T, T, 0, 0)).unwrap();
        let size = enc.data_size();
        assert_eq!(enc.lap(&Lap::new(T, T, 0, 0)), Err(Error::IndexFull));
        assert_eq!(enc.session(&Session::new(T, T, 0, 0)), Err(Error::IndexFull));
        assert_eq!((enc.data_size(), enc.laps, enc.sessions), (size, u16::MAX, u16::MAX));
        // A failed write does not use up an index.
        let mut enc = Encoder::new(VecSink::default(), Options::new(), 0).unwrap();
        assert!(enc.lap(&Lap::new(T, T, 0, 0)).is_err());
        assert!(enc.session(&Session::new(T, T, 0, 0)).is_err());
        assert_eq!((enc.laps, enc.sessions), (0, 0));
    }

    #[test]
    fn slice_sink() {
        let mut buf = [0u8; 4];
        let mut s = SliceSink::new(&mut buf);
        s.write(&[1, 2]).unwrap();
        s.write(&[3, 4]).unwrap();
        assert_eq!(s.write(&[5]), Err(Full));
        assert_eq!(s.written(), [1, 2, 3, 4]);
        s.write(&[]).unwrap();
    }

    #[test]
    fn errors_display() {
        use std::string::ToString;
        let shown = [
            Error::Sink(1).to_string(),
            Error::<i32>::Overflow { declared: 5 }.to_string(),
            Error::<i32>::SizeMismatch { declared: 5, written: 4 }.to_string(),
            Error::<i32>::FieldNotInLayout.to_string(),
            Error::<i32>::StringTooLong.to_string(),
            Error::<i32>::IndexFull.to_string(),
            Error::<i32>::Poisoned.to_string(),
        ];
        assert_eq!(
            shown,
            [
                "sink failed: 1",
                "messages exceed the declared data size of 5 bytes",
                "declared 5 bytes of messages, wrote 4",
                "record field not in the encoder's layout",
                "string longer than its field",
                "no message_index left for another lap or session",
                "the sink failed earlier; the file is incomplete",
            ]
        );
    }

    #[test]
    fn file_sizes() {
        assert_eq!(file_size(0), Some(16));
        assert_eq!(file_size(u32::MAX - 16), Some(u32::MAX));
        assert_eq!(file_size(u32::MAX - 15), None);
    }
}
