//! The one list of the log's workouts and the archive's.

#![allow(clippy::cast_possible_truncation)]

mod common;
mod watch;

use std::cell::Cell;
use std::collections::HashSet;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use common::Workout as _;
use embassy_futures::block_on;
use proptest::prelude::*;
use watch::{Card, Watch};
use wrist_archive::fake::Sick;
use wrist_archive::{newest, page, Cursor, Entry, Newest, Page, Status, PAGE as N};
use wrist_archive::{Facts, New, Raw, Sector, Shared as _};
use wrist_flash::plan::crc32;
use wrist_workout::format::{self, MARKS};
use wrist_workout::{Channels, Header, Mark, Nonce, Standing, WorkoutId};

fn ids<'a>(entries: impl Iterator<Item = &'a Entry>) -> Vec<WorkoutId> {
    entries.filter_map(Entry::header).map(|h| h.id()).collect()
}

/// The pages to the last.
fn all(w: &Watch, from: Cursor) -> Vec<Page> {
    let mut pages = vec![w.page(from)];
    while pages[pages.len() - 1].more {
        assert!(pages.len() < 10_000, "a list without an end");
        pages.push(w.page(pages[pages.len() - 1].cursor));
    }
    pages
}

fn last(pages: &[Page]) -> &Page {
    &pages[pages.len() - 1]
}

fn entries(pages: &[Page]) -> Vec<Entry> {
    pages.iter().flat_map(Page::entries).copied().collect()
}

/// Where record `seq` of `slots` has its commit.
fn commit(slots: u32, seq: u32) -> u32 {
    2048 + 4 * (seq % slots) + 1
}

fn kill_whole(card: &mut wrist_archive::fake::FakeCard, slots: u32, seq: u32) {
    for at in common::intents(slots, seq) {
        card.kill(at);
    }
    card.kill(commit(slots, seq));
}

#[test]
fn the_logs_part_comes_first_and_an_archived_workout_only_from_the_archive() {
    let (w, archived) = Watch::with(2, 16);
    let archived = [archived[0], archived[1]];
    let waiting = w.record(60);
    let given_up = w.record(60);
    let s = w.stored()[3];
    w.log.0.borrow_mut().mark(&s, Mark::GivenUp).unwrap();
    let recording = w.start();

    let page = w.page(Cursor::default());
    assert_eq!((page.more, page.archive), (false, Status::Ready));
    let given: Vec<_> = page
        .entries()
        .map(|entry| match entry {
            Entry::Stored(s) => (s.header.id(), Some((s.recording, s.marks.given_up))),
            Entry::Archived(r) => (r.header().id(), None),
            other => panic!("{other:?}"),
        })
        .collect();
    let stored = [
        (waiting, Some((false, false))),
        (given_up, Some((false, true))),
        (recording, Some((true, false))),
    ];
    assert_eq!(given, [&stored[..], &archived.map(|id| (id, None))].concat());
}

#[test]
fn a_later_list_gives_only_what_is_new() {
    let (w, first) = Watch::with(12, 32);
    let pages = all(&w, Cursor::default());
    assert_eq!((pages.len(), ids(entries(&pages).iter())), (3, first));
    let later = w.page(last(&pages).cursor);
    assert_eq!((later.entries().count(), later.more), (0, false));

    let new = w.record_and_archive();
    let waiting = w.record(60);
    let later = w.page(later.cursor);
    assert_eq!((ids(later.entries()), later.more), (vec![waiting, new], false));
}

#[test]
fn a_claim_starts_the_list_again() {
    let (w, ids_) = Watch::with(9, 32);
    let first = w.page(Cursor::default());
    w.claim();
    let pages = all(&w, first.cursor);
    assert_eq!(ids(entries(&pages).iter()), ids_, "all from the log now");
    assert!(entries(&pages).iter().all(|e| matches!(e, Entry::Stored(_))));
}

#[test]
fn a_claim_during_a_page_starts_the_list_again() {
    for polls in 1..12 {
        let (w, ids_) = Watch::with(4, 32);
        let p = interrupted(&w, Cursor::default(), polls, || w.claim());
        let rest = if p.more { all(&w, p.cursor) } else { Vec::new() };
        let given = [entries(&[p]), entries(&rest)].concat();
        let seen: HashSet<_> = ids(given.iter()).into_iter().collect();
        assert_eq!(seen, ids_.iter().copied().collect(), "after {polls}");
    }
}

#[test]
fn with_no_archive_that_reads_the_log_gives_all_it_has() {
    let (w, archived) = Watch::with(2, 16);
    let cursor = last(&all(&w, Cursor::default())).cursor;
    let waiting = w.record(60);
    let whole = [archived.clone(), vec![waiting]].concat();
    w.away();
    let p = w.page(cursor);
    assert_eq!((ids(p.entries()), p.more, p.archive), (whole.clone(), false, Status::Failing));
    w.back();
    let p = w.page(p.cursor);
    assert_eq!(ids(p.entries()), [waiting], "the place in the archive is kept");

    let Some(Card::Mounted(a)) = w.archive.0.take() else { panic!() };
    *w.archive.0.borrow_mut() = Some(Card::Unclaimed(a.into_inner()));
    let p = w.page(cursor);
    assert_eq!((ids(p.entries()), p.archive), (whole, Status::Unclaimed));
    assert_eq!((p.standing, newest_of::<16>(&w).standing), (Standing::Nothing, Standing::Nothing));
}

/// A read that fails takes 20 polls, so that a record that does not read takes longer than the 30
/// a page has for the card.
const LATE: usize = 30;

fn slowly(card: &mut wrist_archive::fake::FakeCard) {
    card.fails_after = 20;
}

/// The pages to the last, none of them long.
fn all_in_time(w: &Watch, mut from: Cursor) -> Vec<Page> {
    let mut pages: Vec<Page> = Vec::new();
    while pages.last().is_none_or(|p| p.more) {
        let (p, polls) = w.page_by(from, LATE);
        assert!(polls <= LATE + 2, "{polls} polls");
        assert!(pages.len() < 100, "a list without an end");
        from = p.cursor;
        pages.push(p);
    }
    pages
}

/// The records given as ones that do not read, each by the name the log has for it.
fn unread(pages: &[Page], ids_: &[WorkoutId]) -> Vec<u32> {
    let mut dead = Vec::new();
    for e in entries(pages) {
        match e {
            Entry::Dead(seq, h) => {
                assert_eq!(h.id(), ids_[seq as usize - 1]);
                dead.push(seq);
            }
            Entry::Unread(seq) => panic!("{seq} has no name"),
            Entry::Archived(_) | Entry::Stored(_) => {}
        }
    }
    dead
}

fn records(pages: &[Page]) -> Vec<u32> {
    let seq = |e| if let Entry::Archived(r) = e { Some(r.seq) } else { None };
    entries(pages).into_iter().filter_map(seq).collect()
}

#[test]
fn records_that_take_too_long_to_look_at_do_not_stop_a_list() {
    let dead = [1, 2, 5, 6, 12];
    let (w, ids_) = Watch::with(12, 32);
    let mut good = w.harm(|card| {
        slowly(card);
        for seq in dead {
            card.kill(commit(32, seq));
        }
    });
    let first = all_in_time(&w, Cursor::default());
    assert_eq!(
        (unread(&first, &ids_), records(&first)),
        (dead.to_vec(), vec![3, 4, 7, 8, 9, 10, 11])
    );
    assert_eq!(last(&first).archive, Status::Ready);
    let mut later = last(&first).cursor;
    for _ in 0..4 {
        let pages = all_in_time(&w, later);
        let told: HashSet<_> = unread(&pages, &ids_).into_iter().collect();
        assert_eq!(told, dead.into(), "each is given in every list");
        later = last(&pages).cursor;
    }
    slowly(&mut good);
    w.put_card(good);
    let mut now = Vec::new();
    for _ in 0..2 {
        let pages = all_in_time(&w, later);
        now.extend(records(&pages));
        later = last(&pages).cursor;
    }
    assert!(dead.iter().all(|seq| now.contains(seq)), "{now:?}");
}

#[test]
fn those_looked_at_again_take_turns() {
    let (w, ids_) = Watch::with(4, 32);
    let mut good = w.harm(|card| {
        slowly(card);
        (1..=3).for_each(|seq| card.kill(commit(32, seq)));
    });
    slowly(&mut good);
    let cursor = last(&all_in_time(&w, Cursor::default())).cursor;
    for dead in 1..=3 {
        let mut card = good.clone();
        card.kill(commit(32, dead));
        w.put_card(card);
        let (mut from, mut given) = (cursor, Vec::new());
        for _ in 0..3 {
            let pages = all_in_time(&w, from);
            assert!(unread(&pages, &ids_).contains(&dead));
            given.extend(records(&pages));
            from = last(&pages).cursor;
        }
        given.sort_unstable();
        assert_eq!(given, (1..=3).filter(|&seq| seq != dead).collect::<Vec<_>>());
    }
}

#[test]
fn a_card_that_is_gone_has_the_whole_log_listed_in_time() {
    for reads in [0, 1, 2] {
        let (w, ids_) = Watch::with(12, 32);
        w.on_card(|card| {
            slowly(card);
            card.vanish_after(reads, u32::MAX);
        });
        let pages = all_in_time(&w, Cursor::default());
        assert_eq!(last(&pages).archive, Status::Failing);
        let stored = |e: &Entry| if let Entry::Stored(s) = e { Some(s.header.id()) } else { None };
        let given: Vec<_> = entries(&pages).iter().filter_map(stored).collect();
        assert_eq!(given, ids_);
        assert!(unread(&pages, &ids_).len() <= 1, "the one looked at when it went: {pages:?}");
    }
}

/// When the archive goes away `polls` into a list, or its card answers no more under it.
fn failing(mut check: impl FnMut(&Watch, &[WorkoutId], usize, &dyn Fn())) {
    for polls in 0..20 {
        let (w, ids_) = Watch::with(12, 32);
        check(&w, &ids_, polls, &|| w.away());
        let (w, ids_) = Watch::with(12, 32);
        check(&w, &ids_, polls, &|| w.vanish());
    }
}

#[test]
fn an_archive_that_fails_during_a_list_leaves_out_none_the_log_has() {
    let (mut early, mut late) = (0, 0);
    failing(|w, ids_, polls, fail| {
        let mut pages = vec![interrupted(w, Cursor::default(), polls, fail)];
        if pages[0].more {
            pages.extend(all(w, pages[0].cursor));
        }
        if last(&pages).archive == Status::Ready {
            return;
        }
        let seen: HashSet<_> = ids(entries(&pages).iter()).into_iter().collect();
        assert_eq!(seen, ids_.iter().copied().collect(), "after {polls}");
        *if pages[0].entries().next().is_some() { &mut late } else { &mut early } += 1;

        w.back();
        let given = entries(&all(w, last(&pages).cursor));
        let archived = |e: &&Entry| matches!(e, Entry::Archived(_));
        let before = entries(&pages).iter().filter(archived).count();
        assert_eq!(given.iter().filter(archived).count(), 12 - before, "its place is kept");
    });
    assert!(early > 0 && late > 0);
}

#[test]
fn an_archive_that_fails_during_the_newest_leaves_out_none_the_log_has() {
    let mut failed = 0;
    failing(|w, ids_, polls, fail| {
        let p = newest_after::<16>(w, polls, fail);
        assert_eq!(ids(p.entries()), ids_, "after {polls}");
        if p.archive == Status::Failing {
            assert_eq!((p.stored, p.standing), (12, Standing::Unread));
            failed += 1;
        }
    });
    assert!(failed > 20);
}

/// The log no longer has them, and the last does not read.
#[test]
fn what_the_archive_gave_before_it_failed_stays_in_the_newest() {
    let w = Watch::new(2, common::shape(32, 600));
    let archived: Vec<_> = (0..4).map(|_| w.record_and_archive()).collect();
    while w.stored().iter().any(|s| archived.contains(&s.header.id())) {
        w.record(2000);
    }
    w.harm(|card| kill_whole(card, 32, 4));
    let kept = (0..20).any(|polls| {
        w.back();
        let p = newest_after::<16>(&w, polls, || w.vanish());
        let given = ids(p.entries());
        let has = |n: usize| given.contains(&archived[n]);
        p.archive == Status::Failing && (has(0), has(2), p.unread) == (false, true, 1)
    });
    assert!(kept);
}

#[test]
fn the_newest_looks_at_no_more_records_than_it_lists() {
    let reads = |n| {
        let (w, _) = Watch::with(n, 64);
        let count = Cell::new(0);
        w.on_card(|card| count.set(card.reads));
        newest_of::<5>(&w);
        w.on_card(|card| count.set(card.reads - count.get()));
        count.get()
    };
    assert_eq!(reads(5), reads(40));
}

#[test]
fn a_claim_during_the_newest_leaves_out_none() {
    for polls in 0..20 {
        let (w, ids_) = Watch::with(12, 32);
        let p = newest_after::<16>(&w, polls, || w.claim());
        assert_eq!(ids(p.entries()), ids_, "after {polls}");
    }
}

#[test]
fn a_record_that_does_not_read_is_named_by_its_intent_or_the_log() {
    let (w, ids_) = Watch::with(3, 16);
    w.harm(|card| {
        card.kill(commit(16, 1));
        kill_whole(card, 16, 2);
    });
    let p = w.page(Cursor::default());
    let [one, two, three] = p.entries().copied().collect::<Vec<_>>()[..] else { panic!("{p:?}") };
    let Entry::Dead(1, first) = one else { panic!("{one:?}") };
    let Entry::Dead(2, second) = two else { panic!("{two:?}") };
    assert_eq!([first.id(), second.id()], ids_[..2]);
    assert!(matches!(three, Entry::Archived(r) if r.seq == 3));
    let newest = newest_of::<16>(&w);
    assert_eq!((ids(newest.entries()), newest.unread), (ids_, 0));
}

#[test]
fn a_record_no_mark_of_the_log_names_is_unread() {
    let area = wrist_workout::marks::Area([9; 8]);
    for dropped in [false, true] {
        let w = Watch::new(2, common::shape(32, 600));
        w.record_and_archive();
        let id = w.record(60);
        assert!(w.archive_one(dropped));
        if dropped {
            while w.stored().iter().any(|s| s.header.id() == id) {
                w.record(2000);
            }
        } else {
            // By another archive's number, as after a claim.
            let s = w.stored()[1];
            w.log
                .0
                .borrow_mut()
                .mark(&s, Mark::Kept(wrist_workout::Kept { area, seq: 2 }))
                .unwrap();
        }
        w.harm(|card| kill_whole(card, 32, 2));
        let all = entries(&all(&w, Cursor::default()));
        assert!(all.contains(&Entry::Unread(2)), "{all:?}");
        assert!(!all.iter().any(|e| matches!(e, Entry::Dead(..))), "{all:?}");
        let newest = newest_of::<16>(&w);
        assert_eq!((ids(newest.entries()).contains(&id), newest.unread), (!dropped, 1));
    }
}

/// More than a cursor carries make a later list longer, and none is left out.
#[test]
fn what_did_not_read_is_looked_at_again() {
    for dead in [1u32, 3, 5] {
        let (w, _) = Watch::with(40, 64);
        let good = w.harm(|card| (1..=dead).for_each(|n| card.kill(commit(64, 2 * n))));
        let first = all(&w, Cursor::default());
        let given = |pages: &[Page]| {
            entries(pages).iter().filter(|e| matches!(e, Entry::Archived(_))).count()
        };
        assert_eq!(given(&first), 40 - dead as usize);
        let later = all(&w, last(&first).cursor);
        assert_eq!((later.len() == 1, given(&later) == 0), (dead <= 3, dead <= 3), "{dead} dead");
        w.put_card(good);
        let now = entries(&all(&w, last(&later).cursor));
        for n in 1..=dead {
            assert!(now.iter().any(|e| matches!(e, Entry::Archived(r) if r.seq == 2 * n)), "{n}");
        }
        assert_eq!(entries(&all(&w, last(&all(&w, last(&later).cursor)).cursor)), []);
    }
}

#[test]
fn those_looked_at_again_may_fill_a_page() {
    let (w, _) = Watch::with(3, 16);
    w.harm(|card| (1..=3).for_each(|n| card.kill(commit(16, n))));
    let cursor = last(&all(&w, Cursor::default())).cursor;
    let waiting = [w.record(60), w.record(60)];
    let p = w.page(cursor);
    assert_eq!((ids(p.entries())[..2].to_vec(), p.entries().count()), (waiting.to_vec(), N));
}

#[test]
fn a_dead_record_the_ring_drops_is_let_go() {
    let (w, _) = Watch::with(3, 8);
    w.harm(|card| card.spoil(commit(8, 2)));
    let kept = last(&all(&w, Cursor::default())).cursor;
    for _ in 0..12 {
        w.record_and_archive();
    }
    let pages = all(&w, kept);
    let given = entries(&pages);
    assert!(!given.iter().any(|e| matches!(e, Entry::Dead(..) | Entry::Unread(_))), "{given:?}");
    let later = entries(&all(&w, last(&pages).cursor));
    assert!(later.iter().all(|e| matches!(e, Entry::Stored(_))), "{later:?}");
}

#[test]
fn a_record_being_written_is_not_passed() {
    let (w, _) = Watch::with(1, 16);
    let raw = [1; 16];
    let bytes = [&[5u8; 700][..], &raw].concat();
    let header = Header {
        nonce: Nonce::new(77).unwrap(),
        start_utc: 1_799_000_000,
        zone_quarters: None,
        sport: 10,
        sub_sport: 0,
        channels: Channels::from_bits(0),
    };
    let raw = Raw { len: 16, crc: crc32(&raw) };
    let new = New { header, facts: Facts::default(), fit_len: 700, raw };
    let mut unit = [Sector::ZERO; 8];
    let draft = block_on(async {
        let mut a = w.archive.hold().await.unwrap();
        let turn = a.turns().turn().await;
        a.draft(turn, &mut unit, new).await.unwrap()
    });
    let p = w.page(Cursor::default());
    assert_eq!((p.entries().count(), p.more), (1, false));
    block_on(async {
        let mut a = w.archive.hold().await.unwrap();
        common::finish(&mut a, draft, &bytes).await.unwrap();
    });
    assert_eq!(ids(w.page(p.cursor).entries()), [header.id()]);
}

#[test]
fn the_log_may_drop_the_workout_a_page_ended_at() {
    let w = Watch::new(2, common::shape(16, 300));
    let first: Vec<_> = (0..9).map(|_| w.record(300)).collect();
    let p = w.page(Cursor::default());
    assert_eq!((ids(p.entries()), p.more), (first[..N].to_vec(), true));
    while w.stored().iter().any(|s| s.header.id() == first[N - 1]) {
        w.record(2000);
    }
    let left: Vec<_> = w.stored().iter().map(|s| s.header.id()).collect();
    assert_eq!(ids(entries(&all(&w, p.cursor)).iter()), left);
}

/// No request looks at more than a bounded number, however few of them are to be listed.
#[test]
fn a_page_may_be_empty_and_not_the_last() {
    let (w, ids_) = Watch::with(45, 64);
    w.harm(|card| {
        for seq in 1..=44 {
            card.plant(commit(64, seq), &[Sector::ZERO]).unwrap();
        }
    });
    let p = w.page(Cursor::default());
    assert_eq!((p.entries().count(), p.more), (0, true));
    let p = w.page(p.cursor);
    assert_eq!((ids(p.entries()), p.more), (vec![ids_[44]], false));
}

fn newest_of<const M: usize>(w: &Watch) -> Newest<M> {
    block_on(newest(&w.log, &w.archive)).unwrap()
}

#[test]
fn the_newest_of_both_stores_are_in_the_order_they_began() {
    let (w, archived) = Watch::with(6, 16);
    let waiting = [w.record(60), w.record(60)];
    // Archived though it is the last of the three, as when one before it is not kept.
    let late = w.record(60);
    let s = w.stored()[8];
    for n in [6, 7] {
        let s = w.stored()[n];
        w.log.0.borrow_mut().mark(&s, Mark::GivenUp).unwrap();
    }
    assert!(w.archive_one(true));
    assert_eq!(s.header.id(), late);

    let p = newest_of::<5>(&w);
    let want = [&archived[4..], &waiting, &[late]].concat();
    assert_eq!((ids(p.entries()), p.stored, p.archive), (want, 2, Status::Ready));
    let whole = [&archived[..], &waiting, &[late]].concat();
    assert_eq!(ids(newest_of::<16>(&w).entries()), whole);

    w.harm(|card| kill_whole(card, 16, 3));
    let p = newest_of::<16>(&w);
    assert_eq!((ids(p.entries()), p.unread), (whole.clone(), 0));
    w.away();
    let p = newest_of::<16>(&w);
    assert_eq!((ids(p.entries()), p.stored, p.archive), (whole, 9, Status::Failing));
}

/// The archive has it twice: when the first did not read, and when the log had told less of it.
#[test]
fn the_newer_record_of_a_workout_is_the_newest_lists() {
    let (w, ids_) = Watch::with(20, 64);
    for times in [u32::MAX, 0] {
        w.harm(|card| card.sicken(commit(64, 19), times, Sick::Errors));
        if times > 0 {
            assert_eq!(w.keep(&w.stored()[18]).unwrap().seq, 21);
        }
        let p = newest_of::<16>(&w);
        assert_eq!(ids(p.entries()), ids_[4..], "one place, not two");
        let mine = p.entries().find(|e| e.header().map(|h| h.id()) == Some(ids_[18]));
        assert!(matches!(mine, Some(Entry::Archived(r)) if r.seq == 21), "{mine:?}");
    }
}

#[test]
fn one_the_log_has_is_not_hidden_by_a_record_that_does_not_read() {
    let (w, _) = Watch::with(2, 32);
    let id = w.record(60);
    w.keep(&w.stored()[2]).unwrap();
    w.harm(|card| card.kill(commit(32, 3)));
    let p = newest_of::<16>(&w);
    let mine = p.entries().find(|e| e.header().map(|h| h.id()) == Some(id));
    assert!(matches!(mine, Some(Entry::Stored(_))), "{mine:?}");
}

#[test]
fn a_number_given_up_is_not_that_of_a_workout_a_later_list_passes() {
    let (w, _) = Watch::with(6, 32);
    let cursor = last(&all(&w, Cursor::default())).cursor;
    w.harm(|card| (5..=6).for_each(|seq| kill_whole(card, 32, seq)));
    if let Some(Card::Mounted(a)) = &mut *w.archive.0.borrow_mut() {
        assert_eq!(common::give_up(a), Ok(2));
    }
    let new = w.record(60);
    let s = w.stored()[6];
    let kept = w.keep(&s).unwrap();
    w.log.0.borrow_mut().mark(&s, Mark::Kept(kept)).unwrap();
    assert!(ids(entries(&all(&w, cursor)).iter()).contains(&new));
}

/// Workouts 4 to 6 are archived and their marks do not say so: `told` is what theirs say.
fn once(w: &Watch, whole: &[WorkoutId], told: &str) {
    let p = newest_of::<5>(w);
    assert_eq!(ids(p.entries()), whole[2..], "the newest five, not five less those in both");
    assert!(p.entries().all(|e| matches!(e, Entry::Archived(_))), "{p:?}");

    let standing = block_on(w.archive.hold()).unwrap().standing().unwrap();
    let all = entries(&all(w, Cursor::default()));
    let stored = all.iter().filter_map(|e| match e {
        Entry::Stored(s) => Some((s.header.id(), s.marks.told(standing).to_string())),
        _ => None,
    });
    let want: Vec<_> = whole[4..].iter().map(|&id| (id, told.to_owned())).collect();
    assert_eq!(stored.collect::<Vec<_>>(), want);
    let archived: Vec<_> = all.iter().filter(|e| matches!(e, Entry::Archived(_))).collect();
    assert_eq!(ids(archived.into_iter()), whole);
}

#[test]
fn one_archived_with_no_mark_left_to_say_so_is_listed_once() {
    let (w, mut whole) = Watch::with(4, 32);
    whole.extend((0..3).map(|_| w.record(60)));
    for s in &w.stored()[4..] {
        let mut log = w.log.0.borrow_mut();
        let kept =
            |seq| Mark::Kept(wrist_workout::Kept { area: wrist_workout::marks::Area([9; 8]), seq });
        let marked = (1..100).map(|seq| log.mark(s, kept(seq))).find(Result::is_err);
        assert!(matches!(marked, Some(Err(wrist_workout::Error::MarksSpent))));
    }
    for s in &w.stored()[4..] {
        w.keep(s).unwrap();
    }
    once(&w, &whole, "not known to be archived, its marks spent");
}

#[test]
fn one_archived_and_cut_off_before_its_mark_is_listed_once() {
    let (w, mut whole) = Watch::with(4, 32);
    for _ in 0..3 {
        whole.push(w.record(60));
    }
    for s in &w.stored()[4..] {
        w.keep(s).unwrap();
    }
    w.reset();
    once(&w, &whole, "not marked archived");
}

/// A cut left the next one's header torn, and it read whole later.
#[test]
fn one_archived_with_another_header_where_its_marks_go_is_listed_once() {
    for n in 1..=MARKS {
        let (w, mut whole) = Watch::with(6, 32);
        whole.push(w.start());
        w.reset();
        let s = w.stored()[6];
        let next = Header { nonce: Nonce::new(7).unwrap(), ..s.header };
        let mut log = w.log.0.borrow_mut();
        *log.flash().raw(s.at.page, s.at.quad + n).unwrap() =
            format::Entry::Activity(next).encode();
        drop(log);
        w.reset();
        assert_eq!(w.stored()[6].header, s.header);
        w.keep(&w.stored()[6]).unwrap();
        let standing = block_on(w.archive.hold()).unwrap().standing().unwrap();
        let told = w.stored()[6].marks.told(standing).to_string();
        assert_eq!(told, "not known to be archived, its marks spent", "{n}");
        let p = newest_of::<5>(&w);
        let mine = p.entries().filter(|e| e.header() == Some(s.header));
        assert!(matches!(mine.collect::<Vec<_>>()[..], [Entry::Archived(_)]), "{n}: {p:?}");
    }
}

/// The log lets go of it before its page is erased, and refuses its mark.
#[test]
fn one_archived_whose_page_goes_before_its_mark_is_listed_once() {
    let (w, first) = Watch::with_a_page_not_erased();
    for _ in 0..2 {
        assert!(!w.stored().iter().any(|now| now.header == first.header));
        assert_eq!(
            w.log.0.borrow_mut().mark(&first, Mark::Saved),
            Err(wrist_workout::Error::NoSuchActivity)
        );
        let all = entries(&all(&w, Cursor::default()));
        let mine: Vec<_> = all.iter().filter(|e| e.header() == Some(first.header)).collect();
        assert!(matches!(mine[..], [Entry::Archived(_)]), "{mine:?}");
        w.reset();
    }
}

fn interrupted(w: &Watch, from: Cursor, polls: usize, then: impl FnOnce()) -> Page {
    after(polls, page(&w.log, &w.archive, from), then).unwrap()
}

fn newest_after<const M: usize>(w: &Watch, polls: usize, then: impl FnOnce()) -> Newest<M> {
    after(polls, newest(&w.log, &w.archive), then).unwrap()
}

/// What `f` gives, with `then` once it has been polled `polls` times, if it takes as many.
fn after<T>(polls: usize, f: impl Future<Output = T>, then: impl FnOnce()) -> T {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..polls {
        if let Poll::Ready(p) = f.as_mut().poll(&mut cx) {
            return p;
        }
    }
    then();
    block_on(f)
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Record(u32),
    Archive(bool),
    Claim,
    Reset,
    Away,
    /// The card, under the archive mounted on it.
    Vanish,
    Back,
    /// A record's commit does not read, for so many reads or for good.
    Sicken(u8, u8),
    Kill(u8),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        5 => (1u32..2000).prop_map(Op::Record),
        7 => any::<bool>().prop_map(Op::Archive),
        1 => Just(Op::Claim),
        1 => Just(Op::Reset),
        1 => Just(Op::Away),
        1 => Just(Op::Vanish),
        3 => Just(Op::Back),
        2 => (any::<u8>(), 1u8..60).prop_map(|(n, times)| Op::Sicken(n, times)),
        1 => any::<u8>().prop_map(Op::Kill),
    ]
}

fn run(w: &Watch, op: Op, slots: u32) {
    let at = |n: u8| commit(slots, u32::from(n));
    match op {
        Op::Record(seconds) => drop(w.record(seconds)),
        Op::Archive(tell) => drop(w.archive_one(tell)),
        Op::Claim if !w.is_away() => w.claim(),
        Op::Reset => w.reset(),
        Op::Away => w.away(),
        Op::Vanish => w.vanish(),
        Op::Back => w.back(),
        Op::Sicken(n, times) if !w.is_away() => {
            w.harm(|card| card.sicken(at(n), times.into(), Sick::Errors));
        }
        Op::Kill(n) if !w.is_away() => drop(w.harm(|card| card.kill(at(n)))),
        Op::Claim | Op::Sicken(..) | Op::Kill(_) => {}
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, ..ProptestConfig::default() })]

    /// Whatever goes on at any wait of any page, in a ring with room for all of it: the log's own
    /// is far smaller than the archive's.
    #[test]
    fn a_list_names_all_that_stayed(
        before in prop::collection::vec(op(), 1..40),
        during in prop::collection::vec((0usize..12, op()), 0..12),
        slots in 53u32..64,
    ) {
        let w = Watch::new(3, common::shape(slots, 1200));
        for op in before {
            run(&w, op, slots);
        }
        w.back();
        let names = w.names();
        let logs = || w.stored().iter().map(|s| s.header.id()).collect::<Vec<_>>();
        let had = logs();
        let (mut at, mut seen, mut during) = (Cursor::default(), HashSet::new(), during.into_iter());
        let mut failed = false;
        for n in 0.. {
            prop_assert!(n < 1000, "a list without an end");
            let p = match during.next() {
                Some((polls, op)) => interrupted(&w, at, polls, || run(&w, op, slots)),
                None => w.page(at),
            };
            seen.extend(ids(p.entries()));
            failed |= p.archive != Status::Ready;
            at = p.cursor;
            if !p.more {
                break;
            }
        }
        w.back();
        let still = if failed { logs() } else { w.names() };
        for id in names.iter().filter(|id| !failed || had.contains(id)) {
            prop_assert!(seen.contains(id) || !still.contains(id), "{id:?} is left out");
        }
    }

    /// Each list starting at the last one's end: none the archive keeps is passed over for good.
    #[test]
    fn lists_that_go_on_from_the_last_give_every_record(
        ops in prop::collection::vec((op(), prop::option::of(0usize..12)), 1..60),
        slots in 6u32..14,
    ) {
        let w = Watch::new(3, common::shape(slots, 60));
        let (mut at, mut given) = (Cursor::default(), HashSet::new());
        let mut take = |p: Page| {
            for e in p.entries() {
                if let Entry::Archived(r) = e {
                    given.insert((r.header().id(), r.seq, r.crc));
                }
            }
            (p.cursor, p.more)
        };
        for (op, listing) in ops {
            match listing {
                Some(polls) => (at, _) = take(interrupted(&w, at, polls, || run(&w, op, slots))),
                None => run(&w, op, slots),
            }
        }
        w.back();
        w.harm(|card| (0..slots).for_each(|n| card.sicken(commit(slots, n), 0, Sick::Errors)));
        // It ends the list it was in, and then makes one more.
        for _ in 0..2 {
            for n in 0.. {
                prop_assert!(n < 1000, "a list without an end");
                let more;
                (at, more) = take(w.page(at));
                if !more {
                    break;
                }
            }
        }
        for r in w.archived().values() {
            prop_assert!(given.contains(&(r.header().id(), r.seq, r.crc)), "record {}", r.seq);
        }
    }
}
