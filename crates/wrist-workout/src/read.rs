//! Reading the log back: the ring's order, each activity's events, and what recovery at boot
//! appends.

use core::ops::ControlFlow;

use crate::flash::Flash;
use crate::format::{
    Entry, Header, Marker, Quad, FIRST_ENTRY, HEADER_COPY_QUAD, HEADER_QUAD, KIND_ACTIVITY,
    LAST_ENTRY, MARKS, QUAD, QUADS_PER_PAGE, RETIRE_LAST, SAMPLE_BYTES, START_QUADS,
};
use crate::marks::{Mark, Marks, Tally};
use crate::name::Nonce;
#[cfg(any(test, feature = "std"))]
use crate::name::WorkoutId;
use crate::record::{LapBy, Recent};
use crate::sample::Sample;

/// Where a quad-word is: its page in the log's region and its index in the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loc {
    /// The page, from 0.
    pub page: u16,
    /// The quad-word in the page.
    pub quad: u16,
}

/// What either copy of a page's header says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageState {
    /// One of ours, in the ring at `seq`, starting with the rest of `continuing`.
    Valid { seq: u32, continuing: Option<Nonce> },
    /// Retired, erased, torn, another format's, another ring's or someone else's: not in the ring.
    Other,
}

pub(crate) fn read_quad<F: Flash>(f: &mut F, page: u16, quad: u16) -> Quad {
    let ring = f.pages();
    f.read(page, quad).map_or(Quad::Invalid, |q| Quad::decode(&q, ring))
}

/// By the newer copy: an erase may leave one of the page's last use, which refuses the new one.
pub(crate) fn page_state<F: Flash>(f: &mut F, page: u16) -> PageState {
    [HEADER_QUAD, HEADER_COPY_QUAD]
        .into_iter()
        .filter_map(|quad| match read_quad(f, page, quad) {
            Quad::Entry(Entry::Page { seq, continuing, .. }) => Some((seq, continuing)),
            _ => None,
        })
        .max_by_key(|&(seq, _)| seq)
        .map_or(PageState::Other, |(seq, continuing)| PageState::Valid { seq, continuing })
}

/// The ring: its pages and the newest one, the head, with its sequence number. Pages are
/// written in turn, so the page after the head is the oldest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ring {
    pub n: u16,
    pub head: Option<(u16, u32)>,
    /// The head holds a retire mark: the page after the head, the oldest, is being taken and is
    /// not read, whatever it still holds.
    pub retired: bool,
}

impl Ring {
    pub(crate) fn read<F: Flash>(f: &mut F) -> Self {
        let n = f.pages();
        let mut newest: Option<(u32, u16)> = None;
        for page in 0..n {
            if let PageState::Valid { seq, .. } = page_state(f, page) {
                newest = newest.max(Some((seq, page)));
            }
        }
        let head = newest.map(|(seq, page)| (page, seq));
        let retired = head.is_some_and(|(page, _)| retire_marks(f, page) > 0);
        Self { n, head, retired }
    }

    /// The page `k` places after the head: 1 is the oldest, `n` the head.
    pub(crate) fn after_head(&self, k: u16) -> Option<u16> {
        let (head, _) = self.head?;
        let n = u32::from(self.n);
        let p = u32::from(head).checked_add(u32::from(k))?.checked_rem(n)?;
        u16::try_from(p).ok()
    }

    /// The page `k` places after the head: an [`Item::Page`], or an [`Item::Gap`] if it is not in
    /// the ring.
    pub(crate) fn page<F: Flash>(&self, f: &mut F, k: u16) -> Item {
        let expected =
            self.head.and_then(|(_, seq)| seq.checked_sub(u32::from(self.n.saturating_sub(k))));
        match self.after_head(k).map(|page| page_state(f, page)) {
            Some(PageState::Valid { seq, continuing })
                if Some(seq) == expected && !(k == 1 && self.retired) =>
            {
                Item::Page { continuing }
            }
            _ => Item::Gap,
        }
    }

    /// How many places after the head `page` is, 1 to `n`.
    pub(crate) fn places_after_head(&self, page: u16) -> Option<u16> {
        let (head, _) = self.head?;
        let n = u32::from(self.n);
        let k = u32::from(page).checked_add(n)?.checked_sub(u32::from(head))?.checked_rem(n)?;
        u16::try_from(if k == 0 { n } else { k }).ok()
    }
}

/// The retire marks `page` holds: quad-words past its entries, or in its last when a mark took
/// it, that read as one.
pub(crate) fn retire_marks<F: Flash>(f: &mut F, page: u16) -> usize {
    (LAST_ENTRY..=RETIRE_LAST)
        .filter(|&q| read_quad(f, page, q) == Quad::Entry(Entry::Retire))
        .count()
}

/// One step through the ring, oldest first.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Item {
    /// A page of the ring begins, continuing `continuing`.
    Page { continuing: Option<Nonce> },
    /// A page that is not in the ring where one should be: what came before it is cut off.
    Gap,
    /// A quad-word that is not an entry and not erased.
    Bad(Loc),
    /// An entry.
    Entry(Loc, Entry),
}

/// A walk through the ring's items, oldest first, a quad-word at a time: from `from` (an
/// entry's place, or the oldest page's start) to the head's last entry, or up to `end` in the
/// head.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Walker {
    ring: Ring,
    /// The page being walked, as places after the head; past the ring's when done.
    k: u16,
    /// The next quad-word to read in it, or `None` before its header is read.
    quad: Option<u16>,
    from: Option<Loc>,
    end: Option<Loc>,
}

/// What one step of a [`Walker`] came to.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Step {
    Item(Item),
    /// A quad-word that is no item, or a page passed.
    Nothing,
    Done,
}

impl Walker {
    pub(crate) fn new(ring: Ring, from: Option<Loc>, end: Option<Loc>) -> Self {
        let k = match (ring.head, from) {
            (None, _) => u16::MAX,
            (Some(_), Some(loc)) => ring.places_after_head(loc.page).unwrap_or(u16::MAX),
            (Some(_), None) => 1,
        };
        Self { ring, k, quad: None, from, end }
    }

    /// How many places after the head the page being walked is: those before it are done.
    pub(crate) fn place(&self) -> u16 {
        self.k
    }

    pub(crate) fn next_page(&mut self) {
        self.k = self.k.saturating_add(1);
        self.quad = None;
        self.from = None;
    }

    /// Reads a page's header copies, or one quad-word.
    pub(crate) fn step<F: Flash>(&mut self, f: &mut F) -> Step {
        if self.ring.head.is_none() || self.k > self.ring.n {
            return Step::Done;
        }
        let Some(page) = self.ring.after_head(self.k) else {
            self.k = u16::MAX;
            return Step::Done;
        };
        let Some(quad) = self.quad else {
            let k = self.k;
            let item = self.ring.page(f, k);
            let gap = matches!(item, Item::Gap);
            return match self.from {
                // A place from before a reset, on a page no longer in the ring: nothing there.
                Some(_) if gap => {
                    self.k = u16::MAX;
                    Step::Done
                }
                Some(loc) => {
                    self.quad = Some(loc.quad);
                    Step::Nothing
                }
                None if gap => {
                    self.next_page();
                    Step::Item(item)
                }
                None => {
                    self.quad = Some(FIRST_ENTRY);
                    Step::Item(item)
                }
            };
        };
        let end =
            self.end.filter(|e| e.page == page).map_or(LAST_ENTRY.saturating_add(1), |e| e.quad);
        if quad > LAST_ENTRY || quad >= end {
            self.next_page();
            return Step::Nothing;
        }
        self.quad = Some(quad.saturating_add(1));
        match read_quad(f, page, quad) {
            Quad::Erased | Quad::Entry(Entry::Retire) => Step::Nothing,
            Quad::Entry(Entry::Page { .. }) | Quad::Invalid | Quad::Foreign { .. } => {
                Step::Item(Item::Bad(Loc { page, quad }))
            }
            Quad::Entry(e) => Step::Item(Item::Entry(Loc { page, quad }, e)),
        }
    }
}

/// Visits the ring's items from `from` (an entry's place, or the oldest page's start) to the
/// head's last entry, until `visit` breaks.
pub(crate) fn walk_ring<F: Flash>(
    f: &mut F,
    ring: &Ring,
    from: Option<Loc>,
    mut visit: impl FnMut(Item) -> ControlFlow<()>,
) {
    let mut w = Walker::new(*ring, from, None);
    // A page takes fewer steps than it has quad-words.
    for _ in 0..u32::from(ring.n).saturating_mul(u32::from(QUADS_PER_PAGE)) {
        match w.step(f) {
            Step::Done => return,
            Step::Nothing => {}
            Step::Item(item) => {
                if visit(item).is_break() {
                    return;
                }
            }
        }
    }
}

/// The marks of the activities with their header on `page`, each handed to `each`: what taking it
/// would drop, whether or not the page's own header still reads.
pub(crate) fn marks_on<F: Flash>(f: &mut F, page: u16, mut each: impl FnMut(&Marks)) {
    for quad in FIRST_ENTRY..=LAST_ENTRY {
        if let Some(marks) = marks_from(f, Loc { page, quad }) {
            each(&marks);
        }
    }
}

/// The marks of the activity whose header is at `at`, if one is.
pub(crate) fn marks_from<F: Flash>(f: &mut F, at: Loc) -> Option<Marks> {
    let ring = f.pages();
    // Only what may be a header has its CRC taken, which is slow.
    let header = f.read(at.page, at.quad).is_ok_and(|q| {
        q[0] == KIND_ACTIVITY && matches!(Quad::decode(&q, ring), Quad::Entry(Entry::Activity(_)))
    });
    header.then(|| marks_at(f, at))
}

/// [`marks_on`] the page `k` places after the head (1 is the oldest), added up: none if it is not
/// in the ring.
pub(crate) fn tally_on<F: Flash>(f: &mut F, ring: &Ring, k: u16) -> Tally {
    let mut tally = Tally::default();
    if let (Some(page), Item::Page { .. }) = (ring.after_head(k), ring.page(f, k)) {
        marks_on(f, page, |marks| tally.add(marks));
    }
    tally
}

/// Which of the places for the marks of the activity whose header is at `header` is at `at`.
fn mark_place(header: Loc, at: Loc) -> Option<u16> {
    let n = at.quad.checked_sub(header.quad)?.checked_sub(1)?;
    (at.page == header.page && n < MARKS).then_some(n)
}

/// The mark in one of those places, or `None` for one that a reset tore or that does not read.
fn mark_in(item: &Item) -> Option<Mark> {
    match item {
        Item::Entry(_, Entry::Mark(mark)) => Some(*mark),
        _ => None,
    }
}

/// The marks of the activity whose header is at `at`, as they are now.
pub(crate) fn marks_at<F: Flash>(f: &mut F, at: Loc) -> Marks {
    let mut marks = Marks::default();
    for n in 0..MARKS {
        match read_quad(f, at.page, mark_quad(at, n)) {
            Quad::Erased | Quad::Entry(Entry::Retire) => {}
            Quad::Entry(Entry::Mark(mark)) => marks.take(n, Some(mark)),
            // A header that failed and reads whole since: those from here on are the next one's.
            Quad::Entry(Entry::Activity(_)) => {
                marks.used = MARKS;
                break;
            }
            _ => marks.take(n, None),
        }
    }
    marks
}

/// The quad-word of place `n` for a mark of the activity whose header is at `at`.
pub(crate) fn mark_quad(at: Loc, n: u16) -> u16 {
    at.quad.saturating_add(1).saturating_add(n)
}

/// How an activity ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// Stopped.
    Stopped,
    /// A reset ended it, and recovery closed it at its last sample.
    ClosedAfterReset,
    /// Nothing closed it and nothing follows it: being recorded, or awaiting recovery. It
    /// reads as ending at its last sample.
    Open,
    /// Nothing closed it, but another activity or a damaged page follows it: it ends at its
    /// last sample.
    Cut,
}

/// What a stored activity amounts to, for a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    /// Its header.
    pub header: Header,
    /// Where its header is.
    pub at: Loc,
    /// Seconds from the start to the end.
    pub duration: u32,
    /// Seconds the timer ran.
    pub timer: u32,
    /// Seconds with a sample, with a reading or not.
    pub samples: u32,
    /// Average (rounded half up) and maximum heart rate over the readings, leaving out a
    /// strap's 0 (no contact) as the FIT file does.
    pub heart_rate: Option<(u8, u8)>,
    /// Laps marked; the activity has one more.
    pub laps: u32,
    /// The wall clock's steps during it, added up, in seconds.
    pub clock_steps: i64,
    /// Flash its entries take, in bytes.
    pub bytes: u32,
    /// Quad-words among its entries that could not be read, and entries that made no sense
    /// where they were (a pause while paused, say), skipped.
    pub damaged: u32,
    /// How it ended.
    pub ending: Ending,
    /// Whether it is being recorded now.
    pub recording: bool,
    /// Where else it is, by its marks ([`crate::Log::mark`]).
    pub marks: Marks,
}

/// What the places for an activity's marks take.
#[allow(clippy::cast_possible_truncation, reason = "a quad-word's 16")]
const MARK_BYTES: u32 = MARKS as u32 * QUAD as u32;

impl Summary {
    /// Whether its samples can be read: its channels are ones this crate knows. If not, a full
    /// quad-word of samples counts no seconds: one that ends it, with no marker after, ends it
    /// at its first.
    #[must_use]
    pub const fn readable(&self) -> bool {
        self.header.channels.frame_len().is_some()
    }

    /// The bytes [`crate::raw::copy`] hands over: all but its marks' places.
    #[must_use]
    pub const fn raw_bytes(&self) -> u32 {
        self.bytes.saturating_sub(MARK_BYTES)
    }
}

/// One thing that happened in an activity, with its time in seconds since the start. Times
/// never go back, and the start is at 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// It started.
    Start(Header),
    /// One second's sample.
    Sample { elapsed: u32, sample: Sample },
    /// The timer paused.
    Pause(u32),
    /// The timer resumed.
    Resume(u32),
    /// A lap ended.
    Lap(u32, LapBy),
    /// The wall clock stepped by `delta` seconds; elapsed time did not.
    ClockStep { elapsed: u32, delta: i32 },
    /// It ended.
    End { elapsed: u32, ending: Ending },
}

/// The most events one quad-word gives: a resume and a second to each byte of its samples.
pub(crate) const EVENTS_MAX: usize = SAMPLE_BYTES + 1;

/// What an item is to the activity being decoded.
enum Taken {
    /// Its quad-word there: an entry, or damage.
    Own(Loc),
    /// One of its marks, or a page of its.
    Nothing,
    /// It ends the activity, with the quad-word there if that is the activity's.
    Ends(Option<Loc>),
}

/// Follows one activity's entries.
#[derive(Debug)]
struct Decoder {
    header: Header,
    at: Loc,
    frame: Option<usize>,
    cursor: u32,
    running: bool,
    since: u32,
    timer: u32,
    samples: u32,
    readings: u32,
    hr_sum: u64,
    hr_max: u8,
    laps: u32,
    clock: i64,
    quads: u32,
    damaged: u32,
    marks: Marks,
    ending: Ending,
}

impl Decoder {
    fn new(header: Header, at: Loc) -> Self {
        Self {
            header,
            at,
            frame: header.channels.frame_len().filter(|&l| l > 0).map(usize::from),
            cursor: 0,
            running: true,
            since: 0,
            timer: 0,
            samples: 0,
            readings: 0,
            hr_sum: 0,
            hr_max: 0,
            laps: 0,
            clock: 0,
            quads: u32::from(START_QUADS),
            damaged: 0,
            marks: Marks::default(),
            ending: Ending::Open,
        }
    }

    /// Takes the item after those taken: whether it is this activity's, and whether it ends it.
    fn take<E>(
        &mut self,
        item: Item,
        emit: &mut impl FnMut(Event) -> Result<(), E>,
    ) -> Result<Taken, E> {
        Ok(match item {
            Item::Page { continuing } if continuing == Some(self.header.nonce) => Taken::Nothing,
            Item::Page { .. } | Item::Gap | Item::Entry(_, Entry::Activity(_)) => {
                if matches!(item, Item::Entry(at, _) if mark_place(self.at, at).is_some()) {
                    self.marks.used = MARKS;
                }
                self.ending = Ending::Cut;
                Taken::Ends(None)
            }
            Item::Bad(at) | Item::Entry(at, _) if mark_place(self.at, at).is_some() => {
                if let Some(n) = mark_place(self.at, at) {
                    self.marks.take(n, mark_in(&item));
                }
                Taken::Nothing
            }
            Item::Bad(at) => {
                self.quads = self.quads.saturating_add(1);
                self.damaged = self.damaged.saturating_add(1);
                Taken::Own(at)
            }
            Item::Entry(at, e) => match self.feed(&e, emit)? {
                Some(ending) => {
                    self.ending = ending;
                    Taken::Ends(Some(at))
                }
                None => Taken::Own(at),
            },
        })
    }

    /// A marker's time, never before what came before it.
    fn at_least(&mut self, t: u32) -> u32 {
        if t < self.cursor {
            self.damaged = self.damaged.saturating_add(1);
        }
        let t = t.max(self.cursor);
        self.cursor = t;
        t
    }

    fn run_to(&mut self, t: u32) {
        if self.running {
            self.timer = self.timer.saturating_add(t.saturating_sub(self.since));
        }
        self.since = t;
    }

    /// Takes an entry; `Some` once it ends the activity.
    fn feed<E>(
        &mut self,
        entry: &Entry,
        emit: &mut impl FnMut(Event) -> Result<(), E>,
    ) -> Result<Option<Ending>, E> {
        self.quads = self.quads.saturating_add(1);
        match *entry {
            Entry::Samples { elapsed, count, bytes } => {
                self.samples(elapsed, count, &bytes, emit)?;
            }
            Entry::FullSamples { elapsed, bytes } => {
                let count = self.header.channels.frames_per_quad().unwrap_or(0);
                self.samples(elapsed, count, &bytes, emit)?;
            }
            Entry::Marker { marker, elapsed } => {
                let t = self.at_least(elapsed);
                match marker {
                    Marker::Pause if self.running => {
                        self.run_to(t);
                        self.running = false;
                        emit(Event::Pause(t))?;
                    }
                    Marker::Resume if !self.running => {
                        self.run_to(t);
                        self.running = true;
                        emit(Event::Resume(t))?;
                    }
                    Marker::Pause | Marker::Resume => {
                        self.damaged = self.damaged.saturating_add(1);
                    }
                    Marker::Lap(by) => {
                        self.laps = self.laps.saturating_add(1);
                        emit(Event::Lap(t, by))?;
                    }
                    Marker::Stop => return Ok(Some(Ending::Stopped)),
                    Marker::Closed => return Ok(Some(Ending::ClosedAfterReset)),
                }
            }
            Entry::Clock { elapsed, delta } => {
                let t = self.at_least(elapsed);
                self.clock = self.clock.saturating_add(i64::from(delta));
                emit(Event::ClockStep { elapsed: t, delta })?;
            }
            Entry::Activity(_) | Entry::Page { .. } | Entry::Retire | Entry::Mark(_) => {
                self.damaged = self.damaged.saturating_add(1);
            }
        }
        Ok(None)
    }

    /// `count` frames from `bytes`, the first at `elapsed`.
    fn samples<E>(
        &mut self,
        elapsed: u32,
        count: u8,
        bytes: &[u8],
        emit: &mut impl FnMut(Event) -> Result<(), E>,
    ) -> Result<(), E> {
        if elapsed < self.cursor {
            self.damaged = self.damaged.saturating_add(1);
            return Ok(());
        }
        if !self.running {
            // Only a resume lets samples in: theirs was lost.
            self.run_to(elapsed);
            self.running = true;
            emit(Event::Resume(elapsed))?;
        }
        self.cursor = elapsed;
        let Some(len) = self.frame else {
            // Unknown channels: a partial quad-word's seconds still count; a full one's are
            // unknown.
            self.cursor = self.cursor.saturating_add(u32::from(count));
            return Ok(());
        };
        let frames = usize::from(count);
        if frames.checked_mul(len).is_none_or(|n| n > bytes.len()) {
            self.damaged = self.damaged.saturating_add(1);
            return Ok(());
        }
        for frame in bytes.chunks_exact(len).take(frames) {
            let elapsed = self.cursor;
            self.cursor = self.cursor.saturating_add(1);
            self.samples = self.samples.saturating_add(1);
            let Some(sample) = Sample::decode(self.header.channels, frame) else { continue };
            if let Some(hr) = sample.heart_rate {
                self.readings = self.readings.saturating_add(1);
                self.hr_sum = self.hr_sum.saturating_add(u64::from(hr));
                self.hr_max = self.hr_max.max(hr);
            }
            emit(Event::Sample { elapsed, sample })?;
        }
        Ok(())
    }

    /// The flash its entries take, in bytes.
    fn bytes(&self) -> u32 {
        self.quads.saturating_mul(16)
    }

    /// What was taken amounts to.
    fn summary(mut self) -> Summary {
        let t = self.cursor;
        self.run_to(t);
        let n = u64::from(self.readings);
        let heart_rate = self
            .hr_sum
            .saturating_add(n / 2)
            .checked_div(n)
            .map(|avg| (u8::try_from(avg).unwrap_or(u8::MAX), self.hr_max));
        Summary {
            header: self.header,
            at: self.at,
            duration: t,
            timer: self.timer,
            samples: self.samples,
            heart_rate,
            laps: self.laps,
            clock_steps: self.clock,
            bytes: self.bytes(),
            damaged: self.damaged,
            ending: self.ending,
            recording: false,
            marks: self.marks,
        }
    }
}

/// Sums up activities from the ring's items, oldest first.
#[derive(Debug, Default)]
pub(crate) struct Lister {
    open: Option<Decoder>,
}

impl Lister {
    /// Takes the next item; returns the activity it ends, if any.
    pub(crate) fn take(&mut self, item: Item) -> Option<Summary> {
        let ended = self.open.as_mut().is_some_and(|d| {
            let Ok(taken) = d.take(item, &mut |_| Ok::<(), core::convert::Infallible>(()));
            matches!(taken, Taken::Ends(_))
        });
        let summary = if ended { self.finish() } else { None };
        if let Item::Entry(at, Entry::Activity(h)) = item {
            self.open = Some(Decoder::new(h, at));
        }
        summary
    }

    /// The activity still open when the items ran out.
    pub(crate) fn finish(&mut self) -> Option<Summary> {
        self.open.take().map(Decoder::summary)
    }
}

/// Every activity in the log, oldest first, as `found` is handed each, reading every page in
/// one go.
#[cfg(any(test, feature = "std"))]
pub fn list<F: Flash>(f: &mut F, found: impl FnMut(&Summary)) {
    each(f, found);
}

/// The activity named `id`, if the log holds it, reading every page in one go.
#[cfg(any(test, feature = "std"))]
pub fn find<F: Flash>(f: &mut F, id: WorkoutId) -> Option<Summary> {
    let mut hit = None;
    each(f, |s| {
        if s.header.id() == id {
            hit = Some(*s);
        }
    });
    hit
}

fn each<F: Flash>(f: &mut F, mut found: impl FnMut(&Summary)) {
    let ring = Ring::read(f);
    let mut lister = Lister::default();
    walk_ring(f, &ring, None, |item| {
        if let Some(s) = lister.take(item) {
            found(&s);
        }
        ControlFlow::Continue(())
    });
    if let Some(s) = lister.finish() {
        found(&s);
    }
}

/// Whether the activity `s` lists is still at its place, by its whole header.
pub(crate) fn is_there<F: Flash>(f: &mut F, s: &Summary) -> bool {
    read_quad(f, s.at.page, s.at.quad) == Quad::Entry(Entry::Activity(s.header))
}

/// Reads one activity, a quad-word at a time.
#[derive(Debug)]
pub(crate) struct Follow {
    walker: Walker,
    /// `None` until its header is read.
    decoder: Option<Decoder>,
    listed: Summary,
}

/// What one step of a [`Follow`] came to.
pub(crate) enum Followed {
    /// The quad-word there is the activity's: its header, or an entry or damage after it.
    Own(Loc),
    /// Nothing of the activity's: a mark, a page's header or erased flash.
    Nothing,
    /// The activity ended, with the quad-word there if one ended it.
    Ended(Option<Loc>),
    /// The activity is not there, or no longer is.
    Gone,
}

impl Follow {
    /// The activity `s` lists. Reads the page headers.
    pub(crate) fn new<F: Flash>(f: &mut F, s: &Summary) -> Self {
        let walker = Walker::new(Ring::read(f), Some(s.at), None);
        Self { walker, decoder: None, listed: *s }
    }

    /// Reads a quad-word, handing `emit` what it holds. Not to be called once ended.
    pub(crate) fn step<F: Flash, E>(
        &mut self,
        f: &mut F,
        emit: &mut impl FnMut(Event) -> Result<(), E>,
    ) -> Result<Followed, E> {
        let step = self.walker.step(f);
        // The ring takes its first page before the rest: with its header there, so are they.
        if !is_there(f, &self.listed) {
            return Ok(Followed::Gone);
        }
        let Some(d) = &mut self.decoder else {
            return Ok(match step {
                Step::Nothing => Followed::Nothing,
                Step::Item(Item::Entry(at, Entry::Activity(h))) => {
                    self.decoder = Some(Decoder::new(h, at));
                    emit(Event::Start(h))?;
                    Followed::Own(at)
                }
                Step::Item(_) | Step::Done => Followed::Gone,
            });
        };
        let last = match step {
            Step::Nothing => return Ok(Followed::Nothing),
            Step::Done => None,
            Step::Item(item) => match d.take(item, emit)? {
                Taken::Own(at) => return Ok(Followed::Own(at)),
                Taken::Nothing => return Ok(Followed::Nothing),
                Taken::Ends(at) => at,
            },
        };
        // A page erased or damaged since it was listed leaves fewer.
        if d.bytes() != self.listed.bytes {
            return Ok(Followed::Gone);
        }
        emit(Event::End { elapsed: d.cursor, ending: d.ending })?;
        Ok(Followed::Ended(last))
    }
}

/// Hands `emit` every event of the activity `s` lists, ending with [`Event::End`], in one go, and
/// returns its summary; `None` if it is not there.
///
/// # Errors
///
/// The first error `emit` returns, which stops the walk.
#[cfg(any(test, feature = "std"))]
pub fn events<F: Flash, E>(
    f: &mut F,
    s: &Summary,
    mut emit: impl FnMut(Event) -> Result<(), E>,
) -> Result<Option<Summary>, E> {
    let mut follow = Follow::new(f, s);
    loop {
        match follow.step(f, &mut emit)? {
            Followed::Own(_) | Followed::Nothing => {}
            Followed::Ended(_) => return Ok(follow.decoder.map(Decoder::summary)),
            Followed::Gone => return Ok(None),
        }
    }
}

/// What recovery at boot finds, and the entry it appends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recovery {
    /// The newest activity, as it reads before recovery.
    pub last: Option<Summary>,
    /// The quad-word to program, and where, to close the newest activity at its last sample:
    /// only for one left [`Ending::Open`] by a reset. From [`recover`], its place in the head
    /// page, or `None` if the head is full; from [`crate::Log::mount`], where it was
    /// programmed, which may be a new page, or `None` if it was not. Unclosed, the activity
    /// reads as ending at its last sample all the same.
    pub close: Option<(Loc, [u8; QUAD])>,
    /// Where the next entry goes in the head page: one quad-word past the last that is not
    /// erased, or past the last place for a header's marks if that is later, since a program a
    /// reset interrupted may read as erased and still refuse a second program. Past
    /// [`LAST_ENTRY`] means the next entry needs a new page.
    pub(crate) next: Option<Loc>,
    pub(crate) head_seq: Option<u32>,
    /// The lengths of the newest activities that ended.
    pub(crate) recent: Recent,
    /// The format of a log that is there and is not read, if none of this one is: its pages are
    /// taken in turn.
    pub other_format: Option<u8>,
}

/// What recovery would do to `f`, which it only reads.
pub fn recover<F: Flash>(f: &mut F) -> Recovery {
    let ring = Ring::read(f);
    let mut last: Option<Summary> = None;
    let mut recent = Recent::new();
    each(f, |s| {
        last = Some(*s);
        if s.ending != Ending::Open {
            recent.push(s.samples, s.at.page);
        }
    });
    let next = ring.head.map(|(page, _)| {
        // Past the entries only retire marks go, each where it reads erased: an ECC error there
        // takes no room from them.
        let used = (FIRST_ENTRY..=RETIRE_LAST)
            .rev()
            .find(|&q| f.read(page, q).map_or(q <= LAST_ENTRY, |w| w != [0xFF; QUAD]))
            .unwrap_or(HEADER_QUAD);
        // After a header, or a mark with nothing after it, past the marks' places too.
        let header = (0..START_QUADS).find_map(|n| {
            let quad = used.checked_sub(n)?;
            matches!(read_quad(f, page, quad), Quad::Entry(Entry::Activity(_))).then_some(quad)
        });
        let last = header.map_or(used, |quad| quad.saturating_add(MARKS));
        Loc { page, quad: last.saturating_add(2) }
    });
    let close = match (last, next) {
        (Some(s), Some(at)) if s.ending == Ending::Open && at.quad <= LAST_ENTRY => {
            let marker = Entry::Marker { marker: Marker::Closed, elapsed: s.duration };
            Some((at, marker.encode()))
        }
        _ => None,
    };
    let other_format = if ring.head.is_none() { other_format(f) } else { None };
    Recovery { last, close, next, head_seq: ring.head.map(|(_, s)| s), recent, other_format }
}

/// The format of the first page that has a header of another.
fn other_format<F: Flash>(f: &mut F) -> Option<u8> {
    (0..f.pages()).find_map(|page| {
        [HEADER_QUAD, HEADER_COPY_QUAD].into_iter().find_map(|quad| {
            match read_quad(f, page, quad) {
                Quad::Foreign { version } => Some(version),
                _ => None,
            }
        })
    })
}
