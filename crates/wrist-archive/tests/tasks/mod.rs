//! Tasks run as an executor runs them: only once woken, the newest woken first or as a seed says.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Wake, Waker};

use embassy_futures::{block_on, yield_now};
use wrist_archive::fake::{turns, FakeCard, Fault};
use wrist_archive::{Archive, AreaId, Card, ErrorOf, Lock, Part, Sector, Shape, Shared, Turns};

use crate::common::mount_part;

/// An archive as tasks share it.
pub struct Watch {
    pub workouts: Shares,
    pub captures: Shares,
    card: Slow,
}

pub struct Shares {
    archive: Lock<Archive<Slow>>,
    turns: &'static Turns,
}

impl Watch {
    pub fn mount(card: &Slow, place: u32, shape: Shape) -> Self {
        let mounted = |part| {
            let turns = turns();
            let archive = mount_part(card.clone(), place, shape.sectors(), part, turns).unwrap();
            Shares { archive: Lock::new(archive), turns }
        };
        Self {
            workouts: mounted(Part::Workouts),
            captures: mounted(Part::Captures),
            card: card.clone(),
        }
    }

    /// A part of another mounted on a copy of its card.
    pub fn again(&self, place: u32, shape: Shape, part: Part) -> Archive<Slow> {
        mount_part(self.card.copy(), place, shape.sectors(), part, turns()).unwrap()
    }
}

impl Shared for Shares {
    type Card = Slow;

    async fn hold(&self) -> Result<impl std::ops::DerefMut<Target = Archive<Slow>>, ErrorOf<Self>> {
        Ok(self.archive.lock().await)
    }

    fn turns(&self) -> &'static Turns {
        self.turns
    }
}

/// A card that takes its time: a call may be dropped before it does anything, or after.
#[derive(Clone, Debug)]
pub struct Slow {
    pub card: Rc<RefCell<FakeCard>>,
    /// Its calls so far.
    pub calls: Rc<Cell<u32>>,
}

impl Slow {
    pub fn of(card: FakeCard) -> Self {
        Self { card: Rc::new(RefCell::new(card)), calls: Rc::default() }
    }

    pub fn copy(&self) -> Self {
        Self::of(self.card.borrow().clone())
    }
}

impl Card for Slow {
    type Error = Fault;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Fault> {
        yield_now().await;
        self.calls.set(self.calls.get() + 1);
        let done = block_on(self.card.borrow_mut().read(at, out));
        yield_now().await;
        done
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        yield_now().await;
        self.calls.set(self.calls.get() + 1);
        let done = block_on(self.card.borrow_mut().write(at, data));
        yield_now().await;
        done
    }
}

pub fn slow(shape: Shape, place: u32) -> Slow {
    let mut card = FakeCard::new(shape.sectors());
    crate::common::claim(&mut card, place, shape, AreaId([3; 16])).unwrap();
    Slow::of(card)
}

/// The tasks woken, in the order they were.
type Queue = Arc<Mutex<Vec<usize>>>;

fn locked(queue: &Queue) -> MutexGuard<'_, Vec<usize>> {
    queue.lock().unwrap()
}

struct Woken(usize, Queue);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        let mut queue = locked(&self.1);
        if !queue.contains(&self.0) {
            queue.push(self.0);
        }
    }
}

pub type Task<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

/// Runs `tasks` until the first `done` of them end. Each turn round, those woken by then run: the
/// newest first, or in an order of `seed`'s.
///
/// # Panics
///
/// If all of them wait and none is to be woken, or they get nowhere.
pub fn run(tasks: Vec<Task<'_>>, done: usize, mut seed: u64) {
    let queue = Queue::default();
    let mut tasks: Vec<_> = tasks
        .into_iter()
        .enumerate()
        .map(|(n, task)| (Some(task), Waker::from(Arc::new(Woken(n, queue.clone())))))
        .collect();
    locked(&queue).extend(0..tasks.len());
    let mut rounds = 0u32;
    while tasks[..done].iter().any(|(task, _)| task.is_some()) {
        rounds += 1;
        assert!(rounds < 1_000_000, "one is starved, or they only wake each other");
        let mut now = std::mem::take(&mut *locked(&queue));
        assert!(!now.is_empty(), "every task waits for another");
        while !now.is_empty() {
            let at = if seed == 0 {
                now.len() - 1
            } else {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed % now.len() as u64) as usize
            };
            let (task, waker) = &mut tasks[now.remove(at)];
            let Some(polled) = task else { continue };
            if polled.as_mut().poll(&mut Context::from_waker(waker)).is_ready() {
                *task = None;
            }
        }
    }
}

/// Polls `f` at most `polls` times, whoever wakes it, and drops it; what it came to, if it did.
pub fn drop_after<T>(polls: usize, f: impl Future<Output = T>) -> Option<T> {
    let mut f = std::pin::pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    (0..polls).find_map(|_| match f.as_mut().poll(&mut cx) {
        Poll::Ready(v) => Some(v),
        Poll::Pending => None,
    })
}
