//! Workouts recorded in the log, kept in the archive and read back from the drive and the copy.

#![allow(clippy::cast_possible_truncation)]

mod common;

use core::cell::Cell;

use common::{claim, Workout as _};
use embassy_futures::block_on;
use fit_encoder::VecSink;
use wrist_archive::fake::{Alone, FakeCard, Fault, Sick, Tear};
use wrist_archive::{
    keep, pass, Again, Archive, AreaId, Error, NextToKeep, NotKept, Record, Sector, Shape, Then,
};
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{write_fit, Creator, FitOptions};
use wrist_workout::format::{Channels, QUADS_PER_PAGE};
use wrist_workout::{raw, read, Flash, Log, Nonce, Start, Summary, WorkoutId};

const PLACE: u32 = 409_600;
const FIT: FitOptions<'static> = FitOptions::new(Creator::una_watch(Some(70)));

fn shape() -> Shape {
    common::shape(16, 200)
}

fn archive() -> Archive<FakeCard> {
    let mut card = FakeCard::new(shape().sectors());
    claim(&mut card, PLACE, shape(), AreaId([7; 16])).unwrap();
    mount(card)
}

fn mount(card: FakeCard) -> Archive<FakeCard> {
    common::mount(card, PLACE, shape().sectors()).unwrap()
}

fn log() -> Log<FakeFlash> {
    Log::mount(FakeFlash::new(6, 1)).unwrap().0
}

fn record(log: &mut Log<FakeFlash>, seconds: u32) -> Summary {
    let start = Start {
        utc: 1_798_000_000,
        sport: 62,
        sub_sport: 0,
        channels: Channels::HEART_RATE,
        zone_quarters: Some(-20),
    };
    let id = log.begin(start).unwrap();
    for t in 0..seconds {
        log.heart_rate(t, Some(100 + (t % 70) as u8)).unwrap();
    }
    log.lap(seconds).unwrap();
    log.stop(seconds + 5).unwrap();
    log.find(id).unwrap()
}

fn put(
    a: &mut Archive<FakeCard>,
    log: &mut Log<FakeFlash>,
    s: &Summary,
) -> Result<u32, NotKept<Fault>> {
    block_on(keep(&Alone::new(a), log.flash(), s, &FIT, &mut [Sector::ZERO; 8], async || {}))
}

/// The records held, all of which read.
fn held(a: &mut Archive<FakeCard>) -> Vec<Record> {
    let (all, unread) = common::list(a);
    assert_eq!(unread, []);
    all
}

fn part(a: &mut Archive<FakeCard>, r: &Record, raw: bool) -> Vec<u8> {
    let len = if raw { r.raw().len } else { r.len } as usize;
    let mut out = vec![Sector::ZERO; len.div_ceil(512)];
    block_on(a.read(r, raw, 0, &mut out)).unwrap();
    out.iter().flat_map(|s| s.0).take(len).collect()
}

fn check(a: &mut Archive<FakeCard>, log: &mut Log<FakeFlash>, s: &Summary, r: &Record) {
    let VecSink(fit) = write_fit(log.flash(), s.header.id(), &FIT, VecSink::default()).unwrap();
    assert!(part(a, r, false) == fit, "the file the log gives");
    let mut copy = raw::log_of(&part(a, r, true)).unwrap();
    let VecSink(again) = write_fit(&mut copy, s.header.id(), &FIT, VecSink::default()).unwrap();
    assert!(again == fit, "the file its quad-words give");
    assert_eq!((r.facts().duration, r.facts().laps), (s.duration, s.laps));
}

#[test]
fn a_kept_workout_is_the_logs_and_is_kept_once() {
    let (mut a, mut log) = (archive(), log());
    for seconds in [1, 700, 5000] {
        let s = record(&mut log, seconds);
        let seq = put(&mut a, &mut log, &s).unwrap();
        assert_eq!(put(&mut a, &mut log, &s), Ok(seq), "a cut before the log was told");
        let r = block_on(a.record(seq)).unwrap().unwrap();
        check(&mut a, &mut log, &s, &r);
    }
    assert_eq!(held(&mut a).len(), 3);
}

/// An archive with one workout, the log with it, and the workout.
fn one_kept() -> (FakeCard, FakeFlash, Summary) {
    let (mut a, mut log) = (archive(), log());
    let first = record(&mut log, 900);
    put(&mut a, &mut log, &first).unwrap();
    (a.into_inner(), log.into_inner(), first)
}

#[test]
fn a_cut_anywhere_keeps_the_workout_once_when_it_is_kept_again() {
    let (card, flash, first) = one_kept();
    let mut log = Log::mount(flash).unwrap().0;
    let s = record(&mut log, 2500);
    for tear in Tear::ALL {
        for cut in 0..60 {
            let mut card = card.clone();
            card.cut_after(cut, tear);
            let mut a = mount(card);
            let done = put(&mut a, &mut log, &s).is_ok();
            let mut card = a.into_inner();
            let was_cut = card.power_on();
            assert!(done || was_cut);
            let mut a = mount(card);
            put(&mut a, &mut log, &s).unwrap_or_else(|e| panic!("{tear:?} {cut}: {e:?}"));
            let all = held(&mut a);
            assert_eq!(all.len(), 2, "{tear:?} {cut}");
            check(&mut a, &mut log, &first, &all[0]);
            check(&mut a, &mut log, &s, &all[1]);
        }
    }
}

/// The sector record `seq` has its commit in.
fn commit(seq: u32) -> u32 {
    common::intents(16, seq)[0] + 1
}

#[test]
fn a_workout_whose_commit_was_lost_and_whose_file_has_changed_is_kept_again() {
    let (mut card, flash, s) = one_kept();
    let mut log = Log::mount(flash).unwrap().0;
    card.kill(commit(1));
    let mut a = mount(card);
    let newer = FitOptions::new(Creator::una_watch(Some(71)));
    let kept = block_on(keep(
        &Alone::new(&mut a),
        log.flash(),
        &s,
        &newer,
        &mut [Sector::ZERO; 8],
        async || {},
    ));
    assert_eq!(kept, Ok(2));
    assert_eq!(common::list(&mut a).1, [1]);
    assert_eq!(put(&mut a, &mut log, &s), Ok(2), "and then only once");
}

#[test]
fn a_workout_whose_commit_takes_at_the_second_try_is_kept_once() {
    let (mut card, flash, s) = one_kept();
    let mut log = Log::mount(flash).unwrap().0;
    card.kill(commit(1));
    card.misprint = Some(0);
    let mut a = mount(card);
    assert_eq!(put(&mut a, &mut log, &s), Ok(1));
    let all = common::list(&mut a).0;
    check(&mut a, &mut log, &s, &all[0]);
}

fn after(all: &[Summary], last: Option<WorkoutId>) -> Option<Summary> {
    let mut next = NextToKeep::after(last);
    for s in all {
        next.take(s);
    }
    next.picked()
}

/// A pass over `all` as the keep task makes it: whether to make it again, and what came of each.
fn over(
    a: &mut Archive<FakeCard>,
    log: &mut Log<FakeFlash>,
    all: &[Summary],
) -> (bool, Vec<Result<u32, NotKept<Fault>>>) {
    let mut came = Vec::new();
    let again = block_on(pass(
        async |last| after(all, last),
        async |s| {
            let kept = put(a, log, s);
            came.push(kept);
            kept.map(drop)
        },
    ));
    (again.later, came)
}

#[test]
fn one_workout_that_is_not_kept_does_not_stop_the_others() {
    let mut log = log();
    let all = [700, 900, 800].map(|seconds| record(&mut log, seconds));
    // The first unit of the data, which the first record takes.
    let unit = common::data(16);

    let mut card = archive().into_inner();
    card.sicken(unit, 1, Sick::Errors);
    let mut a = mount(card);
    let failed = Err(NotKept::Failed(Fault::Unreadable(unit)));
    assert_eq!(over(&mut a, &mut log, &all), (true, vec![failed, Ok(2), Ok(3)]));
    assert_eq!(over(&mut a, &mut log, &all), (false, vec![Ok(4), Ok(2), Ok(3)]));

    let mut card = archive().into_inner();
    // Past the intent and its copy.
    card.misprint = Some(2);
    let mut a = mount(card);
    let misread = Err(NotKept::Archive(Error::ReadBack));
    assert_eq!(over(&mut a, &mut log, &all), (true, vec![misread, Ok(2), Ok(3)]));
    assert_eq!(over(&mut a, &mut log, &all), (false, vec![Ok(4), Ok(2), Ok(3)]));

    while log.find(all[2].header.id()).is_some() {
        record(&mut log, 1500);
    }
    let all = [all[0], all[2], record(&mut log, 700)];
    let gone = Err(NotKept::Gone);
    assert_eq!(over(&mut archive(), &mut log, &all), (false, vec![gone, gone, Ok(1)]));
}

#[test]
fn a_card_that_is_away_ends_a_pass_to_be_made_again() {
    let mut log = log();
    let all = [700, 900].map(|seconds| record(&mut log, seconds));
    let mut card = archive().into_inner();
    card.cut_after(5, Tear::Old);
    let mut a = mount(card);
    let off = Err(NotKept::Archive(Error::Card(Fault::Off)));
    assert_eq!(over(&mut a, &mut log, &all), (true, vec![off]));
    let mut card = a.into_inner();
    card.power_on();
    let mut a = mount(card);
    assert_eq!(over(&mut a, &mut log, &all), (false, vec![Ok(2), Ok(3)]));
}

/// Only what a pin is in the way of is to be tried again when one is let go.
#[test]
fn a_pass_tells_what_waits_for_a_pin() {
    let mut log = log();
    let all = [700, 900].map(|seconds| record(&mut log, seconds));
    for (e, later, unpinned, failed) in [
        (Error::Pinned, false, true, false),
        (Error::ReadBack, true, false, true),
        (Error::Differs, false, false, true),
        (Error::Card(Fault::Failed), true, false, true),
        (Error::Unclaimed, false, false, false),
    ] {
        let again =
            block_on(pass(async |last| after(&all, last), async |_| Err(NotKept::Archive(e))));
        assert_eq!(again, Again { later, unpinned, failed }, "{e:?}");
    }
    let mut errors = [Error::Pinned, Error::Card(Fault::Failed)].into_iter();
    let again = block_on(pass(
        async |last| after(&all, last),
        async |_| Err(NotKept::Archive(errors.next().unwrap())),
    ));
    assert_eq!(again, Again { later: true, unpinned: true, failed: true });
}

#[test]
fn the_wearer_is_told_until_every_workout_is_kept() {
    let kept = Again::default();
    let failed = Again { failed: true, ..kept };
    let pinned = Again { unpinned: true, ..kept };
    for told in [false, true] {
        assert!(failed.tells(told));
        assert!(!kept.tells(told));
        assert_eq!(pinned.tells(told), told);
    }
}

#[test]
fn an_archive_that_can_take_none_ends_a_pass_for_good() {
    for e in [Error::Unclaimed, Error::Version(3), Error::Spent] {
        assert_eq!(NotKept::<Fault>::from(e).then(), Then::Stop, "{e:?}");
    }
}

#[test]
fn a_workout_the_log_takes_meanwhile_is_not_kept() {
    let mut refused = 0;
    for after in (0..4000).step_by(97) {
        let mut a = archive();
        let mut log = log();
        let s = record(&mut log, 3000);
        let before = log.flash().clone();
        while log.find(s.header.id()).is_some() {
            record(&mut log, 1500);
        }
        let taken = log.into_inner();
        // The log as it was up to `after` steps, and as it is from then on.
        let steps = Cell::new(0u32);
        let mut flash = Turning { before, taken, steps: &steps, after };
        let kept = block_on(keep(
            &Alone::new(&mut a),
            &mut flash,
            &s,
            &FIT,
            &mut [Sector::ZERO; 8],
            async || {
                steps.set(steps.get() + 1);
            },
        ));
        match kept {
            Ok(seq) => {
                let r = block_on(a.record(seq)).unwrap().unwrap();
                let mut log = Log::mount(flash.before).unwrap().0;
                check(&mut a, &mut log, &s, &r);
            }
            Err(NotKept::Archive(Error::Card(e))) => panic!("{e:?}"),
            Err(_) => {
                refused += 1;
                let mut a = mount(a.into_inner());
                assert_eq!(held(&mut a), []);
            }
        }
    }
    assert!(refused > 10, "{refused}");
}

struct Turning<'a> {
    before: FakeFlash,
    taken: FakeFlash,
    steps: &'a Cell<u32>,
    after: u32,
}

impl wrist_workout::Flash for Turning<'_> {
    type Error = <FakeFlash as wrist_workout::Flash>::Error;

    fn pages(&self) -> u16 {
        self.before.pages()
    }

    fn read(&mut self, page: u16, quad: u16) -> Result<[u8; 16], wrist_workout::Unreadable> {
        if self.steps.get() < self.after { &mut self.before } else { &mut self.taken }
            .read(page, quad)
    }

    fn program(&mut self, _: u16, _: u16, _: &[u8; 16]) -> Result<(), Self::Error> {
        unreachable!()
    }

    fn erase(&mut self, _: u16) -> Result<(), Self::Error> {
        unreachable!()
    }
}

/// The summary a list gives of a workout named `nonce`, waiting or not.
fn waiting(nonce: u32, waits: bool) -> Summary {
    let mut log = log();
    let start = Start {
        utc: 1_798_000_000,
        sport: 62,
        sub_sport: 0,
        channels: Channels::HEART_RATE,
        zone_quarters: None,
    };
    let id = log.start(Nonce::new(nonce).unwrap(), start).unwrap();
    log.stop(1).unwrap();
    Summary { archived: !waits, ..log.find(id).unwrap() }
}

/// The order is the list's, whatever the names; a workout kept or being recorded is passed over.
#[test]
fn the_next_to_keep_is_the_oldest_waiting_after_the_last_in_the_logs_order() {
    let mut all = [waiting(9, false), waiting(800, true), waiting(7, true), waiting(30, false)]
        .into_iter()
        .chain([waiting(2, true), Summary { recording: true, ..waiting(5, true) }])
        .collect::<Vec<_>>();
    let id = |s: &Summary| Some(s.header.id());
    let pick = |all: &[Summary], last| after(all, last).map(|s| s.header.nonce.get());
    assert_eq!(pick(&all, None), Some(800));
    assert_eq!(pick(&all, id(&all[0])), Some(800));
    assert_eq!(pick(&all, id(&all[1])), Some(7));
    all[1].archived = true;
    assert_eq!(pick(&all, id(&all[1])), Some(7), "the last kept meanwhile");
    assert_eq!(pick(&all, id(&all[2])), Some(2));
    assert_eq!(pick(&all, id(&all[4])), None);
    assert_eq!(pick(&all[2..], id(&all[1])), Some(7), "the last dropped meanwhile");
    assert_eq!(pick(&[], None), None);
    all.push(all[2]);
    assert_eq!(pick(&all, id(&all[2])), None, "a name listed twice ends a pass all the same");
}

/// An ECC error since makes the log's quad-words, and the file they give, other than the archive's.
#[test]
fn a_workout_whose_log_reads_otherwise_since_is_not_kept_again() {
    let (card, mut flash, s) = one_kept();
    let before = block_on(raw::digest(&mut flash, &s, async || {}));
    flash.make_unreadable(s.at.page, s.at.quad + 9);
    assert_ne!(block_on(raw::digest(&mut flash, &s, async || {})), before);
    let mut log = Log::mount(flash).unwrap().0;
    let mut a = mount(card);
    assert_eq!(put(&mut a, &mut log, &s), Ok(1));
    assert_eq!(held(&mut a).len(), 1);
}

/// A page's header that does not read cuts the workout short there, in the copy too.
#[test]
fn a_workout_the_log_has_more_of_since_is_kept_again() {
    let mut log = log();
    let s = record(&mut log, 9000);
    let mut flash = log.flash().clone();
    for copy in [0, QUADS_PER_PAGE - 1] {
        flash.make_unreadable(s.at.page + 1, copy);
    }
    let mut short = None;
    read::list(&mut flash, |s| short = Some(*s));
    let short = short.unwrap();
    assert!(short.header == s.header && short.samples < s.samples);
    let mut a = archive();
    assert_eq!(
        block_on(keep(
            &Alone::new(&mut a),
            &mut flash,
            &short,
            &FIT,
            &mut [Sector::ZERO; 8],
            async || {}
        )),
        Ok(1)
    );
    for _ in 0..2 {
        assert_eq!(put(&mut a, &mut log, &s), Ok(2));
    }
    let all = held(&mut a);
    check(&mut a, &mut log, &s, &all[1]);
}

/// The archive answers for it, so the log need not hold it any longer.
#[test]
fn a_workout_the_archive_holds_is_kept_though_the_log_has_dropped_it() {
    let (card, flash, s) = one_kept();
    let mut empty = Log::mount(FakeFlash::new(flash.pages(), 1)).unwrap().0;
    let mut a = mount(card);
    assert_eq!(put(&mut a, &mut empty, &s), Ok(1));
}
