//! Whose turn it is to write a record, and which records readers keep from being let go.
//!
//! It is apart from the [`Archive`](crate::Archive), so that a turn can be waited for while others
//! use the archive, and be given back, as a pin is, by whatever drops its holder.

use core::cell::RefCell;
use core::future::poll_fn;
use core::task::{Context, Poll};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::waitqueue::{MultiWakerRegistration, WakerRegistration};

/// Who reads records that must stay meanwhile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Drive,
    Phone,
}

#[derive(Debug)]
struct State {
    taken: bool,
    /// The record whoever has the turn writes.
    live: Option<u32>,
    /// Workouts waiting for the turn.
    waiting: u32,
    drive: Option<u32>,
    phone: Option<u32>,
    /// How often a pin was let go or raised.
    released: u32,
    wakers: MultiWakerRegistration<8>,
    /// Whoever has the turn, to be told that a workout waits.
    holder: WakerRegistration,
}

impl State {
    fn pin(&mut self, reader: Reader) -> &mut Option<u32> {
        match reader {
            Reader::Drive => &mut self.drive,
            Reader::Phone => &mut self.phone,
        }
    }
}

/// One record is written at a time, and a workout goes before the next part of a recording.
///
/// A turn is waited for before the archive is held, never while: who has the turn needs the archive
/// to be done with it.
#[derive(Debug)]
pub struct Turns(Mutex<CriticalSectionRawMutex, RefCell<State>>);

impl Default for Turns {
    fn default() -> Self {
        Self::new()
    }
}

impl Turns {
    #[must_use]
    pub const fn new() -> Self {
        Self(Mutex::new(RefCell::new(State {
            taken: false,
            live: None,
            waiting: 0,
            drive: None,
            phone: None,
            released: 0,
            wakers: MultiWakerRegistration::new(),
            holder: WakerRegistration::new(),
        })))
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        self.0.lock(|s| f(&mut s.borrow_mut()))
    }

    /// The turn to write a workout: the next there is.
    pub async fn workout(&'static self) -> Turn {
        let _waits = Waits::new(self);
        poll_fn(|cx| self.take(cx, |_| true)).await
    }

    /// The turn to write a part of a recording, once no workout waits.
    pub async fn stream(&'static self) -> Turn {
        poll_fn(|cx| self.take(cx, |s| s.waiting == 0)).await
    }

    fn take(&'static self, cx: &Context<'_>, may: impl FnOnce(&State) -> bool) -> Poll<Turn> {
        self.with(|s| {
            if s.taken || !may(s) {
                s.wakers.register(cx.waker());
                return Poll::Pending;
            }
            s.taken = true;
            Poll::Ready(Turn(self))
        })
    }

    /// Resolves once a pin was let go or raised since `seen`, which it brings up to date: what was
    /// [`Pinned`](crate::Error::Pinned) may go now. Start from 0.
    pub async fn unpinned(&self, seen: &mut u32) {
        poll_fn(|cx| {
            self.with(|s| {
                if s.released == *seen {
                    s.wakers.register(cx.waker());
                    return Poll::Pending;
                }
                *seen = s.released;
                Poll::Ready(())
            })
        })
        .await;
    }

    pub(crate) fn live(&self) -> Option<u32> {
        self.with(|s| s.live)
    }

    /// The oldest record that may not be let go.
    pub(crate) fn pinned(&self) -> Option<u32> {
        self.with(|s| s.drive.into_iter().chain(s.phone).min())
    }

    /// Keeps `seq` and those after it for `reader`, unless it keeps some already.
    pub(crate) fn pin(&'static self, reader: Reader, seq: u32) -> Option<Pin> {
        self.with(|s| {
            let slot = s.pin(reader);
            if slot.is_some() {
                return None;
            }
            *slot = Some(seq);
            Some(Pin { turns: self, reader })
        })
    }
}

/// A workout waiting, for as long as the future that waits is there.
struct Waits(&'static Turns);

impl Waits {
    fn new(turns: &'static Turns) -> Self {
        turns.with(|s| {
            s.waiting = s.waiting.saturating_add(1);
            s.holder.wake();
        });
        Self(turns)
    }
}

impl Drop for Waits {
    fn drop(&mut self) {
        self.0.with(|s| {
            s.waiting = s.waiting.saturating_sub(1);
            s.wakers.wake();
        });
    }
}

/// The turn to write one record, given back when dropped.
#[derive(Debug)]
pub struct Turn(&'static Turns);

impl Turn {
    /// Whether a workout waits for it: a recording is to close its part.
    #[must_use]
    pub fn asked_for(&self) -> bool {
        self.0.with(|s| s.waiting > 0)
    }

    /// Resolves once a workout waits for it.
    pub(crate) async fn asked(&self) {
        poll_fn(|cx| {
            self.0.with(|s| {
                if s.waiting > 0 {
                    return Poll::Ready(());
                }
                s.holder.register(cx.waker());
                Poll::Pending
            })
        })
        .await;
    }

    pub(crate) fn writes(&self, seq: u32) {
        self.0.with(|s| s.live = Some(seq));
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.with(|s| {
            (s.taken, s.live) = (false, None);
            s.wakers.wake();
        });
    }
}

/// Keeps a record and those after it from being let go, until it is dropped.
#[derive(Debug)]
pub struct Pin {
    turns: &'static Turns,
    reader: Reader,
}

impl Pin {
    /// Keeps only `seq` and those after it from here on.
    pub(crate) fn raise(&mut self, seq: u32) {
        self.set(|pin| pin.max(Some(seq)));
    }

    fn set(&self, to: impl FnOnce(Option<u32>) -> Option<u32>) {
        self.turns.with(|s| {
            let slot = s.pin(self.reader);
            *slot = to(*slot);
            s.released = s.released.wrapping_add(1);
            s.wakers.wake();
        });
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        self.set(|_| None);
    }
}
