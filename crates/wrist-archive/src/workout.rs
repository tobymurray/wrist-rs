//! Moves workouts from the log to the archive.

use core::ops::ControlFlow;
use core::sync::atomic::{AtomicBool, Ordering};

use wrist_workout::fit::{write_fit_async, AsyncSink, FitOptions, RenderError, WriteError};
use wrist_workout::raw::{self, CopyError};
use wrist_workout::{Flash, Kept, Log, Scan, Scanned, Standing, Summary};

use crate::archive::{Archive, Draft, Error, Holds, New, Record, Search, What};
use crate::card::{Card, Unit};
use crate::sector::{Facts, Raw};
use crate::shape::Part;
use crate::shared::{ErrorOf, Shared};

/// Why a workout was not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotKept<E> {
    Archive(Error<E>),
    /// The card failed it, and answers still.
    Failed(E),
    Render(RenderError),
    /// The log no longer holds it.
    Gone,
}

impl<E> From<Error<E>> for NotKept<E> {
    fn from(e: Error<E>) -> Self {
        Self::Archive(e)
    }
}

type NotKeptIn<S> = NotKept<<<S as Shared>::Card as Card>::Error>;

/// What a pass over the log does after a workout that was not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// Goes on: trying this one again would end the same.
    Next,
    /// Goes on, and is to be made again once a pin is let go.
    NextThenUnpinned,
    /// Goes on, and is to be made again.
    NextThenAgain,
    /// Ends, and is to be made again: the card is away.
    StopThenAgain,
    /// Ends: none can be kept.
    Stop,
}

impl<E> NotKept<E> {
    /// Not only for want of an archive, or for a pin that will be let go.
    #[must_use]
    pub const fn is_failure(&self) -> bool {
        !matches!(self, Self::Archive(Error::Unclaimed | Error::Pinned))
    }

    #[must_use]
    pub const fn then(&self) -> Then {
        match self {
            Self::Render(_)
            | Self::Gone
            | Self::Archive(
                Error::Changed
                | Error::Length
                | Error::TooLarge
                | Error::NoSuchRecord
                | Error::Differs
                | Error::InUse,
            ) => Then::Next,
            Self::Archive(Error::Pinned) => Then::NextThenUnpinned,
            Self::Failed(_) | Self::Archive(Error::ReadBack | Error::Unread | Error::Lost) => {
                Then::NextThenAgain
            }
            Self::Archive(Error::Card(_)) => Then::StopThenAgain,
            Self::Archive(
                Error::Unclaimed | Error::Version(_) | Error::Spent | Error::WrongPart,
            ) => Then::Stop,
        }
    }
}

/// When a pass over the log is to be made again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Again {
    /// Later.
    pub later: bool,
    /// Once a pin is let go ([`Turns::unpinned`](crate::Turns::unpinned)).
    pub unpinned: bool,
    /// A workout failed to be kept.
    pub failed: bool,
}

impl Again {
    /// Whether the wearer is to be told that a workout was not kept, once no more tries follow this
    /// pass; `told` if they were before it.
    #[must_use]
    pub const fn tells(self, told: bool) -> bool {
        self.failed || (told && self.unpinned)
    }
}

impl<C: Card> Archive<C> {
    /// What it holds now, for the log to tell its marks by; `None` from the captures' part, whose
    /// numbers are no workouts'.
    #[must_use]
    pub fn standing(&self) -> Option<Standing> {
        (self.part() != Part::Captures).then(|| {
            self.numbers().map_or(Standing::Nothing, |all| Standing::Holds {
                area: self.area().digest(),
                first: *all.start(),
                last: *all.end(),
            })
        })
    }

    fn kept(&self, seq: u32) -> Kept {
        Kept { area: self.area().digest(), seq }
    }
}

/// Whether the next pass is to ask the archive of every workout, whatever its marks say: a record one
/// tells of may have been given up. The first after a reset is, as the reset may have cut off one
/// that was to.
#[derive(Debug, Default)]
pub struct Asks {
    /// It is not to: `false` at first, so that a static of this takes no flash.
    done: AtomicBool,
}

impl Asks {
    #[must_use]
    pub const fn new() -> Self {
        Self { done: AtomicBool::new(false) }
    }

    pub fn all(&self) {
        self.done.store(false, Ordering::Relaxed);
    }

    /// Whether the pass now begun is to.
    pub fn take(&self) -> bool {
        !self.done.swap(true, Ordering::Relaxed)
    }

    /// One that was to ended with `again`: it may not have come to them all.
    pub fn ended(&self, again: Again) {
        if again.later || again.unpinned {
            self.all();
        }
    }
}

/// Finds the workouts a pass is to keep, the oldest first, in one scan of the log however many they
/// are: the scan waits while one is kept.
#[derive(Debug)]
pub struct NextToKeep {
    all: bool,
    scan: Option<Scan>,
}

impl NextToKeep {
    /// Those that wait for the archive, or `all` but those given up.
    #[must_use]
    pub const fn new(all: bool) -> Self {
        Self { all, scan: None }
    }

    /// Begins the scan, or takes it up to `steps` quad-words further ([`Log::scan_step`]): the next
    /// workout, or `None` after the last, once it comes to that.
    pub fn step<F: Flash>(&mut self, log: &mut Log<F>, steps: u16) -> ControlFlow<Option<Summary>> {
        let Some(mut scan) = self.scan.take() else {
            self.scan = Some(log.scan());
            return ControlFlow::Continue(());
        };
        let archive = if self.all { Standing::Nothing } else { log.archive() };
        for _ in 0..steps {
            let mut found = None;
            let scanned = log.scan_step(&mut scan, 1, |s| found = Some(*s));
            if scanned == Scanned::PageTaken {
                // Those found began no later than on that page, and went with it.
                return ControlFlow::Continue(());
            }
            if let Some(s) = found.filter(|s| s.marks.waits(&archive) && !s.recording) {
                self.scan = Some(scan);
                return ControlFlow::Break(Some(s));
            }
            if scanned == Scanned::Done {
                return ControlFlow::Break(None);
            }
        }
        self.scan = Some(scan);
        ControlFlow::Continue(())
    }
}

/// Goes once over the workouts `next` gives ([`NextToKeep`]) and has `put` keep each; when to go over
/// them again. One that is not kept does not end it while another may be.
pub async fn pass<E>(
    mut next: impl AsyncFnMut() -> Option<Summary>,
    mut put: impl AsyncFnMut(&Summary) -> Result<(), NotKept<E>>,
) -> Again {
    let mut again = Again::default();
    while let Some(s) = next().await {
        let Err(e) = put(&s).await else { continue };
        again.failed |= e.is_failure();
        match e.then() {
            Then::Next => {}
            Then::NextThenUnpinned => again.unpinned = true,
            Then::NextThenAgain => again.later = true,
            Then::StopThenAgain => {
                again.later = true;
                break;
            }
            Then::Stop => break,
        }
    }
    again
}

/// Puts the finished workout `s` lists in `archive`, its FIT file and its own quad-words, unless
/// it is there already; which record it is, for its mark ([`wrist_workout::Mark`]). It has the turn
/// only while it writes, and the archive only for a piece of work at a time. Awaits `pace` after
/// each: others may use the archive or write to the log meanwhile, and what they change is an error
/// here, never a wrong record.
///
/// # Errors
///
/// See [`NotKept`].
pub async fn keep<S: Shared, F: Flash>(
    archive: &S,
    log: &mut F,
    s: &Summary,
    options: &FitOptions<'_>,
    unit: &mut Unit,
    pace: impl AsyncFn(),
) -> Result<Kept, NotKeptIn<S>> {
    match put(archive, log, s, options, unit, &pace).await {
        Err(NotKept::Archive(Error::Card(e))) => {
            let answers = match archive.hold().await {
                Ok(mut a) => a.answers().await,
                Err(_) => false,
            };
            Err(if answers { NotKept::Failed(e) } else { Error::Card(e).into() })
        }
        kept => kept,
    }
}

async fn put<S: Shared, F: Flash>(
    archive: &S,
    log: &mut F,
    s: &Summary,
    options: &FitOptions<'_>,
    unit: &mut Unit,
    pace: &impl AsyncFn(),
) -> Result<Kept, NotKeptIn<S>> {
    if let Some(kept) = as_marked(&mut *archive.hold().await?, s).await? {
        return Ok(kept);
    }
    let mut search = Search::new(s.header);
    let held = loop {
        let mut a = archive.hold().await?;
        match a.holds_step(&mut search).await? {
            Some(Holds::Record(held)) if has_all(&held, s) => return Ok(a.kept(held.seq)),
            Some(held) => break held,
            None => {}
        }
        drop(a);
        pace().await;
    };
    let begun = match held {
        Holds::Unread(seq) => Some(seq),
        Holds::Record(_) | Holds::No => None,
    };
    let (len, crc) = raw::digest(log, s, pace).await.ok_or(NotKept::Gone)?;
    let facts = Facts { duration: s.duration, laps: s.laps, heart_rate: s.heart_rate };
    let new = |fit_len| New { header: s.header, facts, fit_len, raw: Raw { len, crc } };
    if begun.is_some() {
        let to = Writing { archive, unit: Some(&mut *unit), held: begun, new, to: None, pace };
        match write(log, s, options, to).await {
            // It does not hold the workout, its commit does not take, or it went meanwhile.
            Err(NotKept::Archive(Error::Differs | Error::ReadBack | Error::NoSuchRecord)) => {}
            confirmed => return confirmed,
        }
    }
    let to = Writing { archive, unit: Some(unit), held: None, new, to: None, pace };
    write(log, s, options, to).await
}

/// The record the workout's mark names, if it holds that still: a look at one record, where a
/// [`Search`] is through them all.
async fn as_marked<C: Card>(
    archive: &mut Archive<C>,
    s: &Summary,
) -> Result<Option<Kept>, Error<C::Error>> {
    let Some(kept) = s.marks.kept.filter(|kept| *kept == archive.kept(kept.seq)) else {
        return Ok(None);
    };
    archive.settle().await?;
    match archive.record(kept.seq).await {
        Ok(held) => Ok(held.filter(|held| has_all(held, s)).map(|_| kept)),
        Err(Error::Unread) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether `held` is the workout, with as many quad-words as the log now has of it.
fn has_all(held: &Record, s: &Summary) -> bool {
    matches!(held.what, What::Workout { header, raw, .. } if header == s.header && raw.len >= s.raw_bytes())
}

async fn write<S: Shared, F: Flash, N: Fn(u32) -> New, P: AsyncFn()>(
    log: &mut F,
    s: &Summary,
    options: &FitOptions<'_>,
    mut to: Writing<'_, S, N, P>,
) -> Result<Kept, NotKeptIn<S>> {
    let pace = to.pace;
    match write_fit_async(log, s, options, pace, &mut to).await {
        Ok(_) => {}
        Err(WriteError::Sink(e)) => return Err(NotKept::Archive(e)),
        Err(WriteError::Source(e)) => return Err(NotKept::Render(e)),
    }
    match raw::copy(log, s, pace, async |quad| to.put(quad).await).await {
        Ok(()) => {}
        Err(CopyError::Sink(e)) => return Err(NotKept::Archive(e)),
        Err(CopyError::Gone) => return Err(NotKept::Gone),
    }
    let (archive, Some(mut draft)) = (to.archive, to.to) else { return Err(NotKept::Gone) };
    while !archive.hold().await?.verify(&mut draft).await? {
        pace().await;
    }
    let mut archive = archive.hold().await?;
    let seq = archive.commit(draft).await?;
    Ok(archive.kept(seq))
}

struct Writing<'a, S, N, P> {
    archive: &'a S,
    /// Until the length is told.
    unit: Option<&'a mut Unit>,
    /// The record that may hold it already.
    held: Option<u32>,
    /// The record for a FIT file of this length.
    new: N,
    /// From when the length is told.
    to: Option<Draft<'a>>,
    pace: &'a P,
}

impl<S: Shared, N, P> Writing<'_, S, N, P> {
    async fn put(&mut self, bytes: &[u8]) -> Result<(), ErrorOf<S>> {
        match &mut self.to {
            Some(draft) => self.archive.hold().await?.write(draft, bytes).await,
            None => Ok(()),
        }
    }
}

impl<S: Shared, N: Fn(u32) -> New, P: AsyncFn()> AsyncSink for &mut Writing<'_, S, N, P> {
    type Error = ErrorOf<S>;

    async fn begin(&mut self, fit_len: u32) -> Result<(), Self::Error> {
        if let Some(unit) = self.unit.take() {
            let new = (self.new)(fit_len);
            let turn = self.archive.turns().turn().await;
            let mut archive = self.archive.hold().await?;
            self.to = Some(match self.held {
                Some(seq) => archive.confirm(turn, unit, seq, new).await?,
                None => archive.draft(turn, unit, new).await?,
            });
        }
        Ok(())
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        self.put(bytes).await?;
        // The render's own `pace` is after each message, and one may come in many pieces.
        (self.pace)().await;
        Ok(())
    }
}
