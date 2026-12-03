//! Fields beyond those the crate models: developer fields, and raw fields and messages.

use super::{Error, Header, Layout, Mask, Put, Shape, Writer};
use crate::developer::{
    Description, Dev, DevField, DevType, Developer, DeveloperDataId, Extra, ExtraRepr,
    FieldDescription, Handle, Kind, KindId, Repr, Summary, DEVELOPERS_MAX, DEVELOPER_FIELDS_MAX,
    SUMMARY_BYTES_MAX,
};
use crate::messages::{
    base, event, is_none, record_owns, Activity, DeviceInfo, Event, FieldDef, FileId, Hrv, Lap,
    LengthMsg, Message, Session, SetMsg, SportMsg, RECORD_GLOBAL, TIMESTAMP,
};
use crate::raw::{RawField, RawValue, RAW_FIELDS_MAX};
use crate::types::Timestamp;

/// Where a message's fields beyond its table come from.
#[derive(Clone, Copy)]
pub(super) enum Extras<'v> {
    /// Given with a record.
    Values(&'v [Extra<'v>]),
    /// A raw message's fields.
    Raw(&'v [RawField<'v>]),
    /// Set on the open lap or session.
    Staged(KindId),
}

/// The developers and fields a file has declared, and the values set on its open lap and
/// session.
#[derive(Clone, Debug)]
pub(super) struct DevTable {
    /// This file's identity, which its handles carry.
    pub(super) file: u32,
    /// Each developer's application ID, by `developer_data_index`.
    developers: [Option<[u8; 16]>; DEVELOPERS_MAX],
    /// Each field, with where its lap or session value is kept.
    fields: [Option<(Handle, usize)>; DEVELOPER_FIELDS_MAX],
    summary: [u8; SUMMARY_BYTES_MAX],
    summary_used: usize,
    /// The fields with a value set.
    staged: u32,
}

const MAX_FIELD: usize = u8::MAX as usize;

/// The identity of the next file, which no other live one shares unless 2^32 files have been
/// made since.
#[cfg(target_has_atomic = "32")]
fn next_file() -> u32 {
    use core::sync::atomic::{AtomicU32, Ordering};
    static NEXT_FILE: AtomicU32 = AtomicU32::new(0);
    NEXT_FILE.fetch_add(1, Ordering::Relaxed)
}

#[cfg(not(target_has_atomic = "32"))]
use self::next_file_in_critical_section as next_file;

/// The identity of the next file without compare-and-swap, taken in a critical section the
/// application provides.
#[cfg(any(test, not(target_has_atomic = "32")))]
fn next_file_in_critical_section() -> u32 {
    use core::cell::Cell;
    use critical_section::Mutex;
    static NEXT_FILE: Mutex<Cell<u32>> = Mutex::new(Cell::new(0));
    critical_section::with(|cs| {
        let next = NEXT_FILE.borrow(cs);
        let file = next.get();
        next.set(file.wrapping_add(1));
        file
    })
}

fn bit(slot: u8) -> u32 {
    1u32.checked_shl(u32::from(slot)).unwrap_or(0)
}

impl DevTable {
    /// A table for a file of its own identity.
    pub(super) fn new() -> Self {
        Self {
            file: next_file(),
            developers: [None; DEVELOPERS_MAX],
            fields: [None; DEVELOPER_FIELDS_MAX],
            summary: [0; SUMMARY_BYTES_MAX],
            summary_used: 0,
            staged: 0,
        }
    }

    /// Where `h`'s lap or session value is kept, if this file declared it.
    fn find(&self, h: Handle) -> Result<usize, Error> {
        match self.fields.get(usize::from(h.slot)) {
            Some(Some((held, at))) if *held == h => Ok(*at),
            _ => Err(Error::Undeclared),
        }
    }

    /// The declared fields `mask` holds, in order.
    fn each(&self, mask: u32) -> impl Iterator<Item = (Handle, usize)> + '_ {
        self.fields.iter().flatten().copied().filter(move |(h, _)| mask & bit(h.slot) != 0)
    }

    /// The bytes the fields `mask` holds take in a data message.
    pub(super) fn size(&self, mask: u32) -> u32 {
        self.each(mask).map(|(h, _)| u32::from(h.size)).sum()
    }

    /// Forgets the values set on the message of `kind` just written.
    pub(super) fn unstage(&mut self, kind: KindId) {
        for (h, _) in self.fields.iter().flatten() {
            if h.kind == kind {
                self.staged &= !bit(h.slot);
            }
        }
    }
}

/// The raw fields of a layout, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RawDefs {
    defs: [FieldDef; RAW_FIELDS_MAX],
    len: usize,
}

impl RawDefs {
    pub(super) const NONE: Self =
        Self { defs: [FieldDef { num: 0, size: 0, base: 0 }; RAW_FIELDS_MAX], len: 0 };

    pub(super) fn defs(&self) -> impl Iterator<Item = FieldDef> + Clone + '_ {
        self.defs.iter().take(self.len).copied()
    }
}

/// The raw fields `extras` holds.
fn raw_fields(extras: Extras<'_>) -> impl Iterator<Item = &RawField<'_>> {
    let (values, raw): (&[Extra<'_>], &[RawField<'_>]) = match extras {
        Extras::Values(values) => (values, &[]),
        Extras::Raw(raw) => (&[], raw),
        Extras::Staged(_) => (&[], &[]),
    };
    let given = values.iter().filter_map(|v| match &v.0 {
        ExtraRepr::Raw(f) => Some(f),
        ExtraRepr::Dev(..) => None,
    });
    given.chain(raw)
}

/// The raw fields a message carries, refusing any it cannot write.
pub(super) fn raw_defs(extras: Extras<'_>) -> Result<RawDefs, Error> {
    let mut out = RawDefs::NONE;
    for f in raw_fields(extras) {
        let owned = matches!(extras, Extras::Values(_)) && record_owns(f.num);
        if owned {
            return Err(Error::Reserved);
        }
        if out.defs().any(|d| d.num == f.num) {
            return Err(Error::Duplicate);
        }
        render_raw(f, &mut [0; MAX_FIELD])?;
        let def = FieldDef { num: f.num, size: f.size(), base: f.base.get() };
        *out.defs.get_mut(out.len).ok_or(Error::TooMany)? = def;
        out.len = out.len.saturating_add(1);
    }
    Ok(out)
}

/// A raw field's bytes, in `buf`.
fn render_raw<'b>(f: &RawField<'_>, buf: &'b mut [u8; MAX_FIELD]) -> Result<&'b [u8], Error> {
    let size = usize::from(f.size());
    let element = usize::from(f.base.size());
    let timestamp = f.num == TIMESTAMP && (f.base.get() != base::UINT32 || size != 4);
    if size == 0 || size.checked_rem(element) != Some(0) || timestamp {
        return Err(Error::OutOfRange);
    }
    let out = buf.get_mut(..size).unwrap_or_default();
    match f.value {
        RawValue::Number(le, _) => {
            for (o, b) in out.iter_mut().zip(le) {
                *o = b;
            }
        }
        RawValue::Str(s, _) => {
            let s = s.as_bytes();
            if s.contains(&0) {
                return Err(Error::OutOfRange);
            }
            if s.len() >= size {
                return Err(Error::StringTooLong);
            }
            for (o, &b) in out.iter_mut().zip(s.iter().chain(core::iter::repeat(&0))) {
                *o = b;
            }
        }
        RawValue::Bytes(b) => {
            // A string's first NUL ends it for readers.
            let cut_short = b.iter().skip_while(|&&b| b != 0).any(|&b| b != 0);
            if f.base.get() == base::STRING && cut_short {
                return Err(Error::OutOfRange);
            }
            out.copy_from_slice(b);
        }
    }
    if out.chunks(element).all(|value| is_none(f.base.get(), value)) {
        return Err(Error::OutOfRange);
    }
    Ok(out)
}

/// Global messages the encoder writes itself, and 0xFFFF, which is no message.
const RESERVED: [u16; 13] = [
    FileId::GLOBAL,
    DeviceInfo::GLOBAL,
    SportMsg::GLOBAL,
    RECORD_GLOBAL,
    LengthMsg::GLOBAL,
    SetMsg::GLOBAL,
    Hrv::GLOBAL,
    Lap::GLOBAL,
    Session::GLOBAL,
    Activity::GLOBAL,
    DeveloperDataId::GLOBAL,
    Description::GLOBAL,
    u16::MAX,
];
/// `event` messages for the timer, sessions, laps and the activity, which the encoder writes.
const RESERVED_EVENTS: [u8; 4] = [event::TIMER, event::SESSION, event::LAP, event::ACTIVITY];

/// The time a raw message's fields give it, refusing one the encoder writes itself.
fn raw_message_time(global: u16, fields: &[RawField<'_>]) -> Result<Option<Timestamp>, Error> {
    let value = |num: u8| {
        fields.iter().find(|f| f.num == num).and_then(|f| match f.value {
            RawValue::Number(le, _) => Some(le),
            RawValue::Str(..) | RawValue::Bytes(_) => None,
        })
    };
    let event = value(0).map(|[e, ..]| e);
    let reserved_event =
        global == Event::GLOBAL && event.is_none_or(|e| RESERVED_EVENTS.contains(&e));
    if RESERVED.contains(&global) || reserved_event {
        return Err(Error::Reserved);
    }
    let Some(field) = fields.iter().find(|f| f.num == TIMESTAMP) else { return Ok(None) };
    let mut buf = [0; MAX_FIELD];
    let le = <[u8; 4]>::try_from(render_raw(field, &mut buf)?).map_err(|_| Error::OutOfRange)?;
    Ok(Some(Timestamp::from_fit(u32::from_le_bytes(le))))
}

/// `value` as `h`'s bytes, in `buf`.
fn render<'b>(h: Handle, value: Repr<'_>, buf: &'b mut [u8; MAX_FIELD]) -> Result<&'b [u8], Error> {
    let out = buf.get_mut(..usize::from(h.size)).unwrap_or_default();
    match value {
        Repr::Number(le) => {
            for (o, b) in out.iter_mut().zip(le) {
                *o = b;
            }
        }
        Repr::Str(s) => {
            let s = s.as_bytes();
            if s.contains(&0) {
                return Err(Error::OutOfRange);
            }
            if s.len() >= out.len() {
                return Err(Error::StringTooLong);
            }
            out.fill(0);
            for (o, &b) in out.iter_mut().zip(s) {
                *o = b;
            }
        }
    }
    if is_none(h.base, out) {
        return Err(Error::OutOfRange);
    }
    Ok(out)
}

impl Writer<'_> {
    /// Declares a developer, writing its `developer_data_id`; its fields are then described
    /// with [`Writer::declare`]. The first is `developer_data_index` 0, the next 1, and so on.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfOrder`] outside the activity, [`Error::Duplicate`] for an application
    /// declared already, [`Error::TooMany`] past [`DEVELOPERS_MAX`]; see [`Error`].
    pub fn developer(&mut self, developer: &Developer) -> Result<Dev, Error> {
        self.st.act.open()?;
        let app = developer.application_id();
        let held = &self.st.dev.developers;
        if held.iter().flatten().any(|a| *a == app) {
            return Err(Error::Duplicate);
        }
        let index = held.iter().position(Option::is_none).ok_or(Error::TooMany)?;
        let index = u8::try_from(index).map_err(|_| Error::TooMany)?;
        self.fixed(&developer.message(index), 0)?;
        if let Some(d) = self.st.dev.developers.get_mut(usize::from(index)) {
            *d = Some(app);
        }
        Ok(Dev { index, file: self.st.dev.file })
    }

    /// Declares a developer field, writing its `field_description`; the handle then gives it
    /// values.
    ///
    /// ```
    /// use fit_encoder::*;
    ///
    /// # let start = Timestamp::from_unix(1_764_590_400).unwrap();
    /// # let mut buf = [0u8; 1024];
    /// # let mut file = OnePass::new(SliceSink::new(&mut buf), Options::new()).unwrap();
    /// # let mut w = file.writer();
    /// # w.start(start, &Device::new(Manufacturer::DEVELOPMENT, 1)).unwrap();
    /// let app = w.developer(&Developer::new([7; 16])).unwrap();
    /// let smo2: RecordField<u8> = w.declare(&app.field(0, "SmO2").units("%")).unwrap();
    /// let note: SessionField<str> = w.declare(&app.string(1, "Note", 31)).unwrap();
    /// # let _ = (smo2, note);
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::OutOfOrder`] outside the activity; [`Error::Undeclared`] for a developer this
    /// file did not declare; [`Error::Duplicate`] for a number the developer used already;
    /// [`Error::TooMany`] past [`DEVELOPER_FIELDS_MAX`] fields, or past
    /// [`SUMMARY_BYTES_MAX`] for lap and session fields; [`Error::OutOfRange`] for an empty
    /// name, a scale of 0, or a string of no length; [`Error::StringTooLong`] for a name or
    /// units too long.
    pub fn declare<T: DevType + ?Sized, K: Kind>(
        &mut self,
        d: &FieldDescription<'_, T, K>,
    ) -> Result<DevField<T, K>, Error> {
        self.st.act.open()?;
        let table = &self.st.dev;
        let declared = table.developers.get(usize::from(d.dev.index)).is_some_and(Option::is_some);
        if !declared || d.dev.file != table.file {
            return Err(Error::Undeclared);
        }
        let shortest = if T::BASE == base::STRING { 2 } else { 1 };
        if d.name.is_empty() || d.scale == Some(0) || d.size < shortest {
            return Err(Error::OutOfRange);
        }
        if table.fields.iter().flatten().any(|(h, _)| h.dev == d.dev.index && h.num == d.num) {
            return Err(Error::Duplicate);
        }
        let slot = table.fields.iter().position(Option::is_none).ok_or(Error::TooMany)?;
        let at = table.summary_used;
        let used = match K::KIND {
            KindId::Record => at,
            KindId::Lap | KindId::Session => at.saturating_add(usize::from(d.size)),
        };
        if used > SUMMARY_BYTES_MAX {
            return Err(Error::TooMany);
        }
        let handle = Handle {
            slot: u8::try_from(slot).map_err(|_| Error::TooMany)?,
            dev: d.dev.index,
            num: d.num,
            base: T::BASE,
            size: d.size,
            kind: K::KIND,
            file: table.file,
        };
        let msg = Description {
            handle,
            name: d.name,
            units: d.units,
            scale: d.scale,
            offset: d.offset,
            native: d.native,
        };
        self.fixed(&msg, 0)?;
        if let Some(f) = self.st.dev.fields.get_mut(slot) {
            *f = Some((msg.handle, at));
        }
        self.st.dev.summary_used = used;
        Ok(DevField::new(msg.handle))
    }

    /// Gives the open lap or session the value of one of its developer fields, written when it
    /// ends. A field given again keeps the last value; one not given is left out.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfOrder`] outside a session; [`Error::Undeclared`] for a field this file
    /// did not declare; [`Error::OutOfRange`] or [`Error::StringTooLong`] for a value its
    /// field cannot hold.
    pub fn developer_value<T: DevType + ?Sized, K: Summary>(
        &mut self,
        field: &DevField<T, K>,
        value: T::Value<'_>,
    ) -> Result<(), Error> {
        self.st.act.in_session()?;
        let h = field.handle;
        let at = self.st.dev.find(h)?;
        let mut buf = [0; MAX_FIELD];
        let bytes = render(h, T::encode(value).0, &mut buf)?;
        let end = at.saturating_add(bytes.len());
        if let Some(kept) = self.st.dev.summary.get_mut(at..end) {
            kept.copy_from_slice(bytes);
        }
        self.st.dev.staged |= bit(h.slot);
        Ok(())
    }

    /// The developer fields a message carries, refusing any value it cannot write.
    pub(super) fn dev_fields(&self, extras: Extras<'_>) -> Result<u32, Error> {
        let table = &self.st.dev;
        match extras {
            Extras::Staged(kind) => Ok(table
                .each(table.staged)
                .filter(|(h, _)| h.kind == kind)
                .map(|(h, _)| bit(h.slot))
                .sum()),
            Extras::Raw(_) => Ok(0),
            Extras::Values(values) => {
                let mut mask = 0;
                for v in values {
                    let ExtraRepr::Dev(h, value) = v.0 else { continue };
                    table.find(h)?;
                    if mask & bit(h.slot) != 0 {
                        return Err(Error::Duplicate);
                    }
                    render(h, value.0, &mut [0; MAX_FIELD])?;
                    mask |= bit(h.slot);
                }
                Ok(mask)
            }
        }
    }

    /// Writes a message the crate does not model, global message `global` with `fields`, as
    /// its layout: the explicit way to add what the encoder does not write.
    ///
    /// It may not be one the encoder writes itself or derives from what it writes: `file_id`,
    /// `device_info`, `sport`, `record`, `length`, `set`, `hrv`, `lap`, `session`, `activity`,
    /// `developer_data_id`, `field_description`, or an `event` for the timer, a session, a lap
    /// or the activity, or one with no `event`. Extra record fields go with
    /// [`Writer::record_with`]. A `timestamp` (253) must be a `uint32` no earlier than the last
    /// time written, and moves the activity on to it.
    ///
    /// ```
    /// use fit_encoder::*;
    ///
    /// # let start = Timestamp::from_unix(1_764_590_400).unwrap();
    /// # let mut buf = [0u8; 1024];
    /// # let mut file = OnePass::new(SliceSink::new(&mut buf), Options::new()).unwrap();
    /// # let mut w = file.writer();
    /// # w.start(start, &Device::new(Manufacturer::DEVELOPMENT, 1)).unwrap();
    /// # w.session(start, Sport::CYCLING, SubSport::ROAD).unwrap();
    /// // An event (21): rear_gear_change (43), a marker (3), rear gear 7 with 28 teeth.
    /// let t = RawField::number(253, start.checked_add(5).unwrap().fit());
    /// w.raw_message(21, &[t, RawField::enumeration(0, 43), RawField::enumeration(1, 3),
    ///     RawField::number(11, 7u8), RawField::number(12, 28u8)]).unwrap();
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Reserved`] for a message the encoder writes; [`Error::OutOfOrder`] outside
    /// the activity; [`Error::TimeWentBack`] for a time before one already written;
    /// [`Error::Duplicate`] for a field given twice; [`Error::TooMany`] past
    /// [`RAW_FIELDS_MAX`] fields; [`Error::OutOfRange`] or [`Error::StringTooLong`] for a
    /// value its field cannot hold.
    pub fn raw_message(&mut self, global: u16, fields: &[RawField<'_>]) -> Result<(), Error> {
        let t = raw_message_time(global, fields)?;
        let now = self.st.act.now();
        self.st.act.started(t.unwrap_or(now))?;
        self.endable(t.unwrap_or(now), self.st.laps, self.st.sessions)?;
        let shape = Shape::Message { fields: &[], keep: Mask::ALL };
        let layout = Layout { global, shape, raw: RawDefs::NONE, dev: 0 };
        let none = core::iter::empty();
        self.message(layout, none, Header::Normal, t, Extras::Raw(fields), |_| {})?;
        if let Some(t) = t {
            self.st.act.move_to(t);
        }
        Ok(())
    }

    /// The raw values of a data message, checked already by [`raw_defs`].
    pub(super) fn put_raw_fields(&mut self, extras: Extras<'_>) {
        for f in raw_fields(extras) {
            let mut buf = [0; MAX_FIELD];
            self.put(render_raw(f, &mut buf).unwrap_or_default());
        }
    }

    /// The developer part of a definition.
    pub(super) fn put_dev_definitions(&mut self, mask: u32) {
        #[allow(clippy::cast_possible_truncation, reason = "at most 32 fields")]
        self.put(&[mask.count_ones() as u8]);
        for slot in 0..DEVELOPER_FIELDS_MAX {
            let Some(Some((h, _))) = self.st.dev.fields.get(slot).copied() else { continue };
            if mask & bit(h.slot) != 0 {
                self.put(&[h.num, h.size, h.dev]);
            }
        }
    }

    /// The developer values of a data message, checked already by [`Writer::dev_fields`].
    pub(super) fn put_dev_fields(&mut self, extras: Extras<'_>, mask: u32) {
        for slot in 0..DEVELOPER_FIELDS_MAX {
            let Some(Some((h, at))) = self.st.dev.fields.get(slot).copied() else { continue };
            if mask & bit(h.slot) == 0 {
                continue;
            }
            let mut buf = [0; MAX_FIELD];
            let bytes = match extras {
                Extras::Staged(_) => {
                    let end = at.saturating_add(usize::from(h.size));
                    let kept = self.st.dev.summary.get(at..end).unwrap_or_default();
                    let out = buf.get_mut(..kept.len()).unwrap_or_default();
                    out.copy_from_slice(kept);
                    &*out
                }
                Extras::Raw(_) => &[],
                Extras::Values(values) => values
                    .iter()
                    .find_map(|v| match v.0 {
                        ExtraRepr::Dev(vh, value) if vh == h => Some(value),
                        ExtraRepr::Dev(..) | ExtraRepr::Raw(_) => None,
                    })
                    .and_then(|value| render(h, value.0, &mut buf).ok())
                    .unwrap_or_default(),
            };
            self.put(bytes);
        }
    }
}

#[cfg(test)]
mod tests;
