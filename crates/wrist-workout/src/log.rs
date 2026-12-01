//! Recording: samples held in RAM until a quad-word's worth, markers programmed at once, and
//! the ring's pages taken in turn.

use fit_encoder::SubSport;

use crate::flash::Flash;
use crate::format::{
    Channels, Entry, Header, Marker, FIRST_ENTRY, HEADER_QUAD, LAST_ENTRY, NO_READING, PAYLOAD,
    RETIRE_QUAD, TAG_PERIOD,
};
use crate::read::{self, page_state, Ending, Loc, PageState, Recovery, Summary};

/// Programs that may fail in a row before the log gives up on a call; each failure moves past
/// its quad-word.
const TRIES: u8 = 3;

/// Why the log refused a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    /// The flash failed, [`TRIES`] times in a row for a program.
    Flash(E),
    /// The region has no pages.
    NoPages,
    /// No room: the activity fills every page. Stop it; the stop always fits.
    Full,
    /// No activity is being recorded.
    NotRecording,
    /// An activity is being recorded already.
    Recording,
    /// A sample or pause while paused.
    Paused,
    /// A resume while running.
    Running,
    /// A time before one already recorded.
    TimeWentBack,
    /// A frame whose length is not its channels'.
    Frame,
    /// Channels this crate cannot record, a zone offset it cannot store, a sport or sub-sport
    /// of 255, FIT's "none", or lap swimming, which FIT needs pool lengths for.
    Unsupported,
}

/// How an activity starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Start {
    /// The wall clock now, Unix seconds.
    pub utc: u32,
    /// FIT's `sport`.
    pub sport: u8,
    /// FIT's `sub_sport`.
    pub sub_sport: u8,
    /// What each sample holds.
    pub channels: Channels,
    /// The local zone's offset from UTC in quarter hours, if known; not `i8::MIN`.
    pub zone_quarters: Option<i8>,
}

/// What of the activity being recorded flash holds for certain: what a reset now would leave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Durable {
    /// Seconds of samples programmed.
    pub samples: u32,
    /// The time, in seconds since the start, that recovery would close it at.
    pub end: u32,
}

#[derive(Clone, Copy, Debug)]
struct Recording {
    id: u32,
    first_page: u16,
    frame_len: u8,
    per_quad: u8,
    cursor: u32,
    running: bool,
    buf: [u8; PAYLOAD],
    frames: u8,
    durable: Durable,
}

impl Recording {
    /// Stands for an activity recovery is closing, so that taking a page spares its start.
    const fn guard(id: u32, first_page: u16) -> Self {
        Self {
            id,
            first_page,
            frame_len: 1,
            per_quad: 1,
            cursor: 0,
            running: false,
            buf: [0; PAYLOAD],
            frames: 0,
            durable: Durable { samples: 0, end: 0 },
        }
    }
}

/// The log on its flash, recording one activity at a time.
#[derive(Debug)]
pub struct Log<F: Flash> {
    f: F,
    n: u16,
    /// The page entries go in, and its sequence number.
    head: Option<(u16, u32)>,
    /// The next quad-word to program in the head page.
    pos: u16,
    next_id: u32,
    rec: Option<Recording>,
}

impl<F: Flash> Log<F> {
    /// Opens the log at boot: reads the ring and closes an activity a reset left open, at its
    /// last sample, taking the next page for it if the head is full and that page does not
    /// hold the activity's start. Returns what recovery found, with the close where it was
    /// programmed, if it was.
    ///
    /// # Errors
    ///
    /// [`Error::NoPages`] for an empty region. A failed close is not an error: the activity
    /// still reads as ending at its last sample.
    pub fn mount(mut f: F) -> Result<(Self, Recovery), Error<F::Error>> {
        let n = f.pages();
        if n == 0 {
            return Err(Error::NoPages);
        }
        let mut recovery = read::recover(&mut f);
        let head = recovery.next.zip(recovery.head_seq).map(|(at, seq)| (at.page, seq));
        let pos = recovery.next.map_or(FIRST_ENTRY, |at| at.quad);
        let mut log = Self { f, n, head, pos, next_id: recovery.next_id, rec: None };
        if let Some(open) = recovery.last.filter(|s| s.ending == Ending::Open) {
            // Placed as the activity's own entry would be: where `recovery.close` says, or on
            // the next page if the head is full, unless that page holds the activity's start.
            log.rec = Some(Recording::guard(open.header.id, open.at.page));
            let closed = Entry::Marker { marker: Marker::Closed, elapsed: open.duration };
            // Failing leaves it reading as ending at its last sample all the same.
            recovery.close = match (log.place(closed, false), log.head) {
                (Ok(()), Some((page, _))) => {
                    Some((Loc { page, quad: log.pos.saturating_sub(1) }, closed.encode()))
                }
                _ => None,
            };
            log.rec = None;
        }
        Ok((log, recovery))
    }

    /// The flash, given back.
    pub fn into_inner(self) -> F {
        self.f
    }

    /// The activity being recorded, by number.
    #[must_use]
    pub fn recording(&self) -> Option<u32> {
        self.rec.map(|r| r.id)
    }

    /// Seconds of samples held in RAM, not yet programmed: what a reset now would lose. Fewer
    /// than a quad-word holds, since the one that fills it programs it.
    #[must_use]
    pub fn buffered(&self) -> u8 {
        self.rec.map_or(0, |r| r.frames)
    }

    /// What of the activity being recorded flash holds.
    #[must_use]
    pub fn durable(&self) -> Option<Durable> {
        self.rec.map(|r| r.durable)
    }

    /// Every stored activity, oldest first.
    pub fn activities(&mut self, mut found: impl FnMut(&Summary)) {
        let recording = self.recording();
        read::list(&mut self.f, |s| {
            let mut s = *s;
            s.recording = Some(s.header.id) == recording;
            found(&s);
        });
    }

    /// The activity numbered `id`.
    pub fn find(&mut self, id: u32) -> Option<Summary> {
        let mut s = read::find(&mut self.f, id)?;
        s.recording = Some(id) == self.recording();
        Some(s)
    }

    /// The flash, to read: rendering a stored activity.
    pub fn flash(&mut self) -> &mut F {
        &mut self.f
    }

    /// Starts an activity at elapsed time 0, its timer running. Returns its number.
    ///
    /// # Errors
    ///
    /// [`Error::Recording`] if one is being recorded, [`Error::Unsupported`] for channels this
    /// crate cannot record, or the flash's.
    pub fn start(&mut self, start: Start) -> Result<u32, Error<F::Error>> {
        if self.rec.is_some() {
            return Err(Error::Recording);
        }
        let (Some(frame_len), Some(per_quad)) =
            (start.channels.frame_len(), start.channels.frames_per_quad())
        else {
            return Err(Error::Unsupported);
        };
        if start.zone_quarters == Some(i8::MIN)
            || start.sport == u8::MAX
            || start.sub_sport == u8::MAX
            || start.sub_sport == SubSport::LAP_SWIMMING.get()
        {
            return Err(Error::Unsupported);
        }
        let id = self.next_id;
        let header = Header {
            id,
            start_utc: start.utc,
            sport: start.sport,
            sub_sport: start.sub_sport,
            channels: start.channels,
            zone_quarters: start.zone_quarters,
        };
        if self.n == 1 && self.head.is_some() && self.pos.saturating_add(2) > LAST_ENTRY {
            // A header this near the end of the only page would leave its stop no room.
            self.advance()?;
        }
        self.place(Entry::Activity(header), true)?;
        let first_page = self.head.map_or(0, |(p, _)| p);
        self.next_id = read::next_id(Some(id));
        self.rec = Some(Recording {
            id,
            first_page,
            frame_len,
            per_quad,
            cursor: 0,
            running: true,
            buf: [0; PAYLOAD],
            frames: 0,
            durable: Durable::default(),
        });
        Ok(id)
    }

    /// Records the heart rate for the second at `elapsed`: `None` (or 255) for no reading.
    ///
    /// # Errors
    ///
    /// See [`Log::sample`].
    pub fn heart_rate(&mut self, elapsed: u32, bpm: Option<u8>) -> Result<(), Error<F::Error>> {
        self.sample(elapsed, &[bpm.unwrap_or(NO_READING)])
    }

    /// Records one second's frame at `elapsed` seconds since the start. A second after the last
    /// one's next is a gap, recorded as such; samples arrive once a second otherwise.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::Paused`], [`Error::Frame`] for a frame of the wrong
    /// length, [`Error::TimeWentBack`] for a second already recorded, [`Error::Full`] once the
    /// activity fills the log (stop it; the sample was not recorded), or the flash's.
    pub fn sample(&mut self, elapsed: u32, frame: &[u8]) -> Result<(), Error<F::Error>> {
        let r = self.rec.ok_or(Error::NotRecording)?;
        if !r.running {
            return Err(Error::Paused);
        }
        if frame.len() != usize::from(r.frame_len) {
            return Err(Error::Frame);
        }
        if elapsed < r.cursor {
            return Err(Error::TimeWentBack);
        }
        let next = elapsed.checked_add(1).ok_or(Error::TimeWentBack)?;
        if r.frames >= r.per_quad {
            self.flush()?;
        }
        if elapsed > r.cursor {
            self.marker(Marker::Sync, elapsed)?;
        }
        let r = self.rec.as_mut().ok_or(Error::NotRecording)?;
        let at = usize::from(r.frames).saturating_mul(usize::from(r.frame_len));
        if let Some(dst) = at.checked_add(frame.len()).and_then(|end| r.buf.get_mut(at..end)) {
            dst.copy_from_slice(frame);
        }
        r.frames = r.frames.saturating_add(1);
        r.cursor = next;
        if r.frames >= r.per_quad {
            if let Err(e) = self.flush() {
                // Not recorded after all. After a flash error it may have been.
                if let (true, Some(r)) = (matches!(e, Error::Full), self.rec.as_mut()) {
                    r.frames = r.frames.saturating_sub(1);
                    r.cursor = elapsed;
                }
                return Err(e);
            }
        }
        Ok(())
    }

    /// Programs the samples held in RAM now, rather than when a quad-word fills: before a
    /// planned reset, say. A partial quad-word costs the space of a full one.
    ///
    /// # Errors
    ///
    /// [`Error::Full`], or the flash's.
    pub fn flush(&mut self) -> Result<(), Error<F::Error>> {
        self.flush_with(true)
    }

    fn flush_with(&mut self, reserve: bool) -> Result<(), Error<F::Error>> {
        let Some(r) = self.rec else { return Ok(()) };
        if r.frames == 0 {
            return Ok(());
        }
        let entry = if r.frames >= r.per_quad {
            let first = r.cursor.saturating_sub(u32::from(r.frames));
            let tag = first.checked_rem(u32::from(TAG_PERIOD)).unwrap_or(0);
            Entry::FullSamples { tag: u8::try_from(tag).unwrap_or(0), bytes: r.buf }
        } else {
            Entry::Samples { count: r.frames, bytes: r.buf }
        };
        self.place(entry, reserve)?;
        if let Some(r) = self.rec.as_mut() {
            r.durable.samples = r.durable.samples.saturating_add(u32::from(r.frames));
            r.durable.end = r.cursor;
            (r.frames, r.buf) = (0, [0; PAYLOAD]);
        }
        Ok(())
    }

    /// Flushes, then programs `marker` at `elapsed`.
    fn marker(&mut self, marker: Marker, elapsed: u32) -> Result<(), Error<F::Error>> {
        self.timed(Entry::Marker { marker, elapsed }, elapsed, marker != Marker::Stop)
    }

    fn timed(&mut self, entry: Entry, elapsed: u32, reserve: bool) -> Result<(), Error<F::Error>> {
        let r = self.rec.ok_or(Error::NotRecording)?;
        if elapsed < r.cursor {
            return Err(Error::TimeWentBack);
        }
        self.flush()?;
        self.place(entry, reserve)?;
        if let Some(r) = self.rec.as_mut() {
            r.cursor = elapsed;
            r.durable.end = elapsed;
        }
        Ok(())
    }

    /// Pauses the timer at `elapsed`.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::Paused`], [`Error::TimeWentBack`], [`Error::Full`],
    /// or the flash's.
    pub fn pause(&mut self, elapsed: u32) -> Result<(), Error<F::Error>> {
        if !self.rec.ok_or(Error::NotRecording)?.running {
            return Err(Error::Paused);
        }
        self.marker(Marker::Pause, elapsed)?;
        if let Some(r) = self.rec.as_mut() {
            r.running = false;
        }
        Ok(())
    }

    /// Resumes the timer at `elapsed`.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::Running`], [`Error::TimeWentBack`], [`Error::Full`],
    /// or the flash's.
    pub fn resume(&mut self, elapsed: u32) -> Result<(), Error<F::Error>> {
        if self.rec.ok_or(Error::NotRecording)?.running {
            return Err(Error::Running);
        }
        self.marker(Marker::Resume, elapsed)?;
        if let Some(r) = self.rec.as_mut() {
            r.running = true;
        }
        Ok(())
    }

    /// Ends a lap at `elapsed`, running or paused.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::TimeWentBack`], [`Error::Full`], or the flash's.
    pub fn lap(&mut self, elapsed: u32) -> Result<(), Error<F::Error>> {
        self.marker(Marker::Lap, elapsed)
    }

    /// Notes that the wall clock was just stepped by `delta` seconds, at `elapsed`. Elapsed
    /// time comes from a clock that does not step, so durations are unchanged; rendering can
    /// place the activity by the clock before the step or after it.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::TimeWentBack`], [`Error::Full`], or the flash's.
    pub fn clock_step(&mut self, elapsed: u32, delta: i32) -> Result<(), Error<F::Error>> {
        self.timed(Entry::Clock { elapsed, delta }, elapsed, true)
    }

    /// Ends the activity at `elapsed`. Always ends it: the samples held in RAM and the stop
    /// fit in the room every other entry leaves, and if a flash error stops them the activity
    /// reads as ending at its last sample.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::TimeWentBack`] (the activity is still recorded), or
    /// the flash's for the stop.
    pub fn stop(&mut self, elapsed: u32) -> Result<(), Error<F::Error>> {
        let r = self.rec.ok_or(Error::NotRecording)?;
        if elapsed < r.cursor {
            return Err(Error::TimeWentBack);
        }
        // The reserve every other entry leaves holds these and the stop.
        let flushed = self.flush_with(false);
        if flushed.is_err() {
            if let Some(r) = self.rec.as_mut() {
                r.frames = 0;
            }
        }
        let placed = self.place(Entry::Marker { marker: Marker::Stop, elapsed }, false);
        self.rec = None;
        match (flushed, placed) {
            (_, Ok(())) => Ok(()),
            // Out of room only because the flash failed.
            (Err(Error::Flash(e)), Err(Error::Full)) => Err(Error::Flash(e)),
            (_, Err(e)) => Err(e),
        }
    }

    /// Whether the page after the head can be taken without erasing the recording's start.
    fn can_advance(&self) -> bool {
        let next = self.head.map_or(0, |(p, _)| next_page(p, self.n));
        self.rec.is_none_or(|r| r.first_page != next)
    }

    /// Programs `entry` in the next free quad-word, taking a new page when the head is full.
    /// With `reserve`, it leaves room for a partial quad-word of samples and a stop after it.
    fn place(&mut self, entry: Entry, reserve: bool) -> Result<(), Error<F::Error>> {
        let q = entry.encode();
        let mut failures = 0u8;
        let mut failed = None;
        // Out of room after a failed program: the flash's error says more than `Full`.
        let full = |failed: Option<F::Error>| failed.map_or(Error::Full, Error::Flash);
        loop {
            if self.head.is_none() || self.pos > LAST_ENTRY {
                match self.advance() {
                    Err(Error::Full) => return Err(full(failed)),
                    r => r?,
                }
            }
            let Some((page, _)) = self.head else { return Err(full(failed)) };
            // What reserve leaves: a partial quad-word of samples and the stop.
            if reserve && self.pos.saturating_add(2) > LAST_ENTRY && !self.can_advance() {
                return Err(full(failed));
            }
            let quad = self.pos;
            self.pos = quad.saturating_add(1);
            match self.f.program(page, quad, &q) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    failures = failures.saturating_add(1);
                    if failures >= TRIES {
                        return Err(Error::Flash(e));
                    }
                    failed = Some(e);
                }
            }
        }
    }

    /// Takes the page after the head: retires and erases it, dropping every activity with
    /// entries there, and writes its header.
    fn advance(&mut self) -> Result<(), Error<F::Error>> {
        if !self.can_advance() {
            return Err(Error::Full);
        }
        let next = self.head.map_or(0, |(p, _)| next_page(p, self.n));
        let seq = self.head.map_or(1, |(_, s)| s.saturating_add(1));
        if let (Some((head, _)), PageState::Valid { seq: old, .. }) =
            (self.head, page_state(&mut self.f, next))
        {
            // Programmed already by an erase a reset cut short, of this same page.
            let _ = self.f.program(head, RETIRE_QUAD, &Entry::Retire { seq: old }.encode());
        }
        // Even a page that reads blank: a program a reset cut short can read as erased and
        // still refuse another.
        self.f.erase(next).map_err(Error::Flash)?;
        let header = Entry::Page { seq, continuing: self.rec.map(|r| r.id) };
        self.f.program(next, HEADER_QUAD, &header.encode()).map_err(Error::Flash)?;
        self.head = Some((next, seq));
        self.pos = FIRST_ENTRY;
        Ok(())
    }
}

fn next_page(page: u16, n: u16) -> u16 {
    page.checked_add(1).and_then(|p| p.checked_rem(n)).unwrap_or(0)
}
