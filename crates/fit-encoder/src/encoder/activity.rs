//! An activity as timed calls: the encoder writes the summaries, numbers and counts.

use super::{check, next_index, Error, Writer};
use crate::messages::{Activity, Device, Event, FileId, Lap, Record, Session, Totals};
use crate::types::{FileType, Position, Sport, SubSport, Timestamp};

/// Samples of one unsigned field.
#[derive(Clone, Copy, Debug, Default)]
struct Stat {
    sum: u64,
    count: u32,
    max: u32,
}

impl Stat {
    fn add(&mut self, v: u32) {
        self.sum = self.sum.saturating_add(u64::from(v));
        self.count = self.count.saturating_add(1);
        self.max = self.max.max(v);
    }

    /// The average, rounded half up, and the maximum; `None` without a sample.
    fn summary(self) -> Option<(u32, u32)> {
        let count = u64::from(self.count);
        let avg = self.sum.saturating_add(count / 2).checked_div(count)?;
        Some((u32::try_from(avg).unwrap_or(u32::MAX), self.max))
    }

    fn summary_u8(self) -> (Option<u8>, Option<u8>) {
        let s = self.summary();
        (s.and_then(|(a, _)| u8::try_from(a).ok()), s.and_then(|(_, m)| u8::try_from(m).ok()))
    }

    fn summary_u16(self) -> (Option<u16>, Option<u16>) {
        let s = self.summary();
        (s.and_then(|(a, _)| u16::try_from(a).ok()), s.and_then(|(_, m)| u16::try_from(m).ok()))
    }
}

/// Temperatures: their average, rounded half away from zero, and maximum.
#[derive(Clone, Copy, Debug, Default)]
struct Temperatures {
    sum: i64,
    count: u32,
    max: Option<i8>,
}

impl Temperatures {
    fn add(&mut self, v: i8) {
        self.sum = self.sum.saturating_add(i64::from(v));
        self.count = self.count.saturating_add(1);
        self.max = Some(self.max.map_or(v, |m| m.max(v)));
    }

    fn average(self) -> Option<i8> {
        let count = i64::from(self.count);
        let half = count / 2;
        let sum = if self.sum.is_negative() {
            self.sum.saturating_sub(half)
        } else {
            self.sum.saturating_add(half)
        };
        i8::try_from(sum.checked_div(count)?).ok()
    }
}

/// What a lap or session has seen of its records.
#[derive(Clone, Copy, Debug, Default)]
struct Seen {
    heart_rate: Stat,
    cadence: Stat,
    power: Stat,
    max_speed: Option<u16>,
    temperature: Temperatures,
    /// The last distance before the start, which distances in it count from.
    distance_before: Option<u32>,
    /// The distance at the start, the last before it or else the first in it, and the last;
    /// none until a record in it has a distance.
    distance: Option<(u32, u32)>,
    /// Climbed and descended, in fifths of a metre, and whether there was a change to count.
    ascent: u32,
    descent: u32,
    climbed: bool,
    start: Option<Position>,
    end: Option<Position>,
    north_east: Option<(i32, i32)>,
    south_west: Option<(i32, i32)>,
}

impl Seen {
    fn new(distance_before: Option<u32>) -> Self {
        Self { distance_before, ..Self::default() }
    }

    fn add(&mut self, r: &Record, running: bool, last_altitude: Option<u16>) {
        if let Some(p) = r.position {
            let (lat, long) = p.semicircles();
            self.start.get_or_insert(p);
            self.end = Some(p);
            let (north, east) = self.north_east.unwrap_or((lat, long));
            let (south, west) = self.south_west.unwrap_or((lat, long));
            self.north_east = Some((north.max(lat), east.max(long)));
            self.south_west = Some((south.min(lat), west.min(long)));
        }
        if let Some(d) = r.distance {
            let base = self.distance.map_or(self.distance_before.unwrap_or(d), |(base, _)| base);
            self.distance = Some((base, d));
        }
        if let (Some(a), Some(last)) = (r.altitude, last_altitude) {
            self.ascent = self.ascent.saturating_add(u32::from(a.saturating_sub(last)));
            self.descent = self.descent.saturating_add(u32::from(last.saturating_sub(a)));
            self.climbed = true;
        }
        if !running {
            return;
        }
        if let Some(v) = r.heart_rate {
            self.heart_rate.add(u32::from(v));
        }
        if let Some(v) = r.cadence {
            self.cadence.add(u32::from(v));
        }
        if let Some(v) = r.power {
            self.power.add(u32::from(v));
        }
        if let Some(v) = r.speed {
            self.max_speed = Some(self.max_speed.map_or(v, |m| m.max(v)));
        }
        if let Some(v) = r.temperature {
            self.temperature.add(v);
        }
    }

    /// The totals over `timer` seconds of running, with a value its field cannot hold left as
    /// none.
    fn totals(&self, timer: u32) -> Totals {
        let distance = self.distance.map(|(base, last)| last.saturating_sub(base));
        let avg_speed = distance.and_then(|d| {
            let t = u64::from(timer);
            let mm_per_s = (u64::from(d) * 10).saturating_add(t / 2).checked_div(t)?;
            u16::try_from(mm_per_s).ok().filter(|&v| v != u16::MAX)
        });
        let metres = |fifths: u32| {
            u16::try_from(fifths.saturating_add(2) / 5).ok().filter(|&v| v != u16::MAX)
        };
        let corner =
            |c: Option<(i32, i32)>| c.and_then(|(lat, long)| Position::from_semicircles(lat, long));
        let (avg_cadence, max_cadence) = self.cadence.summary_u8();
        let (avg_power, max_power) = self.power.summary_u16();
        Totals {
            start: self.start,
            end: self.end,
            north_east: corner(self.north_east),
            south_west: corner(self.south_west),
            distance,
            avg_speed,
            max_speed: self.max_speed,
            avg_cadence,
            max_cadence,
            avg_power,
            max_power,
            ascent: self.climbed.then(|| metres(self.ascent)).flatten(),
            descent: self.climbed.then(|| metres(self.descent)).flatten(),
            avg_temperature: self.temperature.average(),
            max_temperature: self.temperature.max,
        }
    }
}

/// A lap or session that has started and not yet ended.
#[derive(Clone, Copy, Debug)]
struct Open {
    start: Timestamp,
    /// The timer's seconds at `start`.
    timer: u32,
    seen: Seen,
}

impl Open {
    fn new(start: Timestamp, timer: u32, distance: Option<u32>) -> Self {
        Self { start, timer, seen: Seen::new(distance) }
    }
}

#[derive(Clone, Copy, Debug)]
struct OpenSession {
    span: Open,
    sport: Sport,
    sub_sport: SubSport,
    first_lap: u16,
    lap: Open,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    NotStarted,
    Started,
    Ended,
}

/// Where the activity is.
#[derive(Clone, Copy, Debug)]
pub(super) struct Act {
    phase: Phase,
    /// The latest time written.
    now: Timestamp,
    /// The timer's seconds up to `since`, and whether it has run since then.
    timer: u32,
    since: Timestamp,
    running: bool,
    session: Option<OpenSession>,
    devices: u8,
    /// The last distance and altitude any record gave.
    distance: Option<u32>,
    altitude: Option<u16>,
}

impl Act {
    pub(super) const fn new() -> Self {
        let zero = Timestamp::from_fit(0);
        Self {
            phase: Phase::NotStarted,
            now: zero,
            timer: 0,
            since: zero,
            running: false,
            session: None,
            devices: 0,
            distance: None,
            altitude: None,
        }
    }

    pub(super) fn ended(&self) -> bool {
        self.phase == Phase::Ended
    }

    /// The timer's seconds at `t`, which is no earlier than `since`.
    fn timer_at(&self, t: Timestamp) -> u32 {
        let running = if self.running { t.fit().saturating_sub(self.since.fit()) } else { 0 };
        self.timer.saturating_add(running)
    }

    fn started(&self, t: Timestamp) -> Result<(), Error> {
        if self.phase != Phase::Started {
            return Err(Error::OutOfOrder);
        }
        if t < self.now {
            return Err(Error::TimeWentBack);
        }
        Ok(())
    }
}

/// Seconds as FIT's milliseconds; too many is out of range.
fn ms(seconds: u32) -> u32 {
    seconds.saturating_mul(1000)
}

fn lap_message(lap: &Open, end: Timestamp, timer: u32, session: &OpenSession) -> Lap {
    let elapsed = end.fit().saturating_sub(lap.start.fit());
    let timer = timer.saturating_sub(lap.timer);
    let mut msg = Lap::new(lap.start, end, ms(elapsed), ms(timer))
        .sport(session.sport, session.sub_sport)
        .totals(lap.seen.totals(timer));
    if let (Some(avg), Some(max)) = lap.seen.heart_rate.summary_u8() {
        msg = msg.heart_rate(avg, max);
    }
    msg
}

impl Writer<'_> {
    /// Starts the activity at `t`, recorded by `creator`. The timer starts with the first
    /// session.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfOrder`] if it has started already; see [`Error`].
    pub fn start(&mut self, t: Timestamp, creator: &Device<'_>) -> Result<(), Error> {
        if self.st.act.phase != Phase::NotStarted {
            return Err(Error::OutOfOrder);
        }
        let mut id = FileId::new(FileType::ACTIVITY, creator.manufacturer, creator.product, t);
        if let Some(serial) = creator.serial_number {
            id = id.serial_number(serial);
        }
        let info = creator.info(t, 0);
        check(&id)?;
        check(&info)?;
        self.endable(t, 0, 0)?;
        self.raw_file_id(&id)?;
        self.raw_device_info(&info)?;
        let act = &mut self.st.act;
        act.phase = Phase::Started;
        (act.now, act.since, act.running, act.timer) = (t, t, false, 0);
        Ok(())
    }

    /// Writes a sensor the activity used, as the next `device_index` after the creator's.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfOrder`] outside the activity, [`Error::IndexFull`] after 254 sensors; see
    /// [`Error`].
    pub fn device(&mut self, device: &Device<'_>) -> Result<(), Error> {
        let now = self.st.act.now;
        self.st.act.started(now)?;
        let index = self.st.act.devices.checked_add(1).filter(|&i| i != u8::MAX);
        let index = index.ok_or(Error::IndexFull)?;
        self.raw_device_info(&device.info(now, index))?;
        self.st.act.devices = index;
        Ok(())
    }

    /// Starts a session of `sport` at `t`, ending the one before it there: the next leg of a
    /// multisport activity, or a transition between legs.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn session(
        &mut self,
        t: Timestamp,
        sport: Sport,
        sub_sport: SubSport,
    ) -> Result<(), Error> {
        self.st.act.started(t)?;
        if sport.get() == u8::MAX || sub_sport.get() == u8::MAX {
            return Err(Error::OutOfRange);
        }
        let first = self.st.act.session.is_none();
        let closed = u16::from(!first);
        let (laps, sessions) = (self.st.laps, self.st.sessions);
        self.endable(t, laps.saturating_add(closed), sessions.saturating_add(closed))?;
        if first {
            self.raw_event(Event::timer_start(t))?;
            let act = &mut self.st.act;
            (act.since, act.running) = (t, true);
        }
        self.close_session(t)?;
        let (timer, distance) = (self.st.act.timer_at(t), self.st.act.distance);
        self.st.act.session = Some(OpenSession {
            span: Open::new(t, timer, distance),
            sport,
            sub_sport,
            first_lap: self.st.laps,
            lap: Open::new(t, timer, distance),
        });
        self.st.act.now = t;
        Ok(())
    }

    /// Writes a record in the current session. Records while the timer is paused are written
    /// but left out of the summaries.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfOrder`] outside a session; see [`Error`].
    pub fn record(&mut self, record: &Record) -> Result<(), Error> {
        let t = record.timestamp;
        self.st.act.started(t)?;
        if self.st.act.session.is_none() {
            return Err(Error::OutOfOrder);
        }
        self.endable(t, self.st.laps, self.st.sessions)?;
        self.raw_record(*record)?;
        let act = &mut self.st.act;
        act.now = t;
        if let Some(s) = act.session.as_mut() {
            s.span.seen.add(record, act.running, act.altitude);
            s.lap.seen.add(record, act.running, act.altitude);
        }
        act.distance = record.distance.or(act.distance);
        act.altitude = record.altitude.or(act.altitude);
        Ok(())
    }

    /// Ends the current lap at `t` and starts the next.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfOrder`] outside a session; see [`Error`].
    pub fn lap(&mut self, t: Timestamp) -> Result<(), Error> {
        self.st.act.started(t)?;
        let Some(session) = self.st.act.session else { return Err(Error::OutOfOrder) };
        let timer = self.st.act.timer_at(t);
        let lap = lap_message(&session.lap, t, timer, &session);
        check(&lap)?;
        self.endable(t, self.st.laps.saturating_add(1), self.st.sessions)?;
        self.raw_lap(&lap)?;
        let act = &mut self.st.act;
        act.now = t;
        if let Some(s) = act.session.as_mut() {
            s.lap = Open::new(t, timer, act.distance);
        }
        Ok(())
    }

    /// Pauses the timer at `t`.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfOrder`] before the first session or if it is paused already; see
    /// [`Error`].
    pub fn pause(&mut self, t: Timestamp) -> Result<(), Error> {
        self.st.act.started(t)?;
        if !self.st.act.running {
            return Err(Error::OutOfOrder);
        }
        self.endable(t, self.st.laps, self.st.sessions)?;
        self.raw_event(Event::timer_stop(t))?;
        let act = &mut self.st.act;
        (act.timer, act.since, act.running, act.now) = (act.timer_at(t), t, false, t);
        Ok(())
    }

    /// Resumes the timer at `t`.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfOrder`] before the first session or if it is running; see [`Error`].
    pub fn resume(&mut self, t: Timestamp) -> Result<(), Error> {
        self.st.act.started(t)?;
        if self.st.act.running || self.st.act.session.is_none() {
            return Err(Error::OutOfOrder);
        }
        self.endable(t, self.st.laps, self.st.sessions)?;
        self.raw_event(Event::timer_start(t))?;
        let act = &mut self.st.act;
        (act.since, act.running, act.now) = (t, true, t);
        Ok(())
    }

    /// Ends the activity at `t`: the timer stops, and the last lap, the last session and the
    /// activity are written.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfOrder`] if no session has started; see [`Error`].
    pub fn end(&mut self, t: Timestamp) -> Result<(), Error> {
        self.st.act.started(t)?;
        if self.st.act.session.is_none() {
            return Err(Error::OutOfOrder);
        }
        self.endable(t, self.st.laps, self.st.sessions)?;
        let timer = self.st.act.timer_at(t);
        let activity = self.activity(t);
        self.raw_event(Event::timer_stop_all(t))?;
        self.close_session(t)?;
        self.raw_activity(&activity)?;
        let act = &mut self.st.act;
        (act.timer, act.since, act.running, act.now, act.phase) =
            (timer, t, false, t, Phase::Ended);
        Ok(())
    }

    /// The open session's last lap and the session itself as they would end at `t`.
    fn closing(&self, t: Timestamp) -> Option<(Lap, Session)> {
        let s = self.st.act.session?;
        let timer = self.st.act.timer_at(t);
        let lap = lap_message(&s.lap, t, timer, &s);
        let elapsed = t.fit().saturating_sub(s.span.start.fit());
        let laps = self.st.laps.saturating_add(1).saturating_sub(s.first_lap);
        let running = timer.saturating_sub(s.span.timer);
        let mut session = Session::new(s.span.start, t, ms(elapsed), ms(running))
            .sport(s.sport, s.sub_sport)
            .laps(s.first_lap, laps)
            .totals(s.span.seen.totals(running));
        if let (Some(avg), Some(max)) = s.span.seen.heart_rate.summary_u8() {
            session = session.heart_rate(avg, max);
        }
        Some((lap, session))
    }

    /// The activity message as it would end at `t`.
    fn activity(&self, t: Timestamp) -> Activity {
        let timer = ms(self.st.act.timer_at(t));
        let activity = Activity::new(t, timer).sessions(self.st.sessions.saturating_add(1));
        match self.st.options.utc_offset {
            Some(offset) => activity.utc_offset(offset),
            None => activity,
        }
    }

    /// Refuses a call after which, with `laps` laps and `sessions` sessions written, the
    /// activity could not end at `t`.
    fn endable(&self, t: Timestamp, laps: u16, sessions: u16) -> Result<(), Error> {
        next_index(laps)?;
        next_index(sessions)?;
        check(&self.activity(t))?;
        if let Some((lap, session)) = self.closing(t) {
            check(&lap)?;
            check(&session)?;
        }
        Ok(())
    }

    /// Ends the open session, if any, at `t`.
    fn close_session(&mut self, t: Timestamp) -> Result<(), Error> {
        let Some((lap, session)) = self.closing(t) else { return Ok(()) };
        check(&lap)?;
        check(&session)?;
        self.raw_lap(&lap)?;
        self.raw_session(&session)?;
        self.st.act.session = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
