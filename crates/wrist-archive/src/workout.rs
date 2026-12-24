//! Moves workouts from the log to the archive.

use wrist_workout::fit::{write_fit_async, AsyncSink, FitOptions, RenderError, WriteError};
use wrist_workout::raw::{self, CopyError};
use wrist_workout::{Flash, Summary};

use crate::archive::{Appending, Archive, Error, Holds, New};
use crate::card::{Card, Unit};
use crate::sector::{Facts, Identity};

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

/// What a pass over the log does after a workout that was not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// Goes on: trying this one again would end the same.
    Next,
    /// Goes on, and is to be made again.
    NextThenAgain,
    /// Ends, and is to be made again: the card is away.
    StopThenAgain,
    /// Ends: none can be kept.
    Stop,
}

impl<E> NotKept<E> {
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
                | Error::Differs,
            ) => Then::Next,
            Self::Failed(_) | Self::Archive(Error::ReadBack | Error::Unread) => Then::NextThenAgain,
            Self::Archive(Error::Card(_)) => Then::StopThenAgain,
            Self::Archive(Error::Unclaimed | Error::Version(_) | Error::Spent) => Then::Stop,
        }
    }
}

/// Goes once over the workouts `next` gives, each the oldest after the number it is told, and has
/// `put` keep each; whether to go over them again later. One that is not kept does not end it while
/// another may be.
pub async fn pass<E>(
    mut next: impl AsyncFnMut(u32) -> Option<Summary>,
    mut put: impl AsyncFnMut(&Summary) -> Result<(), NotKept<E>>,
) -> bool {
    let (mut last, mut again) = (0, false);
    while let Some(s) = next(last).await {
        last = s.header.id;
        let Err(e) = put(&s).await else { continue };
        match e.then() {
            Then::Next => {}
            Then::NextThenAgain => again = true,
            Then::StopThenAgain => return true,
            Then::Stop => break,
        }
    }
    again
}

/// Puts the finished workout `s` lists in `archive`, its FIT file and its own quad-words, unless
/// it is there already; its number there. Awaits `pace` after each piece: others may write to
/// the log meanwhile, and what they change is an error here, never a wrong record.
///
/// # Errors
///
/// See [`NotKept`].
pub async fn keep<C: Card, F: Flash>(
    archive: &mut Archive<C>,
    log: &mut F,
    s: &Summary,
    options: &FitOptions<'_>,
    unit: &mut Unit,
    pace: impl AsyncFn(),
) -> Result<u32, NotKept<C::Error>> {
    match put(archive, log, s, options, unit, &pace).await {
        Err(NotKept::Archive(Error::Card(e))) if archive.index.answers().await => {
            Err(NotKept::Failed(e))
        }
        kept => kept,
    }
}

async fn put<C: Card, F: Flash>(
    archive: &mut Archive<C>,
    log: &mut F,
    s: &Summary,
    options: &FitOptions<'_>,
    unit: &mut Unit,
    pace: &impl AsyncFn(),
) -> Result<u32, NotKept<C::Error>> {
    let (raw_len, raw_crc) = raw::digest(log, s, pace).await.ok_or(NotKept::Gone)?;
    let identity = Identity {
        id: s.header.id,
        start_utc: s.header.start_utc,
        zone_quarters: s.header.zone_quarters,
        sport: s.header.sport,
        sub_sport: s.header.sub_sport,
        channels: s.header.channels.bits(),
    };
    let facts = Facts { duration: s.duration, laps: s.laps, heart_rate: s.heart_rate };
    let new = |fit_len| New { identity, facts, fit_len, raw_len, raw_crc };
    match archive.holds(&identity, raw_len, raw_crc).await? {
        Holds::Record(held) => return Ok(held.seq),
        Holds::Unread(seq) => {
            let to = Writing { room: Some((archive, unit)), held: Some(seq), new, to: None, pace };
            match write(log, s, options, to).await {
                // It does not hold the workout, or its commit does not take.
                Err(NotKept::Archive(Error::Differs | Error::ReadBack)) => {}
                confirmed => return confirmed,
            }
        }
        Holds::No => {}
    }
    let to = Writing { room: Some((archive, unit)), held: None, new, to: None, pace };
    write(log, s, options, to).await
}

async fn write<C: Card, F: Flash, N: Fn(u32) -> New, P: AsyncFn()>(
    log: &mut F,
    s: &Summary,
    options: &FitOptions<'_>,
    mut to: Writing<'_, C, N, P>,
) -> Result<u32, NotKept<C::Error>> {
    let pace = to.pace;
    match write_fit_async(log, s, options, pace, &mut to).await {
        Ok(_) => {}
        Err(WriteError::Sink(e)) => return Err(NotKept::Archive(e)),
        Err(WriteError::Source(e)) => return Err(NotKept::Render(e)),
    }
    let Some(mut to) = to.to else { return Err(NotKept::Gone) };
    match raw::copy(log, s, pace, async |quad| to.write(quad).await).await {
        Ok(()) => Ok(to.finish().await?),
        Err(CopyError::Sink(e)) => Err(NotKept::Archive(e)),
        Err(CopyError::Gone) => Err(NotKept::Gone),
    }
}

struct Writing<'a, C: Card, N, P> {
    /// Until the length is told.
    room: Option<(&'a mut Archive<C>, &'a mut Unit)>,
    /// The record that may hold it already.
    held: Option<u32>,
    /// The record for a FIT file of this length.
    new: N,
    /// From when the length is told.
    to: Option<Appending<'a, C>>,
    pace: &'a P,
}

impl<C: Card, N: Fn(u32) -> New, P: AsyncFn()> AsyncSink for &mut Writing<'_, C, N, P> {
    type Error = Error<C::Error>;

    async fn begin(&mut self, fit_len: u32) -> Result<(), Self::Error> {
        if let Some((archive, unit)) = self.room.take() {
            let new = (self.new)(fit_len);
            self.to = Some(match self.held {
                Some(seq) => archive.confirm(unit, seq, new).await?,
                None => archive.begin(unit, new).await?,
            });
        }
        Ok(())
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        if let Some(to) = &mut self.to {
            to.write(bytes).await?;
        }
        // The render's own `pace` is after each message, and one may come in many pieces.
        (self.pace)().await;
        Ok(())
    }
}
