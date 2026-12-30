//! Recording: samples held in RAM until a quad-word's worth, markers programmed at once, and
//! the ring's pages taken in turn.

use fit_encoder::{Leg, Sport, SubSport, DURATION_SECONDS_MAX, LAPS_MAX};

use crate::flash::Flash;
use crate::format::ENTRIES_PER_PAGE;
use crate::format::{
    Channels, Entry, Header, Marker, Quad, FIRST_ENTRY, HEADER_COPY_QUAD, HEADER_QUAD, LAST_ENTRY,
    QUAD, RETIRE_LAST, RETIRE_MARKS, SAMPLE_BYTES, SAMPLE_TIME_LIMIT, START_QUADS,
};
use crate::marks::{Mark, Marks, Standing, Tally};
use crate::name::{Nonce, WorkoutId};
use crate::read::{
    self, page_state, read_quad, Ending, Lister, Loc, PageState, Recovery, Ring, Step, Summary,
    Walker,
};
use crate::record::{LapBy, Plan, Recent};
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
    /// No place is left for that mark.
    MarksSpent,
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
    /// The marks of the activities with their header on each page, kept as the log writes: so
    /// [`Log::headroom`] reads no page, and taking one reads it only if [`Tally::alone`] cannot
    /// tell.
    tallies: [Tally; MAX_PAGES as usize],
    /// The pages, a bit each, whose tally may tell of a record that no mark on them does since a
    /// newer one.
    uncounted: u64,
    counting: Option<Counting>,
    archive: Standing,
    /// Pages whose activities went: a [`Scan`] that had not passed one is spoiled.
    taken: u32,
    /// Those of the page after the head have, though it is not taken yet.
    gone: bool,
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

/// How far [`Log::count_marks`] is in a page.
#[derive(Clone, Copy, Debug)]
struct Counting {
    page: u16,
    quad: u16,
    tally: Tally,
}

/// `page`'s bit of [`Log::uncounted`].
fn bit(page: u16) -> u64 {
    1u64.checked_shl(page.into()).unwrap_or(0)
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
        // Read once: a retire mark a reset tore may not read the same twice.
        let ring = Ring::read(&mut f);
        let tallies = tallies(&mut f, &ring);
        let mut log = Self {
            f,
            n,
            head,
            pos,
            rec: None,
            dropped: 0,
            loss: None,
            tallies,
            uncounted: 0,
            counting: None,
            archive: Standing::Unread,
            taken: 0,
            gone: ring.retired,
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
            log.ended(open.samples);
        }
        Ok((log, recovery))
    }

    /// Whether what the log keeps of each page's marks is what a walk of every page finds.
    #[cfg(feature = "fake")]
    pub fn counts_hold(&mut self) -> bool {
        let ring = Ring::read(&mut self.f);
        self.tallies == tallies(&mut self.f, &ring)
    }

    /// Tells the log what the archive holds now: which of its marks hold follows.
    pub fn archive_is(&mut self, archive: Standing) {
        self.archive = archive;
    }

    /// What it was last told, or that it was not since [`Log::mount`].
    #[must_use]
    pub fn archive(&self) -> Standing {
        self.archive
    }

    fn tally(&self, page: u16) -> Tally {
        self.tallies.get(usize::from(page)).copied().unwrap_or_default()
    }

    fn set_tally(&mut self, page: u16, tally: Tally) {
        self.counting = self.counting.filter(|c| c.page != page);
        if let Some(t) = self.tallies.get_mut(usize::from(page)) {
            *t = tally;
        }
    }

    /// Activities on the page after the head that the log alone has.
    fn alone_on_next(&mut self) -> u32 {
        let (archive, next) = (self.archive, self.next());
        if let Some(alone) = self.tally(next).alone(&archive) {
            return alone.into();
        }
        let mut alone = 0u32;
        read::marks_on(&mut self.f, next, |marks| {
            alone = alone.saturating_add(marks.alone(&archive).into());
        });
        alone
    }

    /// Activities the log alone had that the ring dropped since [`Log::mount`]: the warning to give.
    #[must_use]
    pub fn dropped_alone(&self) -> u32 {
        self.dropped
    }

    /// Entries the log can take before the ring reaches the start of the activity being
    /// recorded or a page holding an activity it alone has: before [`Error::Full`], or before one
    /// is lost. A start takes the header and its marks' places, and two are kept for the
    /// stop: the samples still held in RAM, and the stop itself. Each of the rest is a quad-word
    /// of samples. A recording stopped with no samples held, after a marker, leaves one of the
    /// stop's two unused, so it takes one fewer. It reads no flash.
    pub fn headroom(&mut self) -> u32 {
        self.entries_before(|page| {
            self.rec.is_some_and(|r| r.first_page == page)
                || self.tally(page).alone(&self.archive) != Some(0)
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
        if self.rec.is_none() && room < u32::from(START_QUADS) {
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

    /// Marks activity `id`, as [`Log::mark`] does, finding it by reading every page.
    ///
    /// # Errors
    ///
    /// As [`Log::mark`]'s.
    #[cfg(any(test, feature = "std"))]
    pub fn mark_named(&mut self, id: WorkoutId, mark: Mark) -> Result<(), Error<F::Error>> {
        let s = self.find(id).ok_or(Error::NoSuchActivity)?;
        let marked = self.mark(&s, mark);
        for _ in 0..self.n {
            self.count_marks(u16::MAX);
        }
        marked
    }

    /// Marks the activity `s` lists, in the next of its places, unless it is marked so already. `s`
    /// may come from a [`Scan`], the activity since dropped. A reset during it leaves the activity
    /// marked or not, and otherwise as it was. [`Log::headroom`] may count it as one the log alone
    /// has until [`Log::count_marks`] is done.
    ///
    /// # Errors
    ///
    /// [`Error::Recording`] for the activity being recorded, [`Error::NoSuchActivity`] once its
    /// header is gone or another's is in its place, [`Error::MarksSpent`] with no place left, or the
    /// flash's once each place left failed. The activity is then not marked.
    pub fn mark(&mut self, s: &Summary, mark: Mark) -> Result<(), Error<F::Error>> {
        if self.recording() == Some(s.header.id()) {
            return Err(Error::Recording);
        }
        if (self.gone && s.at.page == self.next()) || !read::is_there(&mut self.f, s) {
            return Err(Error::NoSuchActivity);
        }
        let marks = read::marks_at(&mut self.f, s.at);
        if marks.has(mark) {
            return Ok(());
        }
        let entry = Entry::Mark(mark).encode();
        let mut failed = Error::MarksSpent;
        for n in marks.places(mark) {
            let quad = read::mark_quad(s.at, n);
            let programmed = self.f.program(s.at.page, quad, &entry);
            if self.f.read(s.at.page, quad) == Ok(entry) {
                let mut tally = self.tally(s.at.page);
                tally.mark(&marks, mark);
                self.set_tally(s.at.page, tally);
                self.uncounted |= bit(s.at.page);
                return Ok(());
            }
            if let Err(e) = programmed {
                failed = Error::Flash(e);
            }
        }
        Err(failed)
    }

    /// Counts new marks for [`Log::headroom`], reading up to `steps` quad-words more of the pages
    /// they are on, and an activity's marks with its header: whether all are counted. A mark
    /// or a start on one meanwhile begins it again.
    pub fn count_marks(&mut self, steps: u16) -> bool {
        let page = u16::try_from(self.uncounted.trailing_zeros()).unwrap_or(MAX_PAGES);
        if page >= MAX_PAGES {
            return true;
        }
        let mut c =
            self.counting.unwrap_or(Counting { page, quad: FIRST_ENTRY, tally: Tally::default() });
        for _ in 0..steps {
            let Some(quad) = (c.quad..=LAST_ENTRY).next() else {
                self.set_tally(c.page, c.tally);
                self.uncounted &= !bit(c.page);
                return self.uncounted == 0;
            };
            if let Some(marks) = read::marks_from(&mut self.f, Loc { page: c.page, quad }) {
                c.tally.add(&marks);
            }
            c.quad = quad.saturating_add(1);
        }
        self.counting = Some(c);
        false
    }

    /// The ring as [`Ring::read`] finds it, without reading flash.
    fn ring(&self) -> Ring {
        Ring { n: self.n, head: self.head, retired: self.gone }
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

    /// Begins listing the stored activities, oldest first, as they stand now.
    pub fn scan(&mut self) -> Scan {
        let ring = self.ring();
        let end = self.head.map(|(page, _)| Loc { page, quad: self.pos });
        let mut walker = Walker::new(ring, None, end);
        if self.gone {
            walker.next_page();
        }
        Scan {
            walker,
            lister: Lister::default(),
            taken: self.taken.wrapping_sub(self.gone.into()),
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
        let Entry::Activity(header) = self.place(Entry::Activity(header), true, START_QUADS)?
        else {
            return Err(Error::Unsupported);
        };
        let first_page = self.head.map_or(0, |(p, _)| p);
        let mut tally = self.tally(first_page);
        tally.add(&Marks::default());
        self.set_tally(first_page, tally);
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

    /// Ends a lap at `elapsed`, running or paused, `by` the wearer or its distance.
    ///
    /// # Errors
    ///
    /// [`Error::NotRecording`], [`Error::TimeWentBack`], [`Error::Unsupported`],
    /// [`Error::Full`], or the flash's.
    pub fn lap(&mut self, elapsed: u32, by: LapBy) -> Result<(), Error<F::Error>> {
        if self.rec.ok_or(Error::NotRecording)?.laps >= LAPS_MAX.saturating_sub(1) {
            return Err(Error::Unsupported);
        }
        self.marker(Marker::Lap(by), elapsed)?;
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
        self.ended(self.rec.map_or(0, |r| r.durable.samples));
        let stopped = flushed.and(placed.map(|_| ()));
        if self.loss.is_some() || stopped.is_err() {
            self.loss = Some(Loss::Earlier);
        }
        stopped
    }

    /// The recording over, the `seconds` of it sampled the newest of [`Log::room_left`]'s.
    fn ended(&mut self, seconds: u32) {
        if let Some(r) = self.rec.take() {
            self.recent.push(seconds, r.first_page);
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
        let dropping = self.alone_on_next();
        let seq = self.head.map_or(1, |(_, s)| s.saturating_add(1));
        let mut marks = 0;
        if let (Some((head, _)), PageState::Valid { .. }) =
            (self.head, page_state(&mut self.f, next))
        {
            // Should the head run out first, the erase goes ahead rather than wedge the ring.
            marks = read::retire_marks(&mut self.f, head);
            for quad in self.pos.max(LAST_ENTRY)..=RETIRE_LAST {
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
            if !self.gone {
                self.taken = self.taken.wrapping_add(1);
                self.gone = true;
            }
            self.dropped = self.dropped.saturating_add(dropping);
            self.set_tally(next, Tally::default());
            self.uncounted &= !bit(next);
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
        self.gone = false;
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

/// The marks on each page, walking every page.
fn tallies<F: Flash>(f: &mut F, ring: &Ring) -> [Tally; MAX_PAGES as usize] {
    let mut all = [Tally::default(); MAX_PAGES as usize];
    for k in 1..=ring.n {
        let Some(page) = ring.after_head(k) else { continue };
        let tally = read::tally_on(f, ring, k);
        if let Some(t) = all.get_mut(usize::from(page)) {
            *t = tally;
        }
    }
    all
}

fn next_page(page: u16, n: u16) -> u16 {
    page.checked_add(1).and_then(|p| p.checked_rem(n)).unwrap_or(0)
}
