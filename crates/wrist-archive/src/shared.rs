//! What takes a look at many records, the archive given up between one and the next: whoever else
//! needs it waits for one record's reads and not for the whole ring's.

use core::ops::{ControlFlow, DerefMut};

use embassy_futures::yield_now;

use wrist_flash::plan::crc32_continue;

use crate::archive::{Archive, Error, Record, Room, What};
use crate::card::{Card, Sector, Unit};
use crate::sector::Raw;
use crate::shape::UNIT_SECTORS;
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
    /// This one does not read now, and may be held.
    Unread(u32),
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
        match a.record(seq).await {
            Ok(Some(r)) => return Ok(Some(Listed::Record(r))),
            Ok(None) => last = seq,
            Err(Error::Unread) => return Ok(Some(Listed::Unread(seq))),
            Err(e) => return Err(e),
        }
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
        let (mut crc, mut left, mut at) = (u32::MAX, want.len, 0u32);
        while left > 0 {
            let mut held = archive.hold().await?;
            match held.read(record, is_raw, at, unit).await {
                Ok(()) => {}
                Err(Error::NoSuchRecord) => return Ok(None),
                Err(Error::Card(_)) if held.answers().await => {
                    *state = State::Unread;
                    break;
                }
                Err(e) => return Err(e),
            }
            drop(held);
            let bytes = Sector::bytes_of(unit);
            let n = usize::try_from(left).unwrap_or(bytes.len()).min(bytes.len());
            crc = crc32_continue(crc, bytes.get(..n).unwrap_or_default());
            left = left.saturating_sub(u32::try_from(n).unwrap_or(u32::MAX));
            at = at.saturating_add(UNIT_SECTORS);
            yield_now().await;
        }
        if left == 0 && !crc != want.crc {
            *state = State::Differs;
        }
    }
    Ok(Some(checked))
}
