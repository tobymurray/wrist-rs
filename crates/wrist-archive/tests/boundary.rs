//! Finished workouts handed from the log to the archive as the watch's keep task does it: the
//! oldest that waits is kept, then marked in the log, while the recorder writes to the log and
//! the power goes at any step.

#![allow(clippy::cast_possible_truncation)]

mod common;

use std::cell::{Cell, OnceCell, RefCell};
use std::ops::ControlFlow;
use std::rc::Rc;

use common::{claim, Workout as _};
use embassy_futures::block_on;
use fit_encoder::VecSink;
use wrist_archive::fake::{Alone, FakeCard, Fault, Tear};
use wrist_archive::{
    keep, pass, Again, Archive, AreaId, Asks, Capture, Card, Error, NextToKeep, NotKept, Part,
    Record, Sector, Shape,
};
use wrist_workout::fake::{FakeFlash, Tear as FlashTear};
use wrist_workout::fit::{write_fit, Creator, FitOptions};
use wrist_workout::format::{Channels, Entry, Quad};
use wrist_workout::{
    raw, Flash, Header, Kept, Log, Mark, Nonce, Standing, Start, Summary, Unreadable, WorkoutId,
};

const PLACE: u32 = 409_600;
const FIT: FitOptions<'static> = FitOptions::new(Creator::una_watch(Some(70)));
/// Entries in a page of the log.
const ENTRIES: u16 = 502;

/// With `slots` for the workouts, and a captures' part that takes some.
fn shape_of(slots: u32) -> Shape {
    let captures = 16 * 5 + 60 * 8;
    Shape::new(common::end(64, 1500) + 1024 + captures, slots, 16, 60).unwrap()
}

fn shape() -> Shape {
    shape_of(64)
}

/// The `n`th claim's: no two have one digest.
fn area(n: u32) -> AreaId {
    AreaId::new(n, &[], 0, 0)
}

/// The log's flash, which the log writes and `keep` reads, as on the watch.
#[derive(Clone)]
struct Shared(Rc<RefCell<FakeFlash>>);

impl Flash for Shared {
    type Error = <FakeFlash as Flash>::Error;

    fn pages(&self) -> u16 {
        self.0.borrow().pages()
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; 16], Unreadable> {
        self.0.borrow_mut().read(page, quad)
    }

    fn program(&mut self, page: u16, quad: u16, data: &[u8; 16]) -> Result<(), Self::Error> {
        self.0.borrow_mut().program(page, quad, data)
    }

    fn erase(&mut self, page: u16) -> Result<(), Self::Error> {
        self.0.borrow_mut().erase(page)
    }
}

impl Shared {
    fn dead(&self) -> bool {
        self.0.borrow().is_reset()
    }
}

/// The card, letting the other tasks run at each call, and off once the flash is.
#[derive(Clone)]
struct Hooked {
    card: Rc<RefCell<FakeCard>>,
    flash: Shared,
    tick: Rc<dyn Fn()>,
    step: Rc<Cell<u32>>,
    /// The waits that were for the card.
    calls: Rc<RefCell<Vec<u32>>>,
}

impl Hooked {
    fn others_run(&mut self) {
        self.calls.borrow_mut().push(self.step.get());
        (self.tick)();
        if self.flash.dead() {
            self.card.borrow_mut().cut_now();
        }
    }
}

#[allow(clippy::unused_async_trait_impl, reason = "the card in RAM never waits")]
impl Card for Hooked {
    type Error = Fault;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Fault> {
        self.others_run();
        block_on(self.card.borrow_mut().read(at, out))
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        self.others_run();
        block_on(self.card.borrow_mut().write(at, data))
    }
}

/// A workout that finished, with its quad-words as the log held them then.
struct Truth {
    header: Header,
    quads: Vec<u8>,
    fit: OnceCell<Vec<u8>>,
    /// Marked in the log by the wearer, who wants it no more: the archive need not hold it.
    given_up: bool,
}

impl Truth {
    /// Its file, rendered apart from the log and the archive.
    fn fit(&self) -> &[u8] {
        self.fit.get_or_init(|| {
            let mut copy = raw::log_of(&self.quads).unwrap();
            write_fit(&mut copy, self.header.id(), &FIT, VecSink::default()).unwrap().0
        })
    }
}

fn quads_of(flash: &mut Shared, s: &Summary) -> Option<Vec<u8>> {
    let mut quads = Vec::new();
    let there = block_on(raw::copy(
        flash,
        s,
        async || {},
        async |q| -> Result<(), ()> {
            quads.extend_from_slice(q);
            Ok(())
        },
    ));
    there.is_ok().then_some(quads)
}

/// The recorder task and its log.
struct Recorder {
    flash: Shared,
    log: Log<Shared>,
    /// The workout being recorded and its next second.
    on: Option<(WorkoutId, u32)>,
    starts: u32,
    /// How many names it has given.
    names: u32,
    truth: Vec<Truth>,
    /// Drops of workouts it alone had that the log said of, and those of them since its mount.
    reported: u32,
    seen: u32,
    /// A cut came while the log wrote: it may have dropped what it had no time to say of.
    unreported: bool,
}

impl Recorder {
    fn new(flash: &Shared) -> Self {
        let log = Log::mount(flash.clone()).unwrap().0;
        let flash = flash.clone();
        Self {
            flash,
            log,
            on: None,
            starts: 0,
            names: 0,
            truth: Vec::new(),
            reported: 0,
            seen: 0,
            unreported: false,
        }
    }

    /// Mounts the log again after a reset, taking what recovery closed as finished. With `cut`,
    /// the power goes in that program or erase of the mount.
    fn boot(&mut self, cut: Option<(u64, FlashTear)>) {
        self.flash.0.borrow_mut().power_cycle();
        if let Some((nth, tear)) = cut {
            self.flash.0.borrow_mut().tear_after(nth, tear);
        }
        self.log = Log::mount(self.flash.clone()).unwrap().0;
        (self.on, self.seen) = (None, 0);
        self.note();
        if self.flash.dead() {
            return;
        }
        for s in self.listed() {
            if !self.truth.iter().any(|t| t.header == s.header) {
                self.finished(s.header.id());
            }
        }
    }

    fn note(&mut self) {
        if self.flash.dead() {
            self.unreported = true;
            self.on = None;
            return;
        }
        let dropped = self.log.dropped_alone();
        self.reported += dropped - self.seen;
        self.seen = dropped;
    }

    fn listed(&mut self) -> Vec<Summary> {
        let mut all = Vec::new();
        self.log.activities(|s| all.push(*s));
        all
    }

    fn finished(&mut self, id: WorkoutId) {
        let s = self.log.find(id).unwrap();
        let quads = quads_of(&mut self.flash, &s).unwrap();
        self.truth.push(Truth { header: s.header, quads, fit: OnceCell::new(), given_up: false });
    }

    fn start(&mut self) {
        self.starts += 1;
        let start = Start {
            utc: 1_798_000_000 + self.starts * 100_000,
            sport: 62,
            sub_sport: 0,
            channels: Channels::HEART_RATE,
            zone_quarters: Some(-20),
        };
        self.names += 1;
        self.on = self.log.start(nonce(self.names), start).ok().map(|id| (id, 0));
        self.note();
    }

    /// Records `samples` more, each two seconds after the last and so in a quad-word of its
    /// own, or as many as the log takes: a workout that fills it stops.
    fn run(&mut self, samples: u32) {
        for _ in 0..samples {
            let Some((_, t)) = self.on.as_mut() else { return };
            let bpm = 100 + (*t % 70) as u8;
            let taken = self.log.heart_rate(*t, Some(bpm)).is_ok();
            *t += 2;
            self.note();
            if !taken {
                return self.stop();
            }
        }
    }

    fn stop(&mut self) {
        let Some((id, t)) = self.on.take() else { return };
        let stopped = self.log.stop(t + 5);
        self.note();
        if stopped.is_ok() {
            self.finished(id);
        }
    }

    fn workout(&mut self, samples: u32) {
        self.start();
        self.run(samples);
        self.stop();
    }

    /// Marks the newest workout as one the wearer gave up.
    fn give_up(&mut self) {
        let Some(t) = self.truth.last_mut() else { return };
        t.given_up = self.log.mark_named(t.header.id(), Mark::GivenUp).is_ok();
    }

    /// The last quad-word that is not erased among `page`'s entries.
    fn used(&mut self, page: u16) -> u16 {
        (1..=ENTRIES).rev().find(|&q| self.flash.read(page, q) != Ok([0xFF; 16])).unwrap_or(0)
    }
}

type Meanwhile = Box<dyn FnMut(u32, &mut Recorder)>;

/// The `n`th nonce the watch draws: in no order, as its generator's are.
fn nonce(n: u32) -> Nonce {
    Nonce::new(n.wrapping_mul(0x9E37_79B1)).unwrap()
}

/// The watch: the recorder with its log, the card, and what the other tasks do at each point
/// the keep task waits.
struct Watch {
    flash: Shared,
    rec: Rc<RefCell<Recorder>>,
    step: Rc<Cell<u32>>,
    meanwhile: Rc<RefCell<Option<Meanwhile>>>,
    tick: Rc<dyn Fn()>,
    calls: Rc<RefCell<Vec<u32>>>,
    /// The archive as the firmware holds it: mounted when first held.
    mounted: Option<Archive<Hooked>>,
    card: Hooked,
    asks: Asks,
    /// What the last pass could not mend.
    unmended: Option<Error<Fault>>,
}

/// `workout::next_to_keep`: a scan in slices, the other tasks running between them.
fn next_to_keep(
    rec: &RefCell<Recorder>,
    tick: &Rc<dyn Fn()>,
    next: &mut NextToKeep,
) -> Option<Summary> {
    for _ in 0..100_000 {
        tick();
        let step = next.step(&mut rec.borrow_mut().log, 48);
        if let ControlFlow::Break(found) = step {
            return found;
        }
    }
    panic!("no end")
}

/// What a pass did with one workout.
struct Put {
    id: WorkoutId,
    kept: Result<u32, NotKept<Fault>>,
    told: bool,
}

impl Watch {
    fn new(pages: u16, seed: u64) -> Self {
        let flash = Shared(Rc::new(RefCell::new(FakeFlash::new(pages, seed))));
        let rec = Rc::new(RefCell::new(Recorder::new(&flash)));
        let step = Rc::new(Cell::new(0));
        let meanwhile: Rc<RefCell<Option<Meanwhile>>> = Rc::new(RefCell::new(None));
        let tick: Rc<dyn Fn()> = {
            let (rec, step, meanwhile) = (rec.clone(), step.clone(), meanwhile.clone());
            Rc::new(move || {
                let n = step.get();
                step.set(n + 1);
                if let Some(f) = meanwhile.borrow_mut().as_mut() {
                    f(n, &mut rec.borrow_mut());
                }
            })
        };
        let mut card = FakeCard::new(shape().sectors());
        claim(&mut card, PLACE, shape(), area(7)).unwrap();
        let calls: Rc<RefCell<Vec<u32>>> = Rc::default();
        let (f, t, s, c) = (flash.clone(), tick.clone(), step.clone(), calls.clone());
        let card =
            Hooked { card: Rc::new(RefCell::new(card)), flash: f, tick: t, step: s, calls: c };
        Self {
            flash,
            rec,
            step,
            meanwhile,
            tick,
            calls,
            mounted: None,
            card,
            asks: Asks::new(),
            unmended: None,
        }
    }

    fn rec(&self) -> std::cell::RefMut<'_, Recorder> {
        self.rec.borrow_mut()
    }

    /// Has the other tasks do `f` at each point the keep task waits, numbered from now.
    fn meanwhile(&self, f: impl FnMut(u32, &mut Recorder) + 'static) {
        self.step.set(0);
        *self.meanwhile.borrow_mut() = Some(Box::new(f));
    }

    /// The waits since [`Self::meanwhile`] that were for the card.
    fn card_waits(&self) -> Vec<u32> {
        self.calls.take()
    }

    fn alone(&self) {
        *self.meanwhile.borrow_mut() = None;
    }

    fn card(&self) -> std::cell::RefMut<'_, FakeCard> {
        self.card.card.borrow_mut()
    }

    fn hold(&mut self) -> Result<&mut Archive<Hooked>, Error<Fault>> {
        if self.mounted.is_none() {
            let (card, turns) = (self.card.clone(), common::turns());
            let sectors = shape().sectors();
            let mounted = common::mount_part(card, PLACE, sectors, Part::Workouts, turns)?;
            self.mounted = Some(mounted);
        }
        self.tell();
        Ok(self.mounted.as_mut().unwrap())
    }

    /// Tells the log what the archive holds, as the firmware does each time it is held.
    fn tell(&self) {
        if let Some(archive) = &self.mounted {
            self.rec().log.archive_is(archive.standing().unwrap());
        }
    }

    /// The power back after a cut, or a reset: both stores are read afresh.
    fn boot(&mut self) {
        self.boot_cut(None);
    }

    fn boot_cut(&mut self, cut: Option<(u64, FlashTear)>) {
        self.alone();
        self.mounted = None;
        self.asks = Asks::new();
        self.card().power_on();
        self.rec().boot(cut);
    }

    /// `keep::put`.
    fn put(&mut self, s: &Summary) -> Result<Kept, NotKept<Fault>> {
        let (mut flash, tick) = (self.flash.clone(), self.tick.clone());
        // The archive may be another task's for now.
        tick();
        self.hold()?;
        let archive = self.mounted.as_mut().unwrap();
        block_on(keep(
            &Alone::new(archive),
            &mut flash,
            s,
            &FIT,
            &mut [Sector::ZERO; 8],
            async || tick(),
        ))
    }

    /// `keep::all`: one pass over the log, or the error of a card that was away or lost its power.
    fn pass(&mut self) -> Result<Vec<Put>, Error<Fault>> {
        let mended = block_on(self.hold()?.repair());
        let (rec, tick, flash) = (self.rec.clone(), self.tick.clone(), self.flash.clone());
        let mut puts = Vec::new();
        let asks = self.asks.take();
        let mut next = NextToKeep::new(asks);
        let again = block_on(pass(
            async || if flash.dead() { None } else { next_to_keep(&rec, &tick, &mut next) },
            async |s| {
                let kept = self.put(s);
                if flash.dead() || kept.is_ok_and(|kept| s.marks.kept == Some(kept)) {
                    return Ok(());
                }
                self.tell();
                let told = kept.is_ok_and(|kept| {
                    let mut rec = rec.borrow_mut();
                    let marked = rec.log.mark(s, Mark::Kept(kept)).is_ok();
                    rec.note();
                    marked
                });
                let counted = (0..999).any(|_| {
                    let done = flash.dead() || rec.borrow_mut().log.count_marks(64);
                    tick();
                    done
                });
                assert!(counted);
                puts.push(Put { id: s.header.id(), kept: kept.map(|k| k.seq), told });
                kept.map(drop)
            },
        ));
        if asks {
            self.asks.ended(again);
        }
        if let Some(Put { kept: Err(NotKept::Archive(e @ Error::Card(_))), .. }) = puts.last() {
            assert!(again.later, "it is tried again");
            return Err(*e);
        }
        self.unmended = mended.err();
        Ok(puts)
    }

    /// Passes with no other task and no cut, as many as the keep task tries after a wake.
    fn settle(&mut self) {
        self.alone();
        self.rec().stop();
        for _ in 0..3 {
            self.pass().unwrap();
            assert_eq!(self.unmended, None);
        }
    }

    /// Every record the archive holds, with its file and its quad-words.
    fn records(&mut self) -> Vec<(Record, Vec<u8>, Vec<u8>)> {
        self.alone();
        let a = self.hold().unwrap();
        let mut all: Vec<(Record, Vec<u8>, Vec<u8>)> = Vec::new();
        // One whose commit a cut spoiled does not read until its workout is kept again.
        for r in common::list(a).0 {
            let mut part = |raw: bool| {
                let len = if raw { r.raw().len } else { r.len } as usize;
                let mut out = vec![Sector::ZERO; len.div_ceil(512)];
                block_on(a.read(&r, raw, 0, &mut out)).unwrap();
                out.iter().flat_map(|s| s.0).take(len).collect::<Vec<u8>>()
            };
            let (fit, quads) = (part(false), part(true));
            all.push((r, fit, quads));
        }
        all
    }

    /// Checks what must hold whenever the watch is up; how many workouts the archive holds.
    /// - each record is a finished workout's, whole, and no workout has two;
    /// - a workout whose mark says the archive has it is there;
    /// - a workout in neither store is older than all the log holds, and the log said of it.
    fn check(&mut self) -> usize {
        self.checked().0
    }

    /// As [`Self::check`], with how many workouts are in neither store.
    fn checked(&mut self) -> (usize, u32) {
        let records = self.records();
        let listed = self.rec().listed();
        let mut flash = self.flash.clone();
        let mut rec = self.rec();
        for (r, fit, quads) in &records {
            let of = rec.truth.iter().find(|t| t.header == r.header());
            let of = of.unwrap_or_else(|| panic!("record {} is of no workout", r.seq));
            assert!(
                fit == of.fit(),
                "record {} is not workout {}'s file",
                r.seq,
                r.header().nonce.get()
            );
            assert!(
                *quads == of.quads,
                "record {} is not workout {}'s log",
                r.seq,
                r.header().nonce.get()
            );
        }
        let mut starts: Vec<u32> = records.iter().map(|(r, ..)| r.header().start_utc).collect();
        starts.dedup();
        assert_eq!(starts.len(), records.len(), "a workout is in the archive twice");
        let held = |h: &Header| records.iter().any(|(r, ..)| r.header() == *h);
        for s in &listed {
            let of = rec.truth.iter().find(|t| t.header == s.header);
            let given_up = of.is_some_and(|t| t.given_up);
            let id = s.header.nonce.get();
            let archived = s.marks.archived(&rec.log.archive());
            assert!(!archived || held(&s.header), "{id} is marked and not held");
            assert_eq!(s.marks.given_up, given_up);
            if let Some(of) = of {
                let now = quads_of(&mut flash, s);
                assert!(
                    now.as_ref() == Some(&of.quads),
                    "the log's {} changed",
                    s.header.nonce.get()
                );
            }
        }
        let oldest = listed.iter().map(|s| s.header.start_utc).min();
        let mut gone = 0;
        for t in &rec.truth {
            if !t.given_up && !held(&t.header) && !listed.iter().any(|s| s.header == t.header) {
                gone += 1;
                let id = t.header.nonce.get();
                assert!(oldest.is_none_or(|o| t.header.start_utc < o), "{id} is in neither store");
            }
        }
        assert!(rec.unreported || gone <= rec.reported, "{gone} gone, {} said", rec.reported);
        assert!(rec.log.counts_hold(), "the log's counts of what is not archived");
        (records.len(), gone)
    }
}

/// Three workouts not archived, on a log with room.
fn three() -> Watch {
    three_on(1)
}

fn three_on(seed: u64) -> Watch {
    let w = Watch::new(4, seed);
    for samples in [5, 30, 120] {
        w.rec().workout(samples);
    }
    w
}

fn all_kept_once_and_marked(w: &mut Watch, n: usize, why: &str) {
    w.settle();
    assert_eq!(w.check(), n, "{why}");
    assert_eq!(common::list(w.hold().unwrap()).1, [], "{why}");
    let listed = w.rec().listed();
    assert!(listed.iter().all(|s| !s.marks.waits(&w.rec().log.archive())), "{why}");
}

#[test]
fn a_pass_keeps_each_finished_workout_once_oldest_first_and_marks_it() {
    let mut w = three();
    let puts = w.pass().unwrap();
    let got: Vec<_> = puts.iter().map(|p| (p.id.nonce, p.kept, p.told)).collect();
    let want = [1, 2, 3].map(|n| (nonce(n), Ok(n), true));
    assert_eq!(got, want);
    assert!(w.pass().unwrap().is_empty());
    assert_eq!(w.check(), 3);
    let listed = w.rec().listed();
    for (s, seq) in listed.iter().zip(1..) {
        assert_eq!(
            w.put(s).map(|k| k.seq),
            Ok(seq),
            "marked, it is the workout the archive holds still"
        );
    }
    assert_eq!(w.check(), 3);
}

#[test]
fn a_superblock_that_is_not_mended_stops_no_workout() {
    let mut w = three();
    w.card().spoil(1024);
    w.card().misprint = Some(0);
    let puts = w.pass().unwrap();
    assert_eq!(w.unmended, Some(Error::ReadBack));
    assert!(puts.len() == 3 && puts.iter().all(|p| p.kept.is_ok() && p.told));
    assert_eq!(w.check(), 3);
}

/// The sector writes of a pass over [`three`].
fn writes_of_a_pass() -> u32 {
    let mut w = three();
    let before = w.card().writes;
    w.pass().unwrap();
    let after = w.card().writes;
    after - before
}

#[test]
fn a_cut_at_any_write_of_a_pass_keeps_each_workout_once_and_marks_it_later() {
    let writes = writes_of_a_pass();
    assert!(writes > 40, "{writes}");
    for tear in Tear::ALL {
        for cut in 0..writes {
            let mut w = three();
            w.card().cut_after(cut, tear);
            assert!(w.pass().is_err(), "{tear:?} {cut}");
            let marked = w.rec().listed().iter().filter(|s| s.marks.kept.is_some()).count();
            w.boot();
            let held = w.check();
            assert!(marked <= held, "{tear:?} {cut}: {marked} marked, {held} held");
            all_kept_once_and_marked(&mut w, 3, &format!("{tear:?} {cut}"));
        }
    }
}

#[test]
fn a_second_cut_in_the_pass_after_a_cut_keeps_each_workout_once() {
    let writes = writes_of_a_pass();
    for tear in [Tear::New, Tear::Noise] {
        for first in (0..writes).step_by(7) {
            for second in (0..writes).step_by(5) {
                let mut w = three();
                w.card().cut_after(first, tear);
                assert!(w.pass().is_err());
                w.boot();
                w.card().cut_after(second, tear);
                let cut = w.pass().is_err();
                w.boot();
                w.check();
                let why = format!("{tear:?} {first} then {second} (cut: {cut})");
                all_kept_once_and_marked(&mut w, 3, &why);
            }
        }
    }
}

/// The cut comes after the commit is read back: before the mark's program, in it, or as it
/// begins, leaving a quad-word that reads erased and takes no program.
#[test]
fn a_cut_at_the_mark_leaves_one_record_and_is_made_good_by_the_next() {
    for nth in 1..=3u32 {
        for tear in [FlashTear::Clean, FlashTear::Partial, FlashTear::Blank] {
            for seed in 0..12 {
                let mut w = three_on(seed);
                w.flash.0.borrow_mut().tear_after(u64::from(nth), tear);
                let puts = w.pass().unwrap();
                assert_eq!(puts.len(), nth as usize, "the power went at mark {nth}");
                assert!(puts.last().is_some_and(|p| p.kept == Ok(nth) && !p.told));
                w.boot();
                assert_eq!(w.check(), nth as usize);
                let was = w.rec().listed()[nth as usize - 1].marks.kept.is_some();
                assert!(!was || tear == FlashTear::Partial);
                let puts = w.pass().unwrap();
                if !was {
                    assert_eq!(puts.first().map(|p| p.kept), Some(Ok(nth)), "the record it has");
                }
                assert_eq!(w.check(), 3);
                w.boot();
                w.settle();
                assert_eq!(w.check(), 3);
                assert_eq!(w.waiting(), 0, "the next place took the mark");
            }
        }
    }
}

/// What the recorder does once the keep task has waited `after` times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    /// Records on, into the oldest page.
    Samples,
    /// Stops, and starts another workout at the oldest page's first entry.
    Header,
    /// Records a sample each time the keep task waits.
    Slowly,
    /// Stops, and records a whole workout of as many samples from the oldest page's first entry.
    Twin(u32),
}

/// A log of three pages one sample short of taking the first again, which begins with a
/// workout of `samples` not archived; what follows it is given up or being recorded.
fn about_to_turn(samples: u32) -> (Watch, Summary) {
    let mut w = Watch::new(3, 1);
    let s = {
        let mut rec = w.rec();
        rec.workout(samples);
        let s = rec.listed()[0];
        if samples < u32::from(ENTRIES) {
            // What is left of the first page, in a workout that ends on the second.
            rec.workout(u32::from(ENTRIES));
            rec.give_up();
        }
        rec.start();
        // A sample is programmed when the next comes.
        let on_second = rec.used(1);
        rec.run(u32::from(ENTRIES - on_second - 3));
        while rec.used(2) == 0 {
            rec.run(1);
        }
        let on_third = rec.used(2);
        rec.run(u32::from(ENTRIES - 3 - on_third));
        assert_eq!(rec.used(2), ENTRIES - 3);
        assert_eq!((rec.log.dropped_alone(), rec.flash.0.borrow().erases(0)), (0, 1));
        s
    };
    assert_eq!((s.at.page, s.at.quad), (0, 1));
    // Mounted since boot.
    w.hold().unwrap();
    w.card_waits();
    (w, s)
}

fn turn(w: &Watch, turn: Turn, after: u32) {
    w.meanwhile(move |step, rec| match turn {
        Turn::Samples if step == after => rec.run(30),
        Turn::Header if step == after => {
            rec.stop();
            rec.give_up();
            rec.start();
            rec.run(5);
        }
        Turn::Slowly if (after..after + 60).contains(&step) => rec.run(1),
        Turn::Twin(samples) if step == after => {
            rec.stop();
            rec.give_up();
            rec.workout(samples);
        }
        _ => {}
    });
}

/// How a pass over [`about_to_turn`] ended for its first workout, over every point at which the
/// log may come round.
#[derive(Debug, Default)]
struct Ends {
    told: u32,
    kept_untold: u32,
    gone: u32,
    refused: u32,
    unlisted: u32,
    /// Kept, with another workout's header in its place by the time the log was told.
    replaced: u32,
}

/// A pass at each of `turns`, begun at every `every`th wait, and at each within `near` of one
/// for the card: where one part of a keep ends and the next begins.
fn turned_at_each_wait(samples: u32, turns: &[Turn], every: u32, near: u32) -> Ends {
    let mut ends = Ends::default();
    let (waits, card) = {
        let (mut w, _) = about_to_turn(samples);
        w.meanwhile(|_, _| {});
        w.pass().unwrap();
        (w.step.get(), w.card_waits())
    };
    let chosen =
        |after: &u32| after.is_multiple_of(every) || card.iter().any(|c| c.abs_diff(*after) < near);
    for &how in turns {
        for after in (0..waits + 2).filter(chosen) {
            let (mut w, s) = about_to_turn(samples);
            turn(&w, how, after);
            let puts = w.pass().unwrap();
            w.alone();
            let why = format!("{how:?} {after}");
            match puts.iter().find(|p| p.id == s.header.id()) {
                Some(Put { kept: Ok(_), told: true, .. }) => ends.told += 1,
                Some(Put { kept: Ok(_), told: false, .. }) => {
                    ends.kept_untold += 1;
                    let there = w.flash.clone().read(s.at.page, s.at.quad).unwrap();
                    if let Quad::Entry(Entry::Activity(h)) = Quad::decode(&there, 3) {
                        assert_ne!(h.id(), s.header.id());
                        ends.replaced += 1;
                    }
                }
                Some(Put { kept: Err(NotKept::Gone), .. }) => ends.gone += 1,
                Some(Put { kept: Err(NotKept::Archive(Error::Card(e))), .. }) => panic!("{e:?}"),
                Some(Put { kept: Err(_), .. }) => ends.refused += 1,
                None => ends.unlisted += 1,
            }
            assert_eq!(puts.iter().filter(|p| p.kept.is_ok()).count(), w.check(), "{why}");
            let taken = w.flash.0.borrow().erases(0) > 1;
            assert!(taken || how == Turn::Slowly || after >= waits, "{why}");
            if taken {
                let told = puts.iter().any(|p| p.id == s.header.id() && p.told);
                let dropped = w.rec().reported;
                assert_eq!(dropped, u32::from(!told), "{why}: the log says what it dropped");
                assert!(w.rec().listed().iter().all(|l| l.header != s.header), "{why}");
            }
            w.rec().stop();
            w.rec().give_up();
            w.settle();
            assert!(w.check() <= 1 + usize::from(matches!(how, Turn::Twin(_))), "{why}");
        }
    }
    ends
}

#[test]
fn a_page_taken_and_used_again_at_any_wait_of_a_keep_leaves_the_workout_whole_or_not_at_all() {
    let ends =
        turned_at_each_wait(40, &[Turn::Samples, Turn::Header, Turn::Slowly, Turn::Twin(40)], 6, 2);
    let Ends { told, kept_untold, gone, refused, unlisted, replaced } = ends;
    assert!(
        told > 0 && kept_untold > 0 && gone > 0 && refused > 0 && unlisted > 0 && replaced > 0,
        "{ends:?}"
    );
}

#[test]
fn a_long_workout_whose_first_page_is_taken_at_any_wait_is_whole_or_not_at_all() {
    let ends =
        turned_at_each_wait(u32::from(ENTRIES) + 100, &[Turn::Samples, Turn::Slowly], 301, 1);
    assert!(ends.kept_untold > 0 && ends.refused > 0, "{ends:?}");
}

/// One workout finished and one being recorded.
fn one_and_one_recording() -> Watch {
    let mut w = Watch::new(4, 1);
    w.rec().workout(20);
    w.rec().start();
    w.rec().run(30);
    w.hold().unwrap();
    w
}

#[test]
fn a_workout_being_recorded_is_left_until_it_ends_and_is_then_kept_once() {
    let waits = {
        let mut w = one_and_one_recording();
        w.meanwhile(|_, _| {});
        let puts = w.pass().unwrap();
        assert_eq!(
            puts.iter().map(|p| p.id.nonce).collect::<Vec<_>>(),
            [nonce(1)],
            "not the one recording"
        );
        w.step.get()
    };
    let mut in_the_pass = 0;
    for another in [false, true] {
        for after in 0..waits + 2 {
            let mut w = one_and_one_recording();
            w.meanwhile(move |step, rec| {
                if step == after {
                    rec.run(5);
                    rec.stop();
                    if another {
                        rec.start();
                        rec.run(3);
                    }
                }
            });
            let puts = w.pass().unwrap();
            in_the_pass += u32::from(puts.len() == 2);
            assert_eq!(puts.iter().filter(|p| p.kept.is_ok()).count(), w.check(), "{after}");
            w.settle();
            let started = w.rec().starts as usize;
            assert_eq!(w.check(), started, "{after}");
            assert!(w.rec().listed().iter().all(|s| s.marks.kept.is_some()), "{after}");
        }
    }
    assert!(in_the_pass > 0, "one that ends before the scan reaches it is kept in the same pass");
}

#[test]
fn a_workout_a_reset_ended_is_kept_once_as_recovery_closed_it() {
    for tear in [FlashTear::Clean, FlashTear::Partial, FlashTear::Blank] {
        // The power goes in a sample's program, or in the stop's.
        for nth in 1..=10 {
            let mut w = Watch::new(4, nth);
            w.rec().workout(20);
            w.rec().start();
            w.rec().run(3);
            w.flash.0.borrow_mut().tear_after(nth, tear);
            w.rec().run(9);
            w.rec().stop();
            assert!(w.flash.dead());
            // And again as recovery closes it.
            for again in [None, Some(1), Some(2)] {
                w.boot_cut(again.map(|n| (n, tear)));
            }
            w.boot();
            let why = format!("{tear:?} {nth}");
            assert_eq!(w.rec().listed().len(), 2, "{why}");
            let puts = w.pass().unwrap();
            assert_eq!(
                puts.iter().map(|p| (p.kept, p.told)).collect::<Vec<_>>(),
                [(Ok(1), true), (Ok(2), true)]
            );
            w.boot();
            assert!(w.pass().unwrap().is_empty(), "{why}");
            assert_eq!(w.check(), 2, "{why}");
        }
    }
}

#[test]
fn a_cut_in_the_keep_of_a_workout_recovery_closed_keeps_it_once() {
    let mut cuts = 0;
    for cut in (0..40).step_by(3) {
        let mut w = Watch::new(4, 1);
        w.rec().workout(20);
        w.rec().start();
        w.rec().run(30);
        w.boot_cut(Some((1, FlashTear::Partial)));
        w.boot();
        w.card().cut_after(cut, Tear::New);
        cuts += u32::from(w.pass().is_err());
        w.boot();
        all_kept_once_and_marked(&mut w, 2, &format!("{cut}"));
        w.boot();
        assert!(w.pass().unwrap().is_empty());
    }
    assert!(cuts > 10);
}

/// The reset comes as the recorder takes the page of the workout being kept: in a retire
/// mark, the erase, the page's header, or the first entries after.
#[test]
fn a_reset_as_the_log_takes_the_page_of_a_workout_being_kept_leaves_it_whole_or_not_at_all() {
    let (waits, card) = {
        let (mut w, _) = about_to_turn(40);
        w.meanwhile(|_, _| {});
        w.pass().unwrap();
        (w.step.get(), w.card_waits())
    };
    let (mut held, mut gone) = (0, 0);
    let chosen =
        |after: &u32| after.is_multiple_of(50) || card.iter().step_by(3).any(|c| c == after);
    for after in (0..waits).filter(chosen) {
        for tear in [FlashTear::Partial, FlashTear::Blank] {
            for nth in 1..=6 {
                let (mut w, _) = about_to_turn(40);
                w.meanwhile(move |step, rec| {
                    if step == after {
                        rec.flash.0.borrow_mut().tear_after(nth, tear);
                        rec.run(30);
                    }
                });
                let _ = w.pass();
                assert!(w.flash.dead());
                w.boot();
                let why = format!("{after} {tear:?} {nth}");
                assert!(w.check() <= 1, "{why}");
                w.rec().give_up();
                w.settle();
                let (records, lost) = w.checked();
                assert!(records + lost as usize == 1, "{why}: {records} held, {lost} gone");
                held += records;
                gone += lost;
            }
        }
    }
    assert!(held > 10 && gone > 10, "{held} held, {gone} gone");
}

#[test]
fn while_the_archive_is_away_the_log_drops_only_its_oldest_and_says_so() {
    let mut w = Watch::new(3, 1);
    for _ in 0..12 {
        w.rec().workout(200);
    }
    let (held, gone) = w.checked();
    let said = w.rec().reported;
    assert!(held == 0 && gone > 4 && gone == said, "{held} held, {gone} gone, {said} said");
    // The card does not answer for a while.
    w.card().vanish(100);
    assert_eq!(w.pass().err(), Some(Error::Card(Fault::Failed)));
    assert!(w.rec().listed().iter().all(|s| s.marks.kept.is_none()));
    w.card().vanish(0);
    w.settle();
    let listed = w.rec().listed();
    assert!(listed.iter().all(|s| s.marks.kept.is_some()));
    assert_eq!(w.checked(), (listed.len(), gone));
    assert_eq!(w.rec().reported, said, "none dropped since was not archived");
    for _ in 0..12 {
        w.rec().workout(200);
    }
    let left = w.rec().listed().len() as u32;
    let said = w.rec().reported;
    assert_eq!(w.checked(), (listed.len(), said), "it says of each one gone");
    assert_eq!(said, gone + 12 - left, "and of none the archive holds");
}

impl Watch {
    /// `archive claim`: whatever the archive held is gone.
    fn claim(&mut self, n: u32, shape: Shape) {
        self.mounted = None;
        self.rec().log.archive_is(Standing::Nothing);
        claim(&mut *self.card(), PLACE, shape, area(n)).unwrap();
        self.hold().unwrap();
    }

    fn waiting(&self) -> usize {
        let mut rec = self.rec();
        let archive = rec.log.archive();
        rec.listed().iter().filter(|s| s.marks.waits(&archive)).count()
    }
}

/// Whatever the archive before it had, the new one gets all the log has left, once.
#[test]
fn a_new_archive_gets_what_the_log_still_holds() {
    let mut w = Watch::new(4, 1);
    for _ in 0..3 {
        w.rec().workout(300);
    }
    w.pass().unwrap();
    assert_eq!(w.waiting(), 0);
    let room = w.rec().log.headroom();
    w.claim(8, shape());
    assert_eq!(w.waiting(), 3);
    assert!(w.rec().log.headroom() < room, "the log alone has them");
    all_kept_once_and_marked(&mut w, 3, "claimed anew");
    assert_eq!(w.rec().log.headroom(), room);
    w.boot();
    assert!(w.pass().unwrap().is_empty());
}

/// The archive that has the workout goes before the log is told: the mark is that one's, and says
/// nothing of the next.
#[test]
fn a_claim_between_a_copy_and_its_mark_loses_no_workout() {
    let mut w = three();
    let s = w.rec().listed()[0];
    let kept = w.put(&s).unwrap();
    w.claim(8, shape());
    w.rec().log.mark(&s, Mark::Kept(kept)).unwrap();
    assert!((0..99).any(|_| w.rec().log.count_marks(64)));
    assert_eq!(w.waiting(), 3);
    let puts = w.pass().unwrap();
    assert_eq!(puts.iter().map(|p| p.kept).collect::<Vec<_>>(), [1, 2, 3].map(Ok));
    assert_eq!(w.check(), 3);
}

impl Watch {
    /// The captures' part, with `n` more in it.
    fn capture(&mut self, n: u32) -> Archive<Hooked> {
        self.alone();
        let (card, turns) = (self.card.clone(), wrist_archive::fake::turns());
        let mut a =
            common::mount_part(card, PLACE, shape().sectors(), Part::Captures, turns).unwrap();
        for recording in 1..=n {
            block_on(async {
                let mut units = [[Sector::ZERO; 8]; 2];
                let turn = a.turns().turn().await;
                let c = Capture { recording, part: 0, kind: 7, start_utc: 1, zone_quarters: None };
                let mut g = a.open(turn, &mut units, c).await.unwrap();
                a.grow(&mut g, &[7; 100]).await.unwrap();
                a.close(&mut g, 1).await.unwrap();
            });
        }
        a
    }
}

/// Both parts are of one area and number from 1: a mark is told by the workouts' alone.
#[test]
fn a_number_only_the_captures_have_is_no_workouts() {
    let mut w = Watch::new(4, 1);
    w.rec().workout(300);
    w.pass().unwrap();
    w.rec().workout(300);
    let mut captures = w.capture(5);
    assert_eq!(captures.numbers(), Some(1..=5));
    assert_eq!(captures.standing(), None);
    let s = w.rec().listed()[1];
    let of_capture = Kept { area: captures.area().digest(), seq: 3 };
    w.rec().log.mark(&s, Mark::Kept(of_capture)).unwrap();
    w.hold().unwrap();
    assert_eq!(w.waiting(), 1);
    let s = w.rec().listed()[1];
    assert_eq!(s.marks.kept, Some(of_capture));
    let mut flash = w.flash.clone();
    let mut unit = [Sector::ZERO; 8];
    let kept =
        block_on(keep(&Alone::new(&mut captures), &mut flash, &s, &FIT, &mut unit, async || {}));
    assert_eq!(kept, Err(NotKept::Archive(Error::WrongPart)));
    let puts = w.pass().unwrap();
    assert_eq!(puts.iter().map(|p| (p.kept, p.told)).collect::<Vec<_>>(), [(Ok(2), true)]);
    assert_eq!((w.check(), w.waiting()), (2, 0));
}

/// The log's marks are of the archive before, whose numbers the captures come to first.
#[test]
fn a_new_archive_with_captures_gets_what_the_log_still_holds() {
    let mut w = Watch::new(4, 1);
    for _ in 0..3 {
        w.rec().workout(300);
    }
    w.capture(2);
    w.pass().unwrap();
    let room = w.rec().log.headroom();
    w.claim(8, shape());
    assert_eq!(w.capture(0).numbers(), None);
    w.capture(6);
    for reset in [false, true] {
        if reset {
            w.boot();
            w.hold().unwrap();
        }
        assert_eq!(w.waiting(), 3);
        assert!(w.rec().log.headroom() < room);
    }
    all_kept_once_and_marked(&mut w, 3, "claimed anew");
    assert_eq!(w.waiting(), 0);
}

/// A workout whose record the archive's ring has let go is the log's alone again.
#[test]
fn a_workout_the_archive_let_go_goes_there_again() {
    let mut w = Watch::new(4, 1);
    // The archive has room for three records, the log for all.
    w.claim(8, shape_of(3));
    let mut laps = 0;
    for n in 1..=5 {
        w.rec().workout(150);
        w.pass().unwrap();
        let listed = w.rec().listed();
        let held = w.records().len();
        laps += u32::from(listed.len() > held);
        assert_eq!(w.waiting(), listed.len() - held, "{n}");
        let archive = w.rec().log.archive();
        for s in &listed {
            let there = w.records().iter().any(|(r, ..)| r.header() == s.header);
            assert_eq!(s.marks.archived(&archive), there, "{n}");
        }
    }
    assert!(laps > 0);
    assert!(w.records().last().unwrap().0.seq > 5, "some twice");
}

impl Watch {
    /// `archive give up`, once nothing of record `seq` reads.
    fn give_up(&mut self, seq: u32) {
        let [first, copy] = common::intents(64, seq);
        for at in [first, copy, first + 1] {
            self.card().kill(at);
        }
        self.boot();
        assert_eq!(common::give_up(self.hold().unwrap()), Ok(1));
        self.asks.all();
    }
}

/// The mark of a workout whose record was given up is not believed for ever: neither a reset nor a
/// pass that could not come to it leaves it so.
#[test]
fn a_workout_whose_record_was_given_up_goes_there_again() {
    for reset in [false, true] {
        let mut w = three();
        w.pass().unwrap();
        w.give_up(2);
        if reset {
            w.boot();
        }
        let puts = w.pass().unwrap();
        assert_eq!(puts.iter().map(|p| (p.kept, p.told)).collect::<Vec<_>>(), [(Ok(4), true)]);
        assert_eq!(w.check(), 3);
        assert!(w.pass().unwrap().is_empty());
    }
}

#[test]
fn a_pass_that_was_to_ask_of_all_and_did_not_come_to_them_is_followed_by_one_that_does() {
    let asks = Asks::default();
    assert!(asks.take() && !asks.take(), "the first since a reset");
    for (later, unpinned) in [(true, false), (false, true), (false, false)] {
        asks.ended(Again { later, unpinned, failed: true });
        assert_eq!(asks.take(), later || unpinned);
    }
    asks.all();
    assert!(asks.take());
}

/// With no mark to go by, the archive is asked, and is not given the workout twice.
#[test]
fn a_workout_with_its_marks_spent_is_found_by_name() {
    let mut w = three();
    w.pass().unwrap();
    let s = w.rec().listed()[0];
    for n in 1..=4 {
        *w.flash.0.borrow_mut().raw(s.at.page, s.at.quad + n).unwrap() = [0; 16];
    }
    w.boot();
    for _ in 0..2 {
        let puts = w.pass().unwrap();
        assert_eq!(puts.iter().map(|p| (p.kept, p.told)).collect::<Vec<_>>(), [(Ok(1), false)]);
        assert_eq!(w.check(), 3);
    }
}

/// After a reset with the card away, a mark is all there is to go by, and is believed.
#[test]
fn a_mark_is_believed_while_the_card_is_away() {
    let mut w = Watch::new(3, 1);
    w.rec().workout(200);
    w.pass().unwrap();
    w.boot();
    w.card().vanish(100_000);
    assert!(w.pass().is_err());
    assert_eq!(w.rec().log.archive(), Standing::Unread);
    assert_eq!(w.waiting(), 0);
    for _ in 0..8 {
        w.rec().workout(200);
    }
    let left = w.rec().listed().len() as u32;
    assert_eq!(w.rec().reported, 8 - left, "all that are gone but the first");
    w.card().vanish(0);
    w.settle();
    let listed = w.rec().listed().len();
    assert_eq!(w.check(), 1 + listed);
}

/// Workouts, resets, passes with the recorder at work, and cuts of the card and of the flash,
/// in any order.
#[test]
fn any_run_of_workouts_passes_and_cuts_loses_no_workout_and_keeps_none_twice() {
    for seed in 1..=40u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut below = |n: u32| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 20) as u32 % n
        };
        let mut w = Watch::new(3 + (seed % 2) as u16, seed);
        for act in 0..16 {
            match below(8) {
                0 | 1 => w.rec().workout(below(260)),
                2 => {
                    w.rec().start();
                    w.rec().run(below(300));
                }
                3 => w.rec().stop(),
                4 => w.boot(),
                5 => {
                    let (from, each, ends) = (below(300), below(3), below(40));
                    let mut more = 3;
                    w.meanwhile(move |step, rec| {
                        if step >= from && more > 0 {
                            if rec.on.is_none() {
                                rec.start();
                            }
                            rec.run(each);
                            if step % 40 == ends {
                                rec.stop();
                                more -= 1;
                            }
                        }
                    });
                    let _ = w.pass();
                    w.alone();
                }
                6 => {
                    let (cut, tear) = (below(60), Tear::ALL[below(4) as usize]);
                    w.card().cut_after(cut, tear);
                    let _ = w.pass();
                    w.boot();
                }
                _ => {
                    let tears = [FlashTear::Clean, FlashTear::Partial, FlashTear::Blank];
                    let (nth, tear) = (1 + below(40), tears[below(3) as usize]);
                    w.flash.0.borrow_mut().tear_after(nth.into(), tear);
                    w.rec().workout(below(30));
                    let _ = w.pass();
                }
            }
            while w.flash.dead() {
                w.boot();
            }
            let (held, gone) = w.checked();
            assert!(
                gone == 0 || w.rec().reported > 0 || w.rec().unreported,
                "{seed} {act}: {held} held"
            );
        }
        w.boot();
        w.settle();
        w.check();
    }
}

/// The log is erased, and what it records next shares a name's half with one the archive has: its
/// nonce, or, the clock set back, its start.
#[test]
fn a_workout_that_shares_half_a_name_with_one_archived_is_kept_as_its_own() {
    let mut w = Watch::new(4, 1);
    w.rec().workout(50);
    w.settle();
    for (same_start, same_nonce) in [(false, true), (true, false)] {
        *w.flash.0.borrow_mut() = FakeFlash::new(4, 2);
        w.rec().boot(None);
        w.rec().starts -= u32::from(same_start);
        w.rec().names -= u32::from(same_nonce);
        w.rec().workout(50);
        let puts = w.pass().unwrap();
        assert!(puts.len() == 1 && puts[0].kept.is_ok() && puts[0].told, "{same_start}");
    }
    let records = w.records();
    let rec = w.rec();
    assert_eq!(records.len(), 3);
    for ((r, fit, quads), of) in records.iter().zip(&rec.truth) {
        assert_eq!(r.header(), of.header);
        assert!(*quads == of.quads && fit == of.fit(), "record {}", r.seq);
    }
    let names = [0, 1, 2].map(|n| rec.truth[n].header.id());
    assert_eq!(names[0].nonce, names[1].nonce);
    assert_eq!(names[1].start_utc, names[2].start_utc);
}

#[test]
fn a_workout_reset_before_its_first_sample_is_kept() {
    let mut w = Watch::new(4, 1);
    w.rec().start();
    w.boot();
    let puts = w.pass().unwrap();
    assert_eq!(puts.iter().map(|p| (p.kept, p.told)).collect::<Vec<_>>(), [(Ok(1), true)]);
    assert_eq!(w.check(), 1);
}
