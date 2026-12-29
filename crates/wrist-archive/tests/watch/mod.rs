//! A watch's log and archive, both open to be used while a list or a phone is part way.

#![allow(dead_code)]

use std::cell::{Cell, RefCell, RefMut};
use std::collections::BTreeMap;
use std::future::{poll_fn, Future};
use std::ops::DerefMut;
use std::task::Poll;

use embassy_futures::block_on;
use wrist_archive::fake::{card_mut, FakeCard, Fault};
use wrist_archive::{
    keep, page_by, Archive, AreaId, Cursor, Error, ErrorOf, Logged, Page, Record, Sector, Shape,
    Shared, Turns,
};
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{Creator, FitOptions};
use wrist_workout::{Channels, Log, Mark, Nonce, Standing, Start, Summary, WorkoutId};

use crate::common::{self, Workout as _};

pub const PLACE: u32 = 409_600;
const FIT: FitOptions<'static> = FitOptions::new(Creator::una_watch(Some(80)));

pub struct Stored(pub RefCell<Log<FakeFlash>>);

impl Logged for Stored {
    type Flash = FakeFlash;
    const STEPS: u16 = 48;

    fn with<R>(&self, f: impl FnOnce(&mut Log<FakeFlash>) -> R) -> Option<R> {
        Some(f(&mut self.0.borrow_mut()))
    }
}

/// The archive's place: what is mounted, or a card that is away, or one with no archive.
pub enum Card {
    Mounted(Archive<FakeCard>),
    Away(FakeCard),
    Unclaimed(FakeCard),
}

pub struct Kept(pub RefCell<Option<Card>>);

impl Shared for Kept {
    type Card = FakeCard;

    #[allow(clippy::unused_async_trait_impl, reason = "nothing to wait for")]
    async fn hold(&self) -> Result<impl DerefMut<Target = Archive<FakeCard>>, ErrorOf<Self>> {
        RefMut::filter_map(self.0.borrow_mut(), |card| match card {
            Some(Card::Mounted(a)) => Some(a),
            _ => None,
        })
        .map_err(|card| match *card {
            Some(Card::Unclaimed(_)) => Error::Unclaimed,
            _ => Error::Card(Fault::Failed),
        })
    }

    fn turns(&self) -> &'static Turns {
        common::turns()
    }
}

/// Over once it was looked at `after` times, which are counted in `polls`.
pub fn over(after: usize, polls: &Cell<usize>) -> impl Future<Output = ()> + '_ {
    poll_fn(move |_| {
        polls.set(polls.get() + 1);
        if polls.get() > after {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
}

pub struct Watch {
    pub log: Stored,
    pub archive: Kept,
    shape: Shape,
    areas: Cell<u8>,
    clock: Cell<u32>,
}

impl Watch {
    /// A log of `pages`, and an archive.
    pub fn new(pages: u16, shape: Shape) -> Self {
        let log = Log::mount(FakeFlash::new(pages, 1)).unwrap().0;
        let card = Card::Unclaimed(FakeCard::new(shape.sectors()));
        let w = Self {
            log: Stored(RefCell::new(log)),
            archive: Kept(RefCell::new(Some(card))),
            shape,
            areas: Cell::new(0),
            clock: Cell::new(1_798_000_000),
        };
        w.claim();
        w
    }

    /// One with `n` workouts archived.
    pub fn with(n: usize, slots: u32) -> (Self, Vec<WorkoutId>) {
        let w = Self::new(4, common::shape(slots, 600));
        let ids = (0..n).map(|_| w.record_and_archive()).collect();
        (w, ids)
    }

    fn take_card(&self) -> FakeCard {
        match self.archive.0.take().unwrap() {
            Card::Mounted(a) => a.into_inner(),
            Card::Away(card) | Card::Unclaimed(card) => card,
        }
    }

    fn take_card_back(&self) -> FakeCard {
        let mut card = self.take_card();
        card.vanish(0);
        card
    }

    pub fn put_card(&self, card: FakeCard) {
        let mounted = common::mount(card, PLACE, self.shape.sectors()).unwrap();
        *self.archive.0.borrow_mut() = Some(Card::Mounted(mounted));
    }

    pub fn claim(&self) {
        let mut card = self.take_card_back();
        self.areas.set(self.areas.get() + 1);
        let area = AreaId(u128::from(self.areas.get()).to_le_bytes());
        common::claim(&mut card, PLACE, self.shape, area).unwrap();
        self.put_card(card);
    }

    /// The archive is mounted anew after `how`; the card as it was.
    pub fn harm(&self, how: impl FnOnce(&mut FakeCard)) -> FakeCard {
        let mut card = self.take_card_back();
        let was = card.clone();
        how(&mut card);
        self.put_card(card);
        was
    }

    /// Under the archive mounted on it.
    pub fn on_card(&self, how: impl FnOnce(&mut FakeCard)) {
        if let Some(Card::Mounted(a)) = &mut *self.archive.0.borrow_mut() {
            how(card_mut(a));
        }
    }

    /// The card answers no more, under the archive mounted on it.
    pub fn vanish(&self) {
        self.on_card(|card| card.vanish(u32::MAX));
    }

    pub fn is_away(&self) -> bool {
        matches!(*self.archive.0.borrow(), Some(Card::Away(_)))
    }

    pub fn away(&self) {
        let card = self.take_card();
        *self.archive.0.borrow_mut() = Some(Card::Away(card));
    }

    pub fn back(&self) {
        let card = self.take_card_back();
        self.put_card(card);
    }

    pub fn reset(&self) {
        let spare = Log::mount(FakeFlash::new(2, 1)).unwrap().0;
        let flash = self.log.0.replace(spare).into_inner();
        self.log.0.replace(Log::mount(flash).unwrap().0);
        if !self.is_away() {
            self.back();
        }
    }

    pub fn start(&self) -> WorkoutId {
        let clock = self.clock.get() + 5000;
        self.clock.set(clock);
        let nonce = clock.wrapping_mul(0x9E37_79B1).rotate_left(13).clamp(1, u32::MAX - 1);
        let start = Start {
            utc: clock,
            sport: 10,
            sub_sport: 26,
            channels: Channels::HEART_RATE,
            zone_quarters: None,
        };
        self.log.0.borrow_mut().start(Nonce::new(nonce).unwrap(), start).unwrap()
    }

    pub fn record(&self, seconds: u32) -> WorkoutId {
        let id = self.start();
        let mut log = self.log.0.borrow_mut();
        for t in 0..seconds {
            log.heart_rate(t, Some(120)).unwrap();
        }
        log.stop(seconds).unwrap();
        id
    }

    /// One whose first workout is archived and not marked, and the log done with its page, whose
    /// erase failed.
    pub fn with_a_page_not_erased() -> (Self, Summary) {
        let w = Self::new(2, common::shape(32, 600));
        w.record(60);
        w.record(60);
        let s = w.stored()[0];
        w.keep(&s).unwrap();
        let has = |w: &Self| w.stored().iter().any(|now| now.header == s.header);
        let before = loop {
            let flash = w.log.0.borrow_mut().flash().clone();
            w.record(600);
            if !has(&w) {
                break flash;
            }
        };
        for op in 1..1000 {
            let mut flash = before.clone();
            (op..op + 3).for_each(|n| flash.fail_after(n));
            let mut log = Log::mount(flash).unwrap().0;
            let start = Start {
                utc: 1,
                sport: 10,
                sub_sport: 26,
                channels: Channels::HEART_RATE,
                zone_quarters: None,
            };
            let _ = log.start(Nonce::new(1).unwrap(), start);
            for t in 0..600 {
                let _ = log.heart_rate(t, Some(120));
                if log.dropped_alone() > 0 {
                    break;
                }
            }
            let erased = log.flash().erases(s.at.page) > before.erases(s.at.page);
            w.log.0.replace(log);
            if !has(&w) && !erased {
                return (w, s);
            }
        }
        panic!("no such moment");
    }

    pub fn stored(&self) -> Vec<Summary> {
        let mut all = Vec::new();
        self.log.0.borrow_mut().activities(|s| all.push(*s));
        all
    }

    fn standing(&self) -> Option<Standing> {
        block_on(self.archive.hold()).ok().and_then(|a| a.standing())
    }

    /// Archives `s` and does not mark it.
    pub fn keep(&self, s: &Summary) -> Option<wrist_workout::Kept> {
        let unit = &mut [Sector::ZERO; 8];
        let mut log = self.log.0.borrow_mut();
        block_on(keep(&self.archive, log.flash(), s, &FIT, unit, async || {})).ok()
    }

    /// Archives the oldest that waits, and marks it if `tell`; whether there was one.
    pub fn archive_one(&self, tell: bool) -> bool {
        let Some(standing) = self.standing() else { return false };
        let waits = |s: &Summary| s.marks.waits(&standing) && !s.recording;
        let Some(s) = self.stored().into_iter().find(waits) else { return false };
        let Some(kept) = self.keep(&s) else { return false };
        if tell {
            match self.log.0.borrow_mut().mark(&s, Mark::Kept(kept)) {
                Ok(()) | Err(wrist_workout::Error::MarksSpent) => {}
                Err(e) => panic!("{e:?}"),
            }
        }
        true
    }

    pub fn record_and_archive(&self) -> WorkoutId {
        let id = self.record(60);
        assert!(self.archive_one(true));
        id
    }

    /// What the archive holds and reads.
    pub fn archived(&self) -> BTreeMap<u32, Record> {
        match &mut *self.archive.0.borrow_mut() {
            Some(Card::Mounted(a)) => common::list(a).0.into_iter().map(|r| (r.seq, r)).collect(),
            _ => BTreeMap::new(),
        }
    }

    pub fn page(&self, from: Cursor) -> Page {
        self.page_by(from, usize::MAX).0
    }

    /// A page whose card is waited for `late` polls, and how many the page took.
    pub fn page_by(&self, from: Cursor, late: usize) -> (Page, usize) {
        let polls = Cell::new(0);
        let page = page_by(&self.log, &self.archive, from, over(late, &polls));
        (block_on(page).unwrap(), polls.get())
    }

    /// The names the watch can give.
    pub fn names(&self) -> Vec<WorkoutId> {
        let stored = self.stored().into_iter().filter(|s| !s.recording).map(|s| s.header.id());
        stored.chain(self.archived().values().map(|r| r.header().id())).collect()
    }
}
