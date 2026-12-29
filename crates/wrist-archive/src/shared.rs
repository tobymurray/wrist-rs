//! What takes a look at many records, the archive given up between one and the next: whoever else
//! needs it waits for one record's reads and not for the whole ring's.

use core::ops::{ControlFlow, DerefMut};

use embassy_futures::yield_now;

use wrist_flash::plan::crc32_continue;
use wrist_workout::Header;

use crate::archive::{Archive, Error, Record, Room, What};
use crate::card::{Card, Sector, Unit};
use crate::sector::Raw;
use crate::shape::{UNIT_BYTES, UNIT_SECTORS};
use crate::turns::Turns;

/// An archive many use, who take it first come, first served, as a [`Lock`](crate::Lock) gives it.
#[allow(async_fn_in_trait, reason = "one executor, one thread")]
pub trait Shared {
    type Card: Card;

    /// The archive, for one piece of work.
    ///
    /// # Errors
    ///
    /// Those of [`Archive::mount`], if it is mounted for this.
    async fn hold(&self) -> Result<impl DerefMut<Target = Archive<Self::Card>>, ErrorOf<Self>>;

    /// The turns it was mounted with.
    fn turns(&self) -> &'static Turns;
}

pub type ErrorOf<S> = Error<<<S as Shared>::Card as Card>::Error>;

/// What a list comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    Record(Record),
    /// This one does not read now, and may be held: whose workout it is, if that reads.
    Unread(u32, Option<Header>),
}

/// Record `seq`, if there is one or may be.
pub(crate) async fn look<C: Card>(
    a: &mut Archive<C>,
    seq: u32,
) -> Result<Option<Listed>, Error<C::Error>> {
    match a.record(seq).await {
        Ok(record) => Ok(record.map(Listed::Record)),
        Err(Error::Unread) => Ok(Some(Listed::Unread(seq, a.header(seq).await?))),
        Err(e) => Err(e),
    }
}

/// The oldest record held after `seq`: from 0, every record in turn, those that do not read too.
///
/// # Errors
///
/// The card's.
pub async fn next<S: Shared>(archive: &S, seq: u32) -> Result<Option<Listed>, ErrorOf<S>> {
    let mut last = seq;
    loop {
        let mut a = archive.hold().await?;
        let Some(numbers) = a.numbers() else { return Ok(None) };
        let Some(seq) = last.checked_add(1).map(|seq| seq.max(*numbers.start())) else {
            return Ok(None);
        };
        if seq > *numbers.end() {
            return Ok(None);
        }
        if let Some(listed) = look(&mut a, seq).await? {
            return Ok(Some(listed));
        }
        last = seq;
        drop(a);
        yield_now().await;
    }
}

/// What fits before a record not exported is let go.
///
/// # Errors
///
/// The card's.
pub async fn room<S: Shared>(archive: &S) -> Result<Room, ErrorOf<S>> {
    let mut seq = 0;
    loop {
        let looked = archive.hold().await?.room_step(seq).await?;
        match looked {
            ControlFlow::Break(room) => return Ok(room),
            ControlFlow::Continue(next) => seq = next,
        }
        yield_now().await;
    }
}

/// How a part of a record reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Its CRC is the one kept with it.
    Whole,
    Differs,
    /// Not all of it reads, on a card that does.
    Unread,
}

/// How a record reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checked {
    pub file: State,
    /// Of a workout's quad-words.
    pub raw: Option<State>,
}

impl Checked {
    #[must_use]
    pub fn is_whole(&self) -> bool {
        self.file == State::Whole && self.raw.is_none_or(|raw| raw == State::Whole)
    }
}

/// How far a part of a record was read, and the CRC of that.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Progress {
    done: u32,
    crc: u32,
}

impl Progress {
    pub const fn new() -> Self {
        Self { done: 0, crc: u32::MAX }
    }

    /// Reads the next unit of `record`'s file, or of its quad-words if `raw`, which is as `want`
    /// says; how the whole of it reads once that is known.
    pub async fn step<S: Shared>(
        &mut self,
        archive: &S,
        record: &Record,
        raw: bool,
        want: Raw,
        unit: &mut Unit,
    ) -> Result<Option<State>, ErrorOf<S>> {
        let left = want.len.saturating_sub(self.done);
        if left == 0 {
            return Ok(Some(if !self.crc == want.crc { State::Whole } else { State::Differs }));
        }
        let from = self.done.div_ceil(UNIT_BYTES).saturating_mul(UNIT_SECTORS);
        let mut a = archive.hold().await?;
        match a.read(record, raw, from, unit).await {
            Ok(()) => {}
            Err(Error::Card(_)) if a.answers().await => return Ok(Some(State::Unread)),
            Err(e) => return Err(e),
        }
        drop(a);
        let n = left.min(UNIT_BYTES);
        let bytes = usize::try_from(n).ok().and_then(|n| Sector::bytes_of(unit).get(..n));
        self.crc = crc32_continue(self.crc, bytes.unwrap_or_default());
        self.done = self.done.saturating_add(n);
        yield_now().await;
        Ok(None)
    }
}

/// Reads all of `record` through `unit` and compares its CRCs, or `None` for one let go meanwhile.
///
/// # Errors
///
/// The card's, if it no longer answers.
pub async fn check<S: Shared>(
    archive: &S,
    record: &Record,
    unit: &mut Unit,
) -> Result<Option<Checked>, ErrorOf<S>> {
    let raw = match record.what {
        What::Workout { raw, .. } => Some(raw),
        What::Capture { .. } => None,
    };
    let mut checked = Checked { file: State::Whole, raw: raw.map(|_| State::Whole) };
    let file = Raw { len: record.len, crc: record.crc };
    let parts = [(Some(file), Some(&mut checked.file)), (raw, checked.raw.as_mut())];
    for (is_raw, part) in [false, true].into_iter().zip(parts) {
        let (Some(want), Some(state)) = part else { continue };
        let mut read = Progress::new();
        *state = loop {
            match read.step(archive, record, is_raw, want, unit).await {
                Ok(None) => {}
                Ok(Some(state)) => break state,
                Err(Error::NoSuchRecord) => return Ok(None),
                Err(e) => return Err(e),
            }
        };
    }
    Ok(Some(checked))
}
