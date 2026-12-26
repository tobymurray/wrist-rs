//! A lock for many tasks, first come, first served.
//!
//! One with room for a single waker has two tasks that wait wake each other until it is free, and
//! one that is not fair lets two busy tasks keep a third from it for good.

use core::cell::RefCell;
use core::future::poll_fn;
use core::ops::{Deref, DerefMut};
use core::task::{Context, Poll, Waker};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::mutex::{self, MappedMutexGuard, MutexGuard};

/// How many may wait without asking again and again.
const PLACES: usize = 8;

#[derive(Debug)]
struct State {
    held: bool,
    /// The number of the next to wait.
    next: u32,
    waiting: [Option<(u32, Waker)>; PLACES],
}

impl State {
    fn first(&self) -> Option<&(u32, Waker)> {
        self.waiting.iter().flatten().min_by_key(|(n, _)| *n)
    }

    fn wake_first(&self) {
        if let (false, Some((_, waker))) = (self.held, self.first()) {
            waker.wake_by_ref();
        }
    }

    fn place(&mut self, n: Option<u32>) -> Option<&mut Option<(u32, Waker)>> {
        self.waiting.iter_mut().find(|place| place.as_ref().map(|(n, _)| *n) == n)
    }

    fn leave(&mut self, n: Option<u32>) {
        if let Some(place) = n.and_then(|n| self.place(Some(n))) {
            *place = None;
        }
        if self.first().is_none() {
            self.next = 0;
        }
    }
}

#[derive(Debug)]
struct Queue(Mutex<CriticalSectionRawMutex, RefCell<State>>);

impl Queue {
    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        self.0.lock(|s| f(&mut s.borrow_mut()))
    }
}

/// A place in the queue, given up when dropped.
struct Waits<'a> {
    queue: &'a Queue,
    n: Option<u32>,
}

impl Waits<'_> {
    fn poll(&mut self, cx: &Context<'_>) -> Poll<()> {
        self.queue.with(|s| {
            if !s.held && s.first().is_none_or(|(n, _)| Some(*n) == self.n) {
                s.leave(self.n.take());
                s.held = true;
                return Poll::Ready(());
            }
            let n = self.n.unwrap_or(s.next);
            if let Some(place) = s.place(self.n) {
                *place = Some((n, cx.waker().clone()));
                if self.n.is_none() {
                    (self.n, s.next) = (Some(n), n.wrapping_add(1));
                }
            } else {
                cx.waker().wake_by_ref();
            }
            Poll::Pending
        })
    }
}

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        if self.n.is_some() {
            self.queue.with(|s| {
                s.leave(self.n);
                s.wake_first();
            });
        }
    }
}

#[derive(Debug)]
struct Holds<'a>(&'a Queue);

impl Drop for Holds<'_> {
    fn drop(&mut self) {
        self.0.with(|s| {
            s.held = false;
            s.wake_first();
        });
    }
}

pub struct Lock<T> {
    queue: Queue,
    /// Waited for by no one: whoever comes to it has the queue's word.
    held: mutex::Mutex<CriticalSectionRawMutex, T>,
}

impl<T> Lock<T> {
    pub const fn new(held: T) -> Self {
        let state = State { held: false, next: 0, waiting: [const { None }; PLACES] };
        Self { queue: Queue(Mutex::new(RefCell::new(state))), held: mutex::Mutex::new(held) }
    }

    /// Waits until those who came before are done with it.
    pub async fn lock(&self) -> Locked<'_, T> {
        let mut waits = Waits { queue: &self.queue, n: None };
        poll_fn(|cx| waits.poll(cx)).await;
        let holds = Holds(&self.queue);
        Locked { held: MutexGuard::map(self.held.lock().await, |held| held), holds }
    }
}

/// What a [`Lock`] holds, for as long as this is there.
pub struct Locked<'a, T> {
    /// Let go before the next may come to it.
    held: MappedMutexGuard<'a, CriticalSectionRawMutex, T>,
    holds: Holds<'a>,
}

impl<'a, T> Locked<'a, T> {
    /// A part of it.
    pub fn map<U>(self, part: impl FnOnce(&mut T) -> &mut U) -> Locked<'a, U> {
        Locked { held: MappedMutexGuard::map(self.held, part), holds: self.holds }
    }
}

impl<T> Deref for Locked<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.held
    }
}

impl<T> DerefMut for Locked<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.held
    }
}
