//! Recording: samples held in RAM until a quad-word's worth, markers programmed at once, and
//! the ring's pages taken in turn.

use fit_encoder::{Leg, Sport, SubSport, DURATION_SECONDS_MAX, LAPS_MAX};

use crate::flash::Flash;
use crate::format::ENTRIES_PER_PAGE;
use crate::format::{
    Channels, Entry, Header, Marker, Quad, FIRST_ENTRY, HEADER_COPY_QUAD, HEADER_QUAD, LAST_ENTRY,
    QUAD, RETIRE_LAST, RETIRE_MARKS, SAMPLE_BYTES, SAMPLE_TIME_LIMIT,
};
use crate::name::{Nonce, WorkoutId};
use crate::read::{
    self, page_state, read_quad, Ending, Lister, Loc, PageState, Recovery, Ring, Step, Summary,
    Walker,
};
use crate::record::{Plan, Recent};
use crate::sample::Sample;

/// The most pages a log may have: it keeps a count for each.
pub const MAX_PAGES: u16 = 64;

/// A page takes fewer scan steps than it has quad-words, so `u16::MAX` steps read every page.
const _: () = assert!(MAX_PAGES as u32 * crate::format::QUADS_PER_PAGE as u32 <= u16::MAX as u32);
// A recording fills the largest log before its seconds run out.
const _: () = assert!(
    MAX_PAGES as u64 * ENTRIES_PER_PAGE as u64 * SAMPLE_BYTES as u64 <= SAMPLE_TIME_LIMIT as u64
);

/// Programs that may fail in a row before the log gives up on a call; each failure moves past
/// its quad-word.
const TRIES: u8 = 3;

/// Why the log refused a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    /// The flash failed: for a program, on every try.
    Flash(E),
    /// The region has fewer than two pages: the page being erased needs another to hold its
    /// retire mark.
    TooFewPages,
    /// The region has more than [`MAX_PAGES`] pages.
    TooManyPages,
    /// No room: the activity fills every page. Stop it; the stop always fits.
    Full,
    /// No activity has that name.
    NoSuchActivity,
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
    /// Channels this crate cannot record, a zone offset it cannot store, a sport and sub-sport
    /// [`Leg::check`] refuses, a sample at [`crate::format::SAMPLE_TIME_LIMIT`] or later, an
    /// entry after [`DURATION_SECONDS_MAX`], or a lap past `LAPS_MAX - 1`, since the stop
    /// writes the last: what the FIT file could not hold.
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
    id: WorkoutId,
    first_page: u16,
    channels: Channels,
    frame_len: u8,
    per_quad: u8,
    cursor: u32,
    running: bool,
    buf: [u8; SAMPLE_BYTES],
    frames: u8,
    durable: Durable,
    laps: u16,
}

impl Recording {
    /// Stands for an activity recovery is closing, so that taking a page spares its start.
    const fn guard(id: WorkoutId, first_page: u16) -> Self {
        Self {
            id,
            first_page,
            channels: Channels::HEART_RATE,
            frame_len: 1,
            per_quad: 1,
            cursor: 0,
            running: false,
            buf: [0; SAMPLE_BYTES],
            frames: 0,
            durable: Durable { samples: 0, end: 0 },
            laps: 0,
        }
    }
}

/// That the flash lost something of a recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loss {
    /// Nothing has been saved since.
    Now,
    /// Something has, or the recording ended.
    Earlier,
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
    rec: Option<Recording>,
    dropped: u32,
    loss: Option<Loss>,
    /// Activities not archived with their header on each page, as a walk of the page counts
    /// them: kept as the log writes, so that taking a page and [`Log::headroom`] read none.
    unarchived: [u16; MAX_PAGES as usize],
    /// Pages taken, or begun to be: a [`Scan`] that had not passed one is spoiled.
    taken: u32,
    /// The sizes, in quad-words, of the newest activities that ended.
    recent: Recent,
    refused: Option<Refused<F::Error>>,
}

/// The page after the head was erased and holds no copy of its header. A recording asks for it every
/// second: it is erased again at once, then after ever more tries.
#[derive(Clone, Copy, Debug)]
struct Refused<E> {
    /// The tries before the next erase, and how many there were after the last.
    left: u16,
    wait: u16,
    error: E,
}

/// The most tries between two erases of a page that refuses its header.
const WAIT_MAX: u16 = 63;

/// The stored activities, listed a few quad-words at a time ([`Log::scan_step`]) as the log
/// stood when [`Log::scan`] began: what is recorded meanwhile is left out.
#[derive(Debug)]
pub struct Scan {
    walker: Walker,
    lister: Lister,
    taken: u32,
    recording: Option<WorkoutId>,
}

/// How far a [`Scan`] got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scanned {
    /// It has more to read.
    More,
    /// Every activity has been handed over.
    Done,
    /// The ring took a page the scan had not finished, which may have dropped activities it
    /// handed over or was to: begin another.
    PageTaken,
}

impl<F: Flash> Log<F> {
    /// Opens the log at boot: writes each page header's copy a reset kept out, reads the ring and
    /// closes an activity a reset left open, at its last sample, taking the next page for it if
    /// the head is full, unless that page holds the activity's start. Returns what recovery found,
    /// with the close where it was programmed, if it was.
    ///
    /// # Errors
    ///
    /// [`Error::TooFewPages`] for a region of fewer than two pages, [`Error::TooManyPages`]
    /// for one of more than [`MAX_PAGES`]. A failed close is not an error: the activity still
    /// reads as ending at its last sample.
    pub fn mount(mut f: F) -> Result<(Self, Recovery), Error<F::Error>> {
        let n = f.pages();
        if n < 2 {
            return Err(Error::TooFewPages);
        }
        if n > MAX_PAGES {
            return Err(Error::TooManyPages);
        }
        for page in 0..n {
            if let Ok(header) = f.read(page, HEADER_QUAD) {
                if matches!(Quad::decode(&header, n), Quad::Entry(Entry::Page { .. }))
                    && f.read(page, HEADER_COPY_QUAD) == Ok([0xFF; QUAD])
                {
                    let _ = f.program(page, HEADER_COPY_QUAD, &header);
                }
            }
        }
        let mut recovery = read::recover(&mut f);
        let head = recovery.next.zip(recovery.head_seq).map(|(at, seq)| (at.page, seq));
        let pos = recovery.next.map_or(FIRST_ENTRY, |at| at.quad);
        let unarchived = unarchived_by_page(&mut f);
        let mut log = Self {
            f,
            n,
            head,
            pos,
            rec: None,
            dropped: 0,
            loss: None,
            unarchived,
            taken: 0,
            recent: recovery.recent,
            refused: None,
        };
        if let Some(open) = recovery.last.filter(|s| s.ending == Ending::Open) {
            // Placed as the activity's own entry would be: where `recovery.close` says, or on
            // the next page if the head is full, unless that page holds the activity's start.
            log.rec = Some(Recording::guard(open.header.id(), open.at.page));
            let closed = Entry::Marker { marker: Marker::Closed, elapsed: open.duration };
            // Failing leaves it reading as ending at its last sample all the same.
            recovery.close = match (log.place(closed, false, 1), log.head) {
                (Ok(_), Some((page, _))) => {
                    Some((Loc { page, quad: log.pos.saturating_sub(1) }, closed.encode()))
                }
                _ => None,
            };
            log.ended(open.duration);
        }
        Ok((log, recovery))
    }

    /// Whether the counts the log keeps of activities not archived on each page are what a
    /// walk of every page finds.
    #[cfg(feature = "fake")]
    pub fn counts_hold(&mut self) -> bool {
        self.unarchived == unarchived_by_page(&mut self.f)
    }

    fn unarchived_on(&self, page: u16) -> u16 {
        self.unarchived.get(usize::from(page)).copied().unwrap_or(0)
    }

    fn set_unarchived_on(&mut self, page: u16, count: u16) {
        if let Some(c) = self.unarchived.get_mut(usize::from(page)) {
            *c = count;
        }
    }

    /// Activities not archived that the ring dropped since [`Log::mount`]: the warning to give.
    #[must_use]
    pub fn dropped_unarchived(&self) -> u32 {
        self.dropped
    }

    /// Entries the log can take before the ring reaches the start of the activity being
    /// recorded or a page holding an activity not archived: before [`Error::Full`], or before one
    /// is dropped. A start takes two (the header and its mark's place) and two are kept for the
    /// stop: the samples still held in RAM, and the stop itself. Each of the rest is a quad-word
    /// of samples. A recording stopped with no samples held, after a marker, leaves one of the
    /// stop's two unused, so it takes one fewer. It reads no flash.
    pub fn headroom(&mut self) -> u32 {
        self.entries_before(|page| {
            self.rec.is_some_and(|r| r.first_page == page) || self.unarchived_on(page) > 0
        })
    }

    /// Entries the log can take before the ring reaches a page that `kept` names.
    fn entries_before(&self, kept: impl Fn(u16) -> bool) -> u32 {
        let entries = u32::from(ENTRIES_PER_PAGE);
        let Some((head, _)) = self.head else {
            return entries.saturating_mul(u32::from(self.n));
        };
        let mut room = u32::from(LAST_ENTRY.saturating_add(1).saturating_sub(self.pos));
        let mut pages = self.n.saturating_sub(1);
        if self.rec.is_none() && room < 2 {
            // A start that does not fit goes on the next page, and may take the head's in turn.
            (room, pages) = (0, self.n);
        }
        let mut page = head;
        for _ in 1..=pages {
            page = next_page(page, self.n);
            if kept(page) {
                break;
            }
            room = room.saturating_add(entries);
        }
        room
    }

    /// Workouts of `plan` that [`Log::headroom`] holds, each as long as the mean of the newest that
    /// ended ([`Recent::room_left`]), or `None` while one is being recorded. It reads no flash.
    pub fn room_left(&mut self, plan: Plan) -> Option<u32> {
        if self.rec.is_some() {
            return None;
        }
        let headroom = self.headroom();
        Some(self.recent.room_left(headroom, plan))
    }

    /// Seconds of samples the activity being recorded takes before [`Error::Full`], one after
    /// another: a marker or a gap between them costs less than two quad-words'. It reads no flash.
    #[must_use]
    pub fn seconds_left(&self) -> Option<u32> {
        let r = self.rec?;
        // The stop's two.
        let entries = self.entries_before(|page| page == r.first_page).saturating_sub(2);
        // Those that do not fill a quad-word are held in RAM.
        let per_quad = u32::from(r.per_quad);
        let partial = per_quad.saturating_sub(1);
        Some(
            entries
                .saturating_mul(per_quad)
                .saturating_add(partial)
                .saturating_sub(u32::from(r.frames)),
        )
    }

    /// Marks activity `id` archived, as [`Log::mark_archived_at`] does, finding it by reading
    /// every page.
    ///
    /// # Errors
    ///
    /// As [`Log::mark_archived_at`]'s.
    #[cfg(any(test, feature = "std"))]
    pub fn mark_archived(&mut self, id: WorkoutId) -> Result<(), Error<F::Error>> {
        if self.recording() == Some(id) {
            return Err(Error::Recording);
        }
        let s = self.find(id).ok_or(Error::NoSuchActivity)?;
        self.mark_archived_at(&s)
    }

    /// Marks archived the activity `s` lists, once it has been copied off the watch or the
    /// wearer has given it up: the ring may then drop it uncounted. Reads only its header
    /// and its mark's place, so `s` may come from a [`Scan`], the activity since dropped.
    /// Programs one quad-word, once; marking a marked activity does nothing. A reset during it
    /// leaves the activity marked or not, and otherwise as it was.
    ///
    /// # Errors
    ///
    /// [`Error::Recording`] for the activity being recorded, [`Error::NoSuchActivity`] once its
    /// header is gone or another's is in its place, [`Error::Unsupported`] for a header with no
    /// room for the mark (never one this crate wrote), or the flash's: the activity is then
    /// likely still unmarked, and a second try fails the same way, as does one after a reset
    /// that cut the mark short before it changed a bit.
    pub fn mark_archived_at(&mut self, s: &Summary) -> Result<(), Error<F::Error>> {
        if self.recording() == Some(s.header.id()) {
            return Err(Error::Recording);
        }
        if !read::is_there(&mut self.f, s) {
            return Err(Error::NoSuchActivity);
        }
        let at = read::mark_slot(s.at).ok_or(Error::Unsupported)?;
        let marked = |f: &mut F| {
            !matches!(read_quad(f, at.page, at.quad), Quad::Erased | Quad::Entry(Entry::Retire))
        };
        if marked(&mut self.f) {
            return Ok(());
        }
        let r =
            self.f.program(at.page, at.quad, &Entry::Archived { nonce: s.header.nonce }.encode());
        if marked(&mut self.f) {
            self.set_unarchived_on(at.page, self.unarchived_on(at.page).saturating_sub(1));
        }
        r.map_err(Error::Flash)
    }

    /// The flash, given back.
    pub fn into_inner(self) -> F {
        self.f
    }

    /// The activity being recorded.
    #[must_use]
    pub fn recording(&self) -> Option<WorkoutId> {
        self.rec.map(|r| r.id)
    }

    /// Seconds of samples held in RAM, not yet programmed: what a reset now would lose. Fewer
    /// than a quad-word holds, since the one that fills it programs it, unless the flash failed
    /// that program: they are then held for the next sample or flush.
    #[must_use]
    pub fn buffered(&self) -> u8 {
        self.rec.map_or(0, |r| r.frames)
    }

    /// What the flash lost of the activity being recorded, or of the last since [`Log::mount`].
    #[must_use]
    pub const fn loss(&self) -> Option<Loss> {
        self.loss
    }

    /// `r`, noted if the flash lost what it was for.
    fn kept<T>(&mut self, r: Result<T, Error<F::Error>>) -> Result<T, Error<F::Error>> {
        if matches!(r, Err(Error::Flash(_))) {
            self.loss = Some(Loss::Now);
        }
        r
    }

    /// What of the activity being recorded flash holds.
    #[must_use]
    pub fn durable(&self) -> Option<Durable> {
        self.rec.map(|r| r.durable)
    }

    /// Every stored activity, oldest first, in one go: it reads every page.
    #[cfg(any(test, feature = "std"))]
    pub fn activities(&mut self, mut found: impl FnMut(&Summary)) {
        let mut scan = self.scan();
        // `u16::MAX` steps read every page.
        self.scan_step(&mut scan, u16::MAX, &mut found);
    }

    /// The activity named `id`, in one go: it reads every page.
    #[cfg(any(test, feature = "std"))]
    pub fn find(&mut self, id: WorkoutId) -> Option<Summary> {
        let mut hit = None;
        self.activities(|s| {
            if s.header.id() == id {
                hit = Some(*s);
            }
        });
        hit
    }

    /// Begins listing the stored activities, oldest first, as they stand now. Reads the page
    /// headers.
    pub fn scan(&mut self) -> Scan {
        let ring = Ring::read(&mut self.f);
        let end = self.head.map(|(page, _)| Loc { page, quad: self.pos });
        Scan {
            walker: Walker::new(ring, None, end),
            lister: Lister::default(),
            taken: self.taken,
            recording: self.recording(),
        }
    }

    /// Takes `scan` up to `steps` quad-words further (a page's start reads its header's two),
    /// handing `found` each activity it finishes. Recording between steps leaves it as it
    /// began; marking an activity it has not reached yet shows the mark.
    pub fn scan_step(
        &mut self,
        scan: &mut Scan,
        steps: u16,
        mut found: impl FnMut(&Summary),
    ) -> Scanned {
        if self.taken.wrapping_sub(scan.taken) >= u32::from(scan.walker.place()) {
            return Scanned::PageTaken;
        }
        let recording = scan.recording;
        let mut hand = |mut s: Summary| {
            s.recording = Some(s.header.id()) == recording;
            found(&s);
        };
        for _ in 0..steps {
            match scan.walker.step(&mut self.f) {
                Step::Done => {
                    if let Some(s) = scan.lister.finish() {
                        hand(s);
                    }
                    return Scanned::Done;
                }
                Step::Nothing => {}
                Step::Item(item) => {
                    if let Some(s) = scan.lister.take(item) {
                        hand(s);
                    }
                }
            }
        }
        Scanned::More
    }

    /// The flash, to read: rendering a stored activity.
    pub fn flash(&mut self) -> &mut F {
        &mut self.f
    }

    /// Starts an activity at elapsed time 0, its timer running, under `nonce`, which no other start
    /// may be given, or another if the flash fails that one. Returns its name.
    ///
    /// # Errors
    ///
    /// [`Error::Recording`] if one is being recorded, [`Error::Unsupported`] for channels this
    /// crate cannot record or a sport FIT cannot hold, or the flash's.
    pub fn start(&mut self, nonce: Nonce, start: Start) -> Result<WorkoutId, Error<F::Error>> {
        if self.rec.is_some() {
            return Err(Error::Recording);
        }
        let (Some(frame_len), Some(per_quad)) =
            (start.channels.frame_len(), start.channels.frames_per_quad())
        else {
            return Err(Error::Unsupported);
        };
        if start.zone_quarters == Some(i8::MIN)
            || Leg::new(Sport::new(start.sport), SubSport::new(start.sub_sport)).check().is_err()
        {
            return Err(Error::Unsupported);
        }
        let header = Header {
            nonce,
            start_utc: start.utc,
            sport: start.sport,
            sub_sport: start.sub_sport,
            channels: start.channels,
            zone_quarters: start.zone_quarters,
        };
        // Asked for once, not every second.
        self.refused = None;
        // Its mark goes in the quad-word after it.
        let Entry::Activity(header) = self.place(Entry::Activity(header), true, 2)? else {
            return Err(Error::Unsupported);
        };
        let first_page = self.head.map_or(0, |(p, _)| p);
        self.set_unarchived_on(first_page, self.unarchived_on(first_page).saturating_add(1));
        self.loss = None;
        let id = header.id();
        self.rec = Some(Recording {
            id,
            first_page,
            channels: start.channels,
            frame_len,
            per_quad,
            cursor: 0,
            running: true,
            buf: [0; SAMPLE_BYTES],
            frames: 0,
            durable: Durable::default(),
            laps: 0,
        });
        Ok(id)
    }

    /// Records the heart rate for the second at `elapsed`: `None` (or 255) for no reading.
    ///
    /// # Errors
    ///
    /// See [`Log::sample`].
    pub fn heart_rate(&mut self, elapsed: u32, bpm: Option<u8>) -> Result<(), Error<F::Error>> {
        self.record(elapsed, Sample { heart_rate: bpm, ..Sample::default() })
    }

    /// Records `sample` for the second at `elapsed`, as much of it as the activity's channels
    /// hold.
    ///
    /// # Errors
    ///
    /// See [`Log::sample`].
    pub fn record(&mut self, elapsed: u32, sample: Sample) -> Result<(), Error<F::Error>> {
        let r = self.rec.ok_or(Error::NotRecording)?;
        let frame = sample.encode(r.channels).ok_or(Error::Unsupported)?;
        self.sample(elapsed, frame.bytes())
    }

    /// Records one second's frame at `elapsed` seconds since the start. A second after the last
    /// one's next is a gap, recorded as such; samples arrive once a second otherwise.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::Paused`], [`Error::Frame`] for a frame of the wrong
    /// length, [`Error::TimeWentBack`] for a second already recorded, [`Error::Unsupported`]
    /// from [`crate::format::SAMPLE_TIME_LIMIT`] on, [`Error::Full`] once the activity fills
    /// the log (stop it; the sample was not recorded), or the flash's, the sample lost. One that
    /// the flash refused but RAM holds to try again is no error.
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
        if elapsed >= SAMPLE_TIME_LIMIT {
            return Err(Error::Unsupported);
        }
        let next = elapsed.saturating_add(1);
        if r.frames >= r.per_quad || elapsed > r.cursor {
            let flushed = self.flush();
            self.kept(flushed)?;
        }
        let r = self.rec.as_mut().ok_or(Error::NotRecording)?;
        let at = usize::from(r.frames).saturating_mul(usize::from(r.frame_len));
        if let Some(dst) = at.checked_add(frame.len()).and_then(|end| r.buf.get_mut(at..end)) {
            dst.copy_from_slice(frame);
        }
        r.frames = r.frames.saturating_add(1);
        r.cursor = next;
        if r.frames >= r.per_quad {
            match self.flush() {
                Err(Error::Flash(_)) | Ok(()) => {}
                Err(e) => {
                    // Not recorded after all.
                    if let Some(r) = self.rec.as_mut() {
                        r.frames = r.frames.saturating_sub(1);
                        r.cursor = elapsed;
                    }
                    return Err(e);
                }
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
        let elapsed = r.cursor.saturating_sub(u32::from(r.frames));
        let entry = if r.frames >= r.per_quad {
            Entry::FullSamples { elapsed, bytes: r.buf }
        } else {
            let [bytes @ .., _] = r.buf;
            Entry::Samples { elapsed, count: r.frames, bytes }
        };
        self.place(entry, reserve, 1)?;
        if let Some(r) = self.rec.as_mut() {
            r.durable.samples = r.durable.samples.saturating_add(u32::from(r.frames));
            r.durable.end = r.cursor;
            (r.frames, r.buf) = (0, [0; SAMPLE_BYTES]);
        }
        Ok(())
    }

    /// Flushes, then programs `marker` at `elapsed`.
    fn marker(&mut self, marker: Marker, elapsed: u32) -> Result<(), Error<F::Error>> {
        self.timed(Entry::Marker { marker, elapsed }, elapsed, true)
    }

    fn timed(&mut self, entry: Entry, elapsed: u32, reserve: bool) -> Result<(), Error<F::Error>> {
        let r = self.rec.ok_or(Error::NotRecording)?;
        if elapsed < r.cursor {
            return Err(Error::TimeWentBack);
        }
        if elapsed > DURATION_SECONDS_MAX {
            return Err(Error::Unsupported);
        }
        let placed = self.flush().and_then(|()| self.place(entry, reserve, 1));
        self.kept(placed)?;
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
    /// [`Error::NotRecording`], [`Error::Paused`], [`Error::TimeWentBack`],
    /// [`Error::Unsupported`], [`Error::Full`], or the flash's.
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
    /// [`Error::NotRecording`], [`Error::Running`], [`Error::TimeWentBack`],
    /// [`Error::Unsupported`], [`Error::Full`], or the flash's.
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
    /// [`Error::NotRecording`], [`Error::TimeWentBack`], [`Error::Unsupported`],
    /// [`Error::Full`], or the flash's.
    pub fn lap(&mut self, elapsed: u32) -> Result<(), Error<F::Error>> {
        if self.rec.ok_or(Error::NotRecording)?.laps >= LAPS_MAX.saturating_sub(1) {
            return Err(Error::Unsupported);
        }
        self.marker(Marker::Lap, elapsed)?;
        if let Some(r) = self.rec.as_mut() {
            r.laps = r.laps.saturating_add(1);
        }
        Ok(())
    }

    /// Notes that the wall clock was just stepped by `delta` seconds, at `elapsed`. Elapsed
    /// time comes from a clock that does not step, so durations are unchanged; rendering can
    /// place the activity by the clock before the step or after it.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::TimeWentBack`], [`Error::Unsupported`],
    /// [`Error::Full`], or the flash's.
    pub fn clock_step(&mut self, elapsed: u32, delta: i32) -> Result<(), Error<F::Error>> {
        self.timed(Entry::Clock { elapsed, delta }, elapsed, true)
    }

    /// Ends the activity at `elapsed`, or at [`DURATION_SECONDS_MAX`] if later. Always ends it:
    /// the samples held in RAM and the stop fit in the room every other entry leaves, and if a
    /// flash error keeps the stop out the activity reads as ending at its last sample.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::TimeWentBack`] (the activity is still recorded), or
    /// the flash's for the samples held, then lost, or for the stop.
    pub fn stop(&mut self, elapsed: u32) -> Result<(), Error<F::Error>> {
        let r = self.rec.ok_or(Error::NotRecording)?;
        let elapsed = elapsed.min(DURATION_SECONDS_MAX);
        if elapsed < r.cursor {
            return Err(Error::TimeWentBack);
        }
        // Asked for once, not every second.
        self.refused = None;
        // The reserve every other entry leaves holds these and the stop.
        let flushed = self.flush_with(false);
        if flushed.is_err() {
            if let Some(r) = self.rec.as_mut() {
                r.frames = 0;
            }
        }
        let placed = self.place(Entry::Marker { marker: Marker::Stop, elapsed }, false, 1);
        self.ended(elapsed);
        let stopped = flushed.and(placed.map(|_| ()));
        if self.loss.is_some() || stopped.is_err() {
            self.loss = Some(Loss::Earlier);
        }
        stopped
    }

    /// The recording over at `elapsed`, its length the newest of [`Log::room_left`]'s.
    fn ended(&mut self, elapsed: u32) {
        if let Some(r) = self.rec.take() {
            self.recent.push(elapsed, r.first_page);
        }
    }

    /// The page after the head.
    fn next(&self) -> u16 {
        self.head.map_or(0, |(p, _)| next_page(p, self.n))
    }

    /// Whether the next page cannot be taken: it holds the recording's start.
    fn full(&self) -> bool {
        self.rec.is_some_and(|r| r.first_page == self.next())
    }

    /// Programs `entry` in the next free quad-word, then leaves `span` quad-words from there
    /// to it, taking a new page when the head has no room for them. With `reserve`, it leaves
    /// room for a partial quad-word of samples and a stop after them. Returns the entry as
    /// programmed: an activity has another nonce after each failure, for the header that failed may
    /// read whole later.
    fn place(
        &mut self,
        mut entry: Entry,
        reserve: bool,
        span: u16,
    ) -> Result<Entry, Error<F::Error>> {
        let mut failures = 0u8;
        let mut failed = None;
        // Out of room after a failed program: the flash's error says more.
        let full = |failed: Option<F::Error>| failed.map_or(Error::Full, Error::Flash);
        let last = span.saturating_sub(1);
        loop {
            if self.head.is_none() || self.pos.saturating_add(last) > LAST_ENTRY {
                match self.advance() {
                    Err(Error::Full) => return Err(full(failed)),
                    r => r?,
                }
            }
            let Some((page, _)) = self.head else { return Err(full(failed)) };
            // What reserve leaves: a partial quad-word of samples and the stop.
            if reserve
                && self.pos.saturating_add(last).saturating_add(2) > LAST_ENTRY
                && self.full()
            {
                return Err(full(failed));
            }
            let quad = self.pos;
            self.pos = quad.saturating_add(1);
            let q = entry.encode();
            // Read back after an error: an entry that is there all the same is not written again,
            // or the log would hold an empty activity before this one.
            let programmed = match self.f.program(page, quad, &q) {
                Err(_) if self.f.read(page, quad) == Ok(q) => Ok(()),
                r => r,
            };
            match programmed {
                Ok(()) => {
                    self.pos = quad.saturating_add(span);
                    self.loss = self.loss.map(|_| Loss::Earlier);
                    return Ok(entry);
                }
                Err(e) => {
                    failures = failures.saturating_add(1);
                    if failures >= TRIES {
                        return Err(Error::Flash(e));
                    }
                    failed = Some(e);
                    if let Entry::Activity(h) = &mut entry {
                        h.nonce = Nonce::from_seed(&h.nonce.get().to_le_bytes());
                    }
                }
            }
        }
    }

    /// Takes the page after the head: retires and erases it, dropping every activity with
    /// entries there, and writes its header.
    fn advance(&mut self) -> Result<(), Error<F::Error>> {
        if self.full() {
            return Err(Error::Full);
        }
        if let Some(r) = self.refused.as_mut().filter(|r| r.left > 0) {
            r.left = r.left.saturating_sub(1);
            return Err(Error::Flash(r.error));
        }
        let next = self.next();
        let dropping = u32::from(self.unarchived_on(next));
        let seq = self.head.map_or(1, |(_, s)| s.saturating_add(1));
        self.taken = self.taken.wrapping_add(1);
        let mut marks = 0;
        if let (Some((head, _)), PageState::Valid { .. }) =
            (self.head, page_state(&mut self.f, next))
        {
            // Should the head run out first, the erase goes ahead rather than wedge the ring.
            marks = read::retire_marks(&mut self.f, head);
            for quad in self.pos..=RETIRE_LAST {
                if marks >= RETIRE_MARKS {
                    break;
                }
                self.pos = quad.saturating_add(1);
                if self.f.read(head, quad) == Ok([0xFF; QUAD]) {
                    let _ = self.f.program(head, quad, &Entry::Retire.encode());
                    if read_quad(&mut self.f, head, quad) == Quad::Entry(Entry::Retire) {
                        marks = marks.saturating_add(1);
                    }
                }
            }
        }
        // Even a page that reads blank: a program a reset cut short can read as erased and
        // still refuse another.
        let erased = self.f.erase(next);
        // Gone once a mark reads back, erased or not.
        if marks > 0 || erased.is_ok() {
            self.dropped = self.dropped.saturating_add(dropping);
            self.set_unarchived_on(next, 0);
            self.recent.forget(next);
        }
        erased.map_err(Error::Flash)?;
        let continuing = self.rec.map(|r| r.id.nonce);
        let header = Entry::Page { seq, continuing, ring: self.n }.encode();
        let first = self.f.program(next, HEADER_QUAD, &header);
        let _ = self.f.program(next, HEADER_COPY_QUAD, &header);
        if let Err(e) = first {
            // Read back after an error, as an entry is: either copy makes the page.
            if page_state(&mut self.f, next) != (PageState::Valid { seq, continuing }) {
                let wait = self
                    .refused
                    .map_or(0, |r| r.wait.saturating_mul(2).saturating_add(1).min(WAIT_MAX));
                self.refused = Some(Refused { left: wait, wait, error: e });
                return Err(Error::Flash(e));
            }
        }
        self.refused = None;
        self.head = Some((next, seq));
        self.pos = FIRST_ENTRY;
        Ok(())
    }
}

#[cfg(feature = "fake")]
impl Log<crate::fake::FakeFlash> {
    /// [`Log::start`] under the number after the highest the flash holds, or 1: for tests, which
    /// can then tell activities by the order they started in.
    ///
    /// # Errors
    ///
    /// Those of [`Log::start`].
    pub fn begin(&mut self, start: Start) -> Result<WorkoutId, Error<crate::fake::FakeError>> {
        let mut f = self.f.clone();
        let mut highest = 0;
        for page in 0..self.n {
            for quad in HEADER_QUAD..=HEADER_COPY_QUAD {
                if let Quad::Entry(
                    Entry::Activity(Header { nonce, .. })
                    | Entry::Page { continuing: Some(nonce), .. },
                ) = read_quad(&mut f, page, quad)
                {
                    highest = highest.max(nonce.get());
                }
            }
        }
        let nonce = Nonce::new(highest.saturating_add(1)).ok_or(Error::Unsupported)?;
        self.start(nonce, start)
    }
}

/// Activities not archived with their header on each page, walking every page.
fn unarchived_by_page<F: Flash>(f: &mut F) -> [u16; MAX_PAGES as usize] {
    let ring = Ring::read(f);
    let mut counts = [0; MAX_PAGES as usize];
    for k in 1..=ring.n {
        let Some(page) = ring.after_head(k) else { continue };
        let count = u16::try_from(read::unarchived_on(f, &ring, k)).unwrap_or(u16::MAX);
        if let Some(c) = counts.get_mut(usize::from(page)) {
            *c = count;
        }
    }
    counts
}

fn next_page(page: u16, n: u16) -> u16 {
    page.checked_add(1).and_then(|p| p.checked_rem(n)).unwrap_or(0)
}
