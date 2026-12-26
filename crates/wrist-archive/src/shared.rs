//! What takes a look at many records, the archive given up between one and the next: whoever else
//! needs it waits for one record's reads and not for the whole ring's.

use core::ops::{ControlFlow, DerefMut};

use embassy_futures::yield_now;

use crate::archive::{Archive, Error, Record, Room};
use crate::card::Card;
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
