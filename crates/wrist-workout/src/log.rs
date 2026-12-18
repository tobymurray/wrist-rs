//! Recording: samples held in RAM until a quad-word's worth, markers programmed at once, and
//! the ring's pages taken in turn.

use fit_encoder::{Leg, Sport, SubSport, DURATION_SECONDS_MAX, LAPS_MAX};

use crate::flash::Flash;
use crate::format::ENTRIES_PER_PAGE;
use crate::format::{
    Channels, Entry, Header, Marker, Quad, FIRST_ENTRY, HEADER_COPY_QUAD, HEADER_QUAD, LAST_ENTRY,
    QUAD, RETIRE_LAST, RETIRE_MARKS, SAMPLE_BYTES, SAMPLE_TIME_LIMIT,
};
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
    /// No room without dropping an activity not yet archived, which the log was told to
    /// refuse ([`DropUnarchived::Refuse`]). Mark the oldest archived, or stop: the stop always
    /// fits.
    Unarchived,
    /// No activity has that number.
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

/// What the ring does when the page it must take next holds an activity not yet archived:
/// one neither copied off the watch nor given up ([`Log::mark_archived_at`]). The ring takes its
/// pages in turn, so it drops the oldest activities whether marked or not; marked ones go
/// without asking, and this decides the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DropUnarchived {
    /// Keep them: the entry that would need the page fails with [`Error::Unarchived`], and an
    /// activity being recorded must stop, keeping what it has. The default, since the
    /// activities kept are whole and the one cut short is the one the wearer is watching.
    #[default]
    Refuse,
    /// Drop them, counting each in [`Log::dropped_unarchived`].
    Allow,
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
    channels: Channels,
    frame_len: u8,
    per_quad: u8,
    cursor: u32,
    running: bool,
    buf: [u8; SAMPLE_BYTES],
    frames: u8,
    durable: Durable,
    laps: u16,
    /// Quad-words its entries take.
    quads: u32,
}

impl Recording {
    /// Stands for an activity recovery is closing, `quads` in size, so that taking a page
    /// spares its start.
    const fn guard(id: u32, first_page: u16, quads: u32) -> Self {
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
            quads,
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
    policy: DropUnarchived,
    dropped: u32,
    /// Activities not archived with their header on each page, as a walk of the page counts
    /// them: kept as the log writes, so that taking a page and [`Log::headroom`] read none.
    unarchived: [u16; MAX_PAGES as usize],
    /// Pages taken, or begun to be: a [`Scan`] that had not passed one is spoiled.
    taken: u32,
    /// The sizes, in quad-words, of the newest activities that ended.
    recent: Recent,
}

/// The stored activities, listed a few quad-words at a time ([`Log::scan_step`]) as the log
/// stood when [`Log::scan`] began: what is recorded meanwhile is left out.
#[derive(Debug)]
pub struct Scan {
    walker: Walker,
    lister: Lister,
    taken: u32,
    recording: Option<u32>,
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
    /// the head is full and `policy` lets it take that page (not the activity's start). Returns
    /// what recovery found, with the close where it was programmed, if it was.
    ///
    /// # Errors
    ///
    /// [`Error::TooFewPages`] for a region of fewer than two pages, [`Error::TooManyPages`]
    /// for one of more than [`MAX_PAGES`]. A failed close is not an error: the activity still
    /// reads as ending at its last sample.
    pub fn mount(mut f: F, policy: DropUnarchived) -> Result<(Self, Recovery), Error<F::Error>> {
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
            next_id: recovery.next_id,
            rec: None,
            policy,
            dropped: 0,
            unarchived,
            taken: 0,
            recent: recovery.recent,
        };
        if let Some(open) = recovery.last.filter(|s| s.ending == Ending::Open) {
            // Placed as the activity's own entry would be: where `recovery.close` says, or on
            // the next page if the head is full, unless that page holds the activity's start.
            log.rec = Some(Recording::guard(open.header.id, open.at.page, open.bytes / 16));
            let closed = Entry::Marker { marker: Marker::Closed, elapsed: open.duration };
            // Failing leaves it reading as ending at its last sample all the same.
            recovery.close = match (log.place(closed, false, 1), log.head) {
                (Ok(()), Some((page, _))) => {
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

    /// What the ring does with activities not yet archived.
    #[must_use]
    pub fn drop_unarchived(&self) -> DropUnarchived {
        self.policy
    }

    /// Sets what the ring does with activities not yet archived: a console override, say.
    ///
    /// # Errors
    ///
    /// [`Error::Recording`] to refuse while recording under [`DropUnarchived::Allow`]: the room
    /// kept for the stop was judged allowing.
    pub fn set_drop_unarchived(&mut self, policy: DropUnarchived) -> Result<(), Error<F::Error>> {
        if self.rec.is_some() && policy == DropUnarchived::Refuse && self.policy != policy {
            return Err(Error::Recording);
        }
        self.policy = policy;
        Ok(())
    }

    /// Activities not archived that the ring dropped since [`Log::mount`], under
    /// [`DropUnarchived::Allow`]: the warning to give.
    #[must_use]
    pub fn dropped_unarchived(&self) -> u32 {
        self.dropped
    }

    /// Entries the log can take before the ring reaches the start of the activity being
    /// recorded or a page holding an activity not archived: before [`Error::Full`], or
    /// [`Error::Unarchived`] (under [`DropUnarchived::Allow`], before one is dropped). A start
    /// takes two (the header and its mark's place) and two are kept for the stop: the samples
    /// still held in RAM, and the stop itself. Each of the rest is a quad-word of samples. A
    /// recording stopped with no samples held, after a marker, leaves one of the stop's two
    /// unused, so it takes one fewer. It reads no flash.
    pub fn headroom(&mut self) -> u32 {
        let entries = u32::from(ENTRIES_PER_PAGE);
        let Some((head, _)) = self.head else {
            return entries.saturating_mul(u32::from(self.n));
        };
        let mut room = u32::from(LAST_ENTRY.saturating_add(1).saturating_sub(self.pos));
        let mut pages = self.n.saturating_sub(1);
        if self.rec.is_none() {
            if room < 2 {
                // A start that does not fit goes on the next page, and may take the head's in turn.
                (room, pages) = (0, self.n);
            } else if room < 4 && self.blocked().is_some() {
                // A start leaves its stop's room unless the next page can be taken.
                return 0;
            }
        }
        let mut page = head;
        for _ in 1..=pages {
            page = next_page(page, self.n);
            if self.rec.is_some_and(|r| r.first_page == page) || self.unarchived_on(page) > 0 {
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

    /// Marks activity `id` archived, as [`Log::mark_archived_at`] does, finding it by reading
    /// every page.
    ///
    /// # Errors
    ///
    /// As [`Log::mark_archived_at`]'s.
    #[cfg(any(test, feature = "std"))]
    pub fn mark_archived(&mut self, id: u32) -> Result<(), Error<F::Error>> {
        if self.recording() == Some(id) {
            return Err(Error::Recording);
        }
        let s = self.find(id).ok_or(Error::NoSuchActivity)?;
        self.mark_archived_at(&s)
    }

    /// Marks archived the activity `s` lists, once it has been copied off the watch or the
    /// wearer has given it up: the ring may then drop it without asking. Reads only its header
    /// and its mark's place, so `s` may come from a [`Scan`], the activity since dropped.
    /// Programs one quad-word, once; marking a marked activity does nothing. A reset during it
    /// leaves the activity marked or not, and otherwise as it was.
    ///
    /// # Errors
    ///
    /// [`Error::Recording`] for the activity being recorded, [`Error::NoSuchActivity`] once its
    /// header is gone, [`Error::Unsupported`] for a header with no room for the mark (never one
    /// this crate wrote), or the flash's: the activity is then likely still unmarked, and a
    /// second try fails the same way, as does one after a reset that cut the mark short before
    /// it changed a bit. Such an activity is dropped only under [`DropUnarchived::Allow`].
    pub fn mark_archived_at(&mut self, s: &Summary) -> Result<(), Error<F::Error>> {
        let id = s.header.id;
        if self.recording() == Some(id) {
            return Err(Error::Recording);
        }
        match read_quad(&mut self.f, s.at.page, s.at.quad) {
            Quad::Entry(Entry::Activity(h)) if h.id == id => {}
            _ => return Err(Error::NoSuchActivity),
        }
        let at = read::mark_slot(s.at).ok_or(Error::Unsupported)?;
        let marked = |f: &mut F| {
            !matches!(read_quad(f, at.page, at.quad), Quad::Erased | Quad::Entry(Entry::Retire))
        };
        if marked(&mut self.f) {
            return Ok(());
        }
        let r = self.f.program(at.page, at.quad, &Entry::Archived { id }.encode());
        if marked(&mut self.f) {
            self.set_unarchived_on(at.page, self.unarchived_on(at.page).saturating_sub(1));
        }
        r.map_err(Error::Flash)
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
    /// than a quad-word holds, since the one that fills it programs it, unless the flash failed
    /// that program: they are then held for the next sample or flush.
    #[must_use]
    pub fn buffered(&self) -> u8 {
        self.rec.map_or(0, |r| r.frames)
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

    /// The activity numbered `id`, in one go: it reads every page.
    #[cfg(any(test, feature = "std"))]
    pub fn find(&mut self, id: u32) -> Option<Summary> {
        let mut hit = None;
        self.activities(|s| {
            if s.header.id == id {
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
            s.recording = Some(s.header.id) == recording;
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

    /// Starts an activity at elapsed time 0, its timer running. Returns its number.
    ///
    /// # Errors
    ///
    /// [`Error::Recording`] if one is being recorded, [`Error::Unsupported`] for channels this
    /// crate cannot record or a sport FIT cannot hold, [`Error::Unarchived`], or the flash's.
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
            || Leg::new(Sport::new(start.sport), SubSport::new(start.sub_sport)).check().is_err()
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
        // Its mark goes in the quad-word after it.
        self.place(Entry::Activity(header), true, 2)?;
        let first_page = self.head.map_or(0, |(p, _)| p);
        self.set_unarchived_on(first_page, self.unarchived_on(first_page).saturating_add(1));
        self.next_id = read::next_id(Some(id));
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
            // The header and its mark's place.
            quads: 2,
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
    /// the log or [`Error::Unarchived`] (stop it; the sample was not recorded), or the flash's.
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
        if r.frames >= r.per_quad {
            self.flush()?;
        }
        if elapsed > r.cursor {
            self.flush()?;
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
                let full = matches!(e, Error::Full | Error::Unarchived);
                if let (true, Some(r)) = (full, self.rec.as_mut()) {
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
    /// [`Error::Full`], [`Error::Unarchived`], or the flash's.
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
        self.flush()?;
        self.place(entry, reserve, 1)?;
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
    /// [`Error::Unsupported`], [`Error::Full`], [`Error::Unarchived`], or the flash's.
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
    /// [`Error::Unsupported`], [`Error::Full`], [`Error::Unarchived`], or the flash's.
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
    /// [`Error::Full`], [`Error::Unarchived`], or the flash's.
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
    /// [`Error::Full`], [`Error::Unarchived`], or the flash's.
    pub fn clock_step(&mut self, elapsed: u32, delta: i32) -> Result<(), Error<F::Error>> {
        self.timed(Entry::Clock { elapsed, delta }, elapsed, true)
    }

    /// Ends the activity at `elapsed`, or at [`DURATION_SECONDS_MAX`] if later. Always ends it:
    /// the samples held in RAM and the stop fit in the room every other entry leaves, and if a
    /// flash error stops them the activity reads as ending at its last sample.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::TimeWentBack`] (the activity is still recorded), or
    /// the flash's for the stop.
    pub fn stop(&mut self, elapsed: u32) -> Result<(), Error<F::Error>> {
        let r = self.rec.ok_or(Error::NotRecording)?;
        let elapsed = elapsed.min(DURATION_SECONDS_MAX);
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
        let placed = self.place(Entry::Marker { marker: Marker::Stop, elapsed }, false, 1);
        self.ended(elapsed);
        match (flushed, placed) {
            (_, Ok(())) => Ok(()),
            // Out of room only because the flash failed.
            (Err(Error::Flash(e)), Err(Error::Full | Error::Unarchived)) => Err(Error::Flash(e)),
            (_, Err(e)) => Err(e),
        }
    }

    /// The recording over at `elapsed`, its length the newest of [`Log::room_left`]'s.
    fn ended(&mut self, elapsed: u32) {
        if let Some(r) = self.rec.take() {
            self.recent.push(elapsed, r.first_page);
        }
    }

    /// Why the page after the head cannot be taken: it holds the recording's start, or an
    /// activity not archived that the policy keeps. Reads that page.
    fn blocked(&mut self) -> Option<Error<F::Error>> {
        let next = self.head.map_or(0, |(p, _)| next_page(p, self.n));
        if self.rec.is_some_and(|r| r.first_page == next) {
            return Some(Error::Full);
        }
        let keep = self.policy == DropUnarchived::Refuse && self.unarchived_next() > 0;
        keep.then_some(Error::Unarchived)
    }

    /// Activities not archived that taking the page after the head would drop.
    fn unarchived_next(&self) -> u32 {
        let next = self.head.map_or(0, |(p, _)| next_page(p, self.n));
        u32::from(self.unarchived_on(next))
    }

    /// Programs `entry` in the next free quad-word, then leaves `span` quad-words from there
    /// to it, taking a new page when the head has no room for them. With `reserve`, it leaves
    /// room for a partial quad-word of samples and a stop after them.
    fn place(&mut self, entry: Entry, reserve: bool, span: u16) -> Result<(), Error<F::Error>> {
        let q = entry.encode();
        let mut failures = 0u8;
        let mut failed = None;
        // Out of room after a failed program: the flash's error says more.
        let full = |failed: Option<F::Error>, e| failed.map_or(e, Error::Flash);
        let last = span.saturating_sub(1);
        loop {
            if self.head.is_none() || self.pos.saturating_add(last) > LAST_ENTRY {
                match self.advance() {
                    Err(e @ (Error::Full | Error::Unarchived)) => return Err(full(failed, e)),
                    r => r?,
                }
            }
            let Some((page, _)) = self.head else { return Err(full(failed, Error::Full)) };
            // What reserve leaves: a partial quad-word of samples and the stop.
            if reserve && self.pos.saturating_add(last).saturating_add(2) > LAST_ENTRY {
                if let Some(e) = self.blocked() {
                    return Err(full(failed, e));
                }
            }
            let quad = self.pos;
            self.pos = quad.saturating_add(1);
            match self.f.program(page, quad, &q) {
                Ok(()) => {
                    self.pos = quad.saturating_add(span);
                    if let Some(r) = self.rec.as_mut() {
                        r.quads = r.quads.saturating_add(u32::from(span));
                    }
                    return Ok(());
                }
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
        let next = self.head.map_or(0, |(p, _)| next_page(p, self.n));
        if self.rec.is_some_and(|r| r.first_page == next) {
            return Err(Error::Full);
        }
        let dropping = self.unarchived_next();
        if dropping > 0 && self.policy == DropUnarchived::Refuse {
            return Err(Error::Unarchived);
        }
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
        let header = Entry::Page { seq, continuing: self.rec.map(|r| r.id), ring: self.n }.encode();
        self.f.program(next, HEADER_QUAD, &header).map_err(Error::Flash)?;
        // The first copy makes the page; the second only guards it.
        let _ = self.f.program(next, HEADER_COPY_QUAD, &header);
        self.head = Some((next, seq));
        self.pos = FIRST_ENTRY;
        Ok(())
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
