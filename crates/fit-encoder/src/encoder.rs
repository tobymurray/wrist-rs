use core::fmt;

use crate::crc::Crc;
use crate::messages::{
    data_len, record_fields, Activity, DeviceInfo, Event, FieldDef, FieldOut, Fields, FileId, Lap,
    Message, Put, Record, RecordFields, Session, RECORD_GLOBAL, RECORD_TIMESTAMP,
};
use crate::types::Timestamp;

const HEADER_LEN: u8 = 14;
/// The header and the file CRC: what a file holds besides its messages.
const FRAMING: u32 = HEADER_LEN as u32 + 2;
const PROTOCOL_VERSION: u8 = 0x20;

/// Where a file's bytes go.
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

    /// Called once before the first byte with the whole file's length, for a sink that
    /// announces it, such as a transfer over a radio link.
    ///
    /// # Errors
    ///
    /// Whatever stops the sink taking a file of that length.
    fn begin(&mut self, _file_size: u32) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Writes all of `bytes`, or fails.
    ///
    /// # Errors
    ///
    /// Whatever the sink cannot write.
    fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error>;
}

impl<S: Sink + ?Sized> Sink for &mut S {
    type Error = S::Error;

    fn begin(&mut self, file_size: u32) -> Result<(), S::Error> {
        (**self).begin(file_size)
    }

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

/// A [`SliceSink`] had no room for the file.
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

    fn begin(&mut self, file_size: u32) -> Result<(), Full> {
        let room = self.buf.len().saturating_sub(self.len);
        if usize::try_from(file_size).map_or(true, |n| n > room) {
            return Err(Full);
        }
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), Full> {
        let end = self.len.checked_add(bytes.len()).ok_or(Full)?;
        let dst = self.buf.get_mut(self.len..end).ok_or(Full)?;
        dst.copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

/// Why a message was not written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The sink failed; [`write()`] returns its error. Nothing more can be written.
    Sink,
    /// The source wrote different messages the second time from those the first pass sized
    /// the file for. Nothing of the message was written.
    SourceChanged,
    /// The file would be 4 GiB or more.
    TooLarge,
    /// A string is too long for its field. Nothing of the message was written.
    StringTooLong,
    /// A 65,536th lap or session: `message_index` has no value left for it.
    IndexFull,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sink => "the sink failed",
            Self::SourceChanged => "the source wrote different messages on the second pass",
            Self::TooLarge => "the file would be 4 GiB or more",
            Self::StringTooLong => "string longer than its field",
            Self::IndexFull => "no message_index left for another lap or session",
        })
    }
}

impl core::error::Error for Error {}

/// Why [`write()`] failed. The sink may hold part of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError<S, E> {
    /// The sink's own error.
    Sink(S),
    /// The source's error, or an encoder [`Error`] the source passed on.
    Source(E),
}

impl<S: fmt::Debug, E: fmt::Display> fmt::Display for WriteError<S, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sink(e) => write!(f, "sink failed: {e:?}"),
            Self::Source(e) => e.fmt(f),
        }
    }
}

impl<S: fmt::Debug, E: fmt::Debug + fmt::Display> core::error::Error for WriteError<S, E> {}

/// How a file is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    compressed_timestamps: bool,
    profile_version: u16,
}

impl Options {
    /// Normal record headers, profile version 21.00.
    #[must_use]
    pub const fn new() -> Self {
        Self { compressed_timestamps: false, profile_version: 2100 }
    }

    /// Whether records less than 32 s after the previous timestamp put their time in the
    /// record header (FIT Protocol page, "Compressed Timestamp Header").
    #[must_use]
    pub const fn compressed_timestamps(mut self, on: bool) -> Self {
        self.compressed_timestamps = on;
        self
    }

    /// The profile version the header claims, as the header holds it: 2100 is 21.00.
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

/// The whole file's length in bytes, from a pass over `source` that writes nothing.
///
/// # Errors
///
/// The source's error, or [`Error::TooLarge`].
pub fn size<E, F>(options: Options, mut source: F) -> Result<u32, E>
where
    E: From<Error>,
    F: FnMut(&mut Writer<'_>) -> Result<(), E>,
{
    Ok(plan(options, &mut source)?.file_size)
}

/// Writes the file `source` describes to `sink`, header first and CRC last, without seeking.
///
/// The header holds the length of what follows, so `source` runs twice: once to size the file,
/// then to write it. It must write the same messages both times, as a source reading a stored
/// log does; if it does not, the second pass fails with [`Error::SourceChanged`].
///
/// ```
/// use fit_encoder::*;
///
/// let start = Timestamp::from_unix(1_764_547_200).unwrap();
/// let end = start.checked_add(60).unwrap();
/// let mut buf = [0u8; 1024];
/// let sink = write(SliceSink::new(&mut buf), Options::new(), |w| -> Result<(), Error> {
///     w.file_id(&FileId::new(FileType::Activity, Manufacturer::DEVELOPMENT, 1, start))?;
///     w.event(&Event::timer_start(start))?;
///     for s in 0..60 {
///         w.record(&Record::new(start.checked_add(s).unwrap()).heart_rate(100))?;
///     }
///     w.event(&Event::timer_stop_all(end))?;
///     w.lap(&Lap::new(start, end, 60_000, 60_000))?;
///     w.session(&Session::new(start, end, 60_000, 60_000))?;
///     w.activity(&Activity::new(end, 60_000))
/// })
/// .unwrap();
/// assert_eq!(&sink.written()[8..12], b".FIT");
/// ```
///
/// # Errors
///
/// [`WriteError::Sink`] with the sink's error, or [`WriteError::Source`] with the source's,
/// which includes the [`Error`]s it passed on.
pub fn write<S, E, F>(
    sink: S,
    options: Options,
    mut source: F,
) -> Result<S, WriteError<S::Error, E>>
where
    S: Sink,
    E: From<Error>,
    F: FnMut(&mut Writer<'_>) -> Result<(), E>,
{
    let plan = plan(options, &mut source).map_err(WriteError::Source)?;
    let mut out = SinkOut { sink, error: None };
    out.sink.begin(plan.file_size).map_err(WriteError::Sink)?;
    let header = header(options, plan.data_size);
    out.sink.write(&header).map_err(WriteError::Sink)?;

    let mut writer = Writer::new(&mut out, options, Some(plan));
    writer.file_crc.update(&header);
    let result = source(&mut writer);
    let end = writer.end();
    if let Some(e) = out.error.take() {
        return Err(WriteError::Sink(e));
    }
    result.map_err(WriteError::Source)?;
    let crc = end.map_err(|e| WriteError::Source(E::from(e)))?;
    out.sink.write(&crc.to_le_bytes()).map_err(WriteError::Sink)?;
    Ok(out.sink)
}

/// What the first pass learned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Plan {
    data_size: u32,
    file_size: u32,
    data_crc: u16,
}

fn plan<E, F>(options: Options, source: &mut F) -> Result<Plan, E>
where
    E: From<Error>,
    F: FnMut(&mut Writer<'_>) -> Result<(), E>,
{
    let mut counter = Counter;
    let mut writer = Writer::new(&mut counter, options, None);
    source(&mut writer)?;
    let data_size = writer.written;
    let data_crc = writer.data_crc.value();
    let file_size = data_size.checked_add(FRAMING).ok_or(Error::TooLarge)?;
    Ok(Plan { data_size, file_size, data_crc })
}

fn header(options: Options, data_size: u32) -> [u8; HEADER_LEN as usize] {
    let mut h = [0u8; HEADER_LEN as usize];
    let [h0, h1, h2, h3, h4, h5, h6, h7, h8, h9, h10, h11, h12, h13] = &mut h;
    *h0 = HEADER_LEN;
    *h1 = PROTOCOL_VERSION;
    [*h2, *h3] = options.profile_version.to_le_bytes();
    [*h4, *h5, *h6, *h7] = data_size.to_le_bytes();
    [*h8, *h9, *h10, *h11] = *b".FIT";
    let mut crc = Crc::new();
    crc.update(&[*h0, *h1, *h2, *h3, *h4, *h5, *h6, *h7, *h8, *h9, *h10, *h11]);
    [*h12, *h13] = crc.value().to_le_bytes();
    h
}

trait Out {
    /// Whether the bytes were written.
    fn write(&mut self, bytes: &[u8]) -> bool;
}

struct Counter;

impl Out for Counter {
    fn write(&mut self, _: &[u8]) -> bool {
        true
    }
}

struct SinkOut<S: Sink> {
    sink: S,
    error: Option<S::Error>,
}

impl<S: Sink> Out for SinkOut<S> {
    fn write(&mut self, bytes: &[u8]) -> bool {
        match self.sink.write(bytes) {
            Ok(()) => true,
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }
}

/// A local message type's layout: which global message, with which fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    Message { global: u16, fields: &'static [FieldDef] },
    Record { fields: RecordFields, compressed: bool },
}

/// The local message types and the layout each holds; records take 0 to 3, which compressed
/// timestamp headers can name.
#[derive(Debug)]
struct Locals {
    held: [Option<(Layout, u32)>; 16],
    clock: u32,
}

impl Locals {
    const fn new() -> Self {
        Self { held: [None; 16], clock: 0 }
    }

    /// The local type for `layout`, and whether it needs a definition first.
    fn find(&self, layout: Layout) -> (u8, bool) {
        let (first, group) = match layout {
            Layout::Record { .. } => (0u8, self.held.get(..4)),
            Layout::Message { .. } => (4u8, self.held.get(4..)),
        };
        let group = group.unwrap_or(&[]);
        let local = |i: usize| first.saturating_add(u8::try_from(i).unwrap_or(u8::MAX));
        if let Some(i) = group.iter().position(|h| h.is_some_and(|(l, _)| l == layout)) {
            return (local(i), false);
        }
        if let Some(i) = group.iter().position(Option::is_none) {
            return (local(i), true);
        }
        let oldest = group
            .iter()
            .enumerate()
            .min_by_key(|(_, h)| h.map_or(0, |(_, used)| used))
            .map_or(0, |(i, _)| i);
        (local(oldest), true)
    }

    fn hold(&mut self, local: u8, layout: Layout) {
        self.clock = self.clock.wrapping_add(1);
        if let Some(h) = self.held.get_mut(usize::from(local)) {
            *h = Some((layout, self.clock));
        }
    }
}

/// How a data message's header names its time.
#[derive(Clone, Copy)]
enum Header {
    Normal,
    /// A compressed timestamp header, with the time's low five bits.
    Compressed(u8),
}

const STAGE: usize = 32;

/// Writes the messages of one file, in order. [`write()`] and [`size()`] hand one to the source.
pub struct Writer<'a> {
    out: &'a mut dyn Out,
    options: Options,
    plan: Option<Plan>,
    stage: [u8; STAGE],
    staged: usize,
    data_crc: Crc,
    file_crc: Crc,
    written: u32,
    locals: Locals,
    last_timestamp: Option<Timestamp>,
    laps: u16,
    sessions: u16,
    failed: bool,
}

impl fmt::Debug for Writer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Writer").field("written", &self.written).finish_non_exhaustive()
    }
}

impl<'a> Writer<'a> {
    fn new(out: &'a mut dyn Out, options: Options, plan: Option<Plan>) -> Self {
        Self {
            out,
            options,
            plan,
            stage: [0; STAGE],
            staged: 0,
            data_crc: Crc::new(),
            file_crc: Crc::new(),
            written: 0,
            locals: Locals::new(),
            last_timestamp: None,
            laps: 0,
            sessions: 0,
            failed: false,
        }
    }

    /// Writes a `file_id`, which belongs first.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn file_id(&mut self, msg: &FileId) -> Result<(), Error> {
        self.fixed(msg, 0)
    }

    /// Writes a `device_info`.
    ///
    /// # Errors
    ///
    /// [`Error::StringTooLong`] for a product name over
    /// [`PRODUCT_NAME_MAX`](crate::PRODUCT_NAME_MAX) bytes, or see [`Error`].
    pub fn device_info(&mut self, msg: &DeviceInfo<'_>) -> Result<(), Error> {
        self.fixed(msg, 0)
    }

    /// Writes an `event`.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn event(&mut self, msg: &Event) -> Result<(), Error> {
        self.fixed(msg, 0)
    }

    /// Writes a `record`.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn record(&mut self, msg: &Record) -> Result<(), Error> {
        let t = msg.timestamp;
        let compressed = self.options.compressed_timestamps
            && self
                .last_timestamp
                .and_then(|last| t.fit().checked_sub(last.fit()))
                .is_some_and(|gap| gap < 32);
        let layout = Layout::Record { fields: msg.fields(), compressed };
        let defs = core::iter::once(RECORD_TIMESTAMP)
            .filter(move |_| !compressed)
            .chain(record_fields(msg.fields()));
        let header = if compressed {
            #[allow(clippy::cast_possible_truncation)]
            Header::Compressed((t.fit() & 0x1F) as u8)
        } else {
            Header::Normal
        };
        self.message(RECORD_GLOBAL, layout, defs, header, Some(t), |out| {
            if !compressed {
                out.u32(t.fit());
            }
            msg.encode(out);
        })
    }

    /// Writes a `lap`, numbered after the laps before it.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn lap(&mut self, msg: &Lap) -> Result<(), Error> {
        self.fixed(msg, next_index(self.laps)?)?;
        self.laps = self.laps.wrapping_add(1);
        Ok(())
    }

    /// Writes a `session`, numbered after the sessions before it.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn session(&mut self, msg: &Session) -> Result<(), Error> {
        self.fixed(msg, next_index(self.sessions)?)?;
        self.sessions = self.sessions.wrapping_add(1);
        Ok(())
    }

    /// Writes the `activity`, which belongs last.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn activity(&mut self, msg: &Activity) -> Result<(), Error> {
        self.fixed(msg, 0)
    }

    fn fixed<M: Message>(&mut self, msg: &M, index: u16) -> Result<(), Error> {
        let layout = Layout::Message { global: M::GLOBAL, fields: M::FIELDS };
        let defs = M::FIELDS.iter().copied();
        self.message(M::GLOBAL, layout, defs, Header::Normal, msg.timestamp(), |out| {
            msg.encode(out, index);
        })
    }

    /// Writes one data message; nothing is written unless all of it can be.
    fn message<I>(
        &mut self,
        global: u16,
        layout: Layout,
        defs: I,
        header: Header,
        timestamp: Option<Timestamp>,
        encode: impl Fn(&mut dyn FieldOut),
    ) -> Result<(), Error>
    where
        I: Iterator<Item = FieldDef> + Clone,
    {
        if self.failed {
            return Err(Error::Sink);
        }
        let mut check = Fields::new(defs.clone(), None);
        encode(&mut check);
        if check.too_long() {
            return Err(Error::StringTooLong);
        }

        let (local, define) = self.locals.find(layout);
        let count = u8::try_from(defs.clone().count()).map_err(|_| Error::TooLarge)?;
        let definition =
            if define { u32::from(count).saturating_mul(3).saturating_add(6) } else { 0 };
        self.reserve(definition.saturating_add(1).saturating_add(data_len(defs.clone())))?;
        self.locals.hold(local, layout);

        if define {
            let [g0, g1] = global.to_le_bytes();
            self.put(&[0x40 | local, 0, 0, g0, g1, count]);
            for f in defs.clone() {
                self.put(&[f.num, f.size, f.base]);
            }
        }
        match header {
            Header::Normal => self.put(&[local]),
            Header::Compressed(low) => self.put(&[0x80 | local << 5 | low]),
        }
        let mut fields = Fields::new(defs, Some(self));
        encode(&mut fields);
        fields.finish();
        self.flush();
        if self.failed {
            return Err(Error::Sink);
        }
        if let Some(t) = timestamp {
            self.last_timestamp = Some(t);
        }
        Ok(())
    }

    fn reserve(&mut self, size: u32) -> Result<(), Error> {
        let end = self.written.checked_add(size).ok_or(Error::TooLarge)?;
        match self.plan {
            Some(plan) if end > plan.data_size => Err(Error::SourceChanged),
            None if end > u32::MAX.saturating_sub(FRAMING) => Err(Error::TooLarge),
            _ => {
                self.written = end;
                Ok(())
            }
        }
    }

    fn flush(&mut self) {
        if let Some(bytes) = self.stage.get(..self.staged) {
            if !self.failed && !bytes.is_empty() && !self.out.write(bytes) {
                self.failed = true;
            }
        }
        self.staged = 0;
    }

    /// Ends the second pass: the file CRC, if the source wrote what the first pass sized.
    fn end(mut self) -> Result<u16, Error> {
        self.flush();
        if self.failed {
            return Err(Error::Sink);
        }
        match self.plan {
            Some(plan)
                if plan.data_size == self.written && plan.data_crc == self.data_crc.value() =>
            {
                Ok(self.file_crc.value())
            }
            _ => Err(Error::SourceChanged),
        }
    }
}

impl Put for Writer<'_> {
    fn put(&mut self, bytes: &[u8]) {
        self.data_crc.update(bytes);
        self.file_crc.update(bytes);
        for &byte in bytes {
            if let Some(slot) = self.stage.get_mut(self.staged) {
                *slot = byte;
                self.staged = self.staged.saturating_add(1);
            }
            if self.staged == STAGE {
                self.flush();
            }
        }
    }
}

fn next_index(count: u16) -> Result<u16, Error> {
    if count == u16::MAX {
        Err(Error::IndexFull)
    } else {
        Ok(count)
    }
}

#[cfg(test)]
mod tests;
