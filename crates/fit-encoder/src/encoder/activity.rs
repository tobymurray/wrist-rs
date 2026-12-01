//! An activity as timed calls: the encoder writes the summaries, numbers and counts.

use super::{check, Error, Writer};
use crate::messages::{Activity, Device, Event, FileId, Lap, Record, Session};
use crate::types::{FileType, Sport, SubSport, Timestamp};

/// Heart rates seen while the timer ran.
#[derive(Clone, Copy, Debug, Default)]
struct HeartRate {
    sum: u64,
    count: u32,
    max: u8,
}

impl HeartRate {
    fn add(&mut self, bpm: u8) {
        self.sum = self.sum.saturating_add(u64::from(bpm));
        self.count = self.count.saturating_add(1);
        self.max = self.max.max(bpm);
    }

    /// Average and maximum, the average rounded half up; `None` without a sample.
    fn summary(self) -> Option<(u8, u8)> {
        let count = u64::from(self.count);
        let avg = self.sum.saturating_add(count / 2).checked_div(count)?;
        Some((u8::try_from(avg).unwrap_or(u8::MAX), self.max))
    }
}

/// A lap or session that has started and not yet ended.
#[derive(Clone, Copy, Debug)]
struct Open {
    start: Timestamp,
    /// The timer's seconds at `start`.
    timer: u32,
    heart_rate: HeartRate,
}

impl Open {
    const fn new(start: Timestamp, timer: u32) -> Self {
        Self { start, timer, heart_rate: HeartRate { sum: 0, count: 0, max: 0 } }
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
    let mut msg = Lap::new(lap.start, end, ms(elapsed), ms(timer.saturating_sub(lap.timer)))
        .sport(session.sport, session.sub_sport);
    if let Some((avg, max)) = lap.heart_rate.summary() {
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
        if first {
            self.raw_event(Event::timer_start(t))?;
            let act = &mut self.st.act;
            (act.since, act.running) = (t, true);
        }
        self.close_session(t)?;
        let timer = self.st.act.timer_at(t);
        self.st.act.session = Some(OpenSession {
            span: Open::new(t, timer),
            sport,
            sub_sport,
            first_lap: self.st.laps,
            lap: Open::new(t, timer),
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
        self.raw_record(*record)?;
        let act = &mut self.st.act;
        act.now = t;
        if let (true, Some(s), Some(bpm)) = (act.running, act.session.as_mut(), record.bpm()) {
            s.span.heart_rate.add(bpm);
            s.lap.heart_rate.add(bpm);
        }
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
        self.raw_lap(&lap)?;
        let act = &mut self.st.act;
        act.now = t;
        if let Some(s) = act.session.as_mut() {
            s.lap = Open::new(t, timer);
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
        let timer = self.st.act.timer_at(t);
        let sessions = self.st.sessions.saturating_add(1);
        let mut activity = Activity::new(t, ms(timer)).sessions(sessions);
        if let Some(offset) = self.st.options.utc_offset {
            activity = activity.utc_offset(offset);
        }
        check(&activity)?;
        self.check_session(t)?;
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
        let mut session =
            Session::new(s.span.start, t, ms(elapsed), ms(timer.saturating_sub(s.span.timer)))
                .sport(s.sport, s.sub_sport)
                .laps(s.first_lap, laps);
        if let Some((avg, max)) = s.span.heart_rate.summary() {
            session = session.heart_rate(avg, max);
        }
        Some((lap, session))
    }

    fn check_session(&self, t: Timestamp) -> Result<(), Error> {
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
