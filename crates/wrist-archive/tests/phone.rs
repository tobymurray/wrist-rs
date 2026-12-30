//! The workouts as a phone sees them through the sync service.

#![allow(clippy::cast_possible_truncation)]

mod common;
mod watch;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::future::{pending, poll_fn, Future};
use std::ops::DerefMut;
use std::pin::pin;
use std::task::Poll;

use common::Workout as _;
use embassy_futures::block_on;
use embassy_futures::select::{select, Either};
use proptest::prelude::*;
use watch::{over, Card, Watch};
use wrist_archive::fake::{FakeCard, Sick};
use wrist_archive::phone::{list, Phones};
use wrist_archive::{Cursor, Record, Sector, Shared as _, PAGE};
use wrist_flash::plan::crc32;
use wrist_sync_proto::{
    AckFile, Archive, ErrorCode, FileInfo, FileKind, FileList, FileState, ListFiles, ReadFile,
};
use wrist_workout::Mark;

const SLOTS: u32 = 16;

/// How many polls a request has to look at a record. One that does not read takes more where a read
/// that fails takes `SLOW`.
const LATE: usize = 30;
const SLOW: u32 = 20;

fn ask(w: &Watch, cursor: &[u8]) -> FileList {
    let r = ListFiles { cursor: cursor.iter().copied().collect() };
    let polls = Cell::new(0);
    block_on(list(&w.log, &w.archive, &r, over(LATE, &polls))).unwrap()
}

/// Every page from `cursor` on, and where they end.
fn all(w: &Watch, cursor: &[u8]) -> (Vec<FileInfo>, FileList) {
    let mut page = ask(w, cursor);
    let mut files = page.files.to_vec();
    for _ in 0..1000 {
        if !page.more {
            return (files, page);
        }
        page = ask(w, &page.cursor);
        files.extend(page.files.iter().copied());
    }
    panic!("a list without an end");
}

fn files(w: &Watch) -> Vec<FileInfo> {
    all(w, &[]).0
}

fn id(r: &Record) -> u64 {
    r.header().id().to_u64()
}

/// A phone with a session of its own.
struct Client {
    who: usize,
    now: u64,
}

impl Client {
    fn read(
        &self,
        p: &mut Phones<2>,
        w: &Watch,
        f: &FileInfo,
        offset: u32,
    ) -> Result<Vec<u8>, ErrorCode> {
        let r = ReadFile { id: f.id, record: f.record, offset };
        let polls = Cell::new(0);
        block_on(p.read(&w.archive, self.who, &r, self.now, over(LATE, &polls))).map(|c| {
            assert!(c.end().is_none());
            c.data.to_vec()
        })
    }

    fn fetch(&self, p: &mut Phones<2>, w: &Watch, f: &FileInfo) -> Result<Vec<u8>, ErrorCode> {
        let mut bytes = Vec::new();
        loop {
            let chunk = self.read(p, w, f, bytes.len() as u32)?;
            if chunk.is_empty() {
                assert_eq!((bytes.len() as u32, crc32(&bytes)), (f.size, f.crc32));
                return Ok(bytes);
            }
            bytes.extend(chunk);
        }
    }

    fn ack(&self, p: &mut Phones<2>, w: &Watch, f: &FileInfo) -> Result<(), ErrorCode> {
        self.ack_by(p, w, f, LATE, usize::MAX).unwrap()
    }

    /// With so many polls to find the record, and to answer.
    fn ack_by(
        &self,
        p: &mut Phones<2>,
        w: &Watch,
        f: &FileInfo,
        late: usize,
        limit: usize,
    ) -> Option<Result<(), ErrorCode>> {
        let (one, two) = (Cell::new(0), Cell::new(0));
        let (late, limit) = (over(late, &one), over(limit, &two));
        let r = ack_of(f);
        let acked = p.ack(&w.archive, self.who, &r, late, limit, pending());
        block_on(acked).map(|acked| acked.map(drop))
    }
}

const FIRST: Client = Client { who: 0, now: 0 };
const SECOND: Client = Client { who: 1, now: 0 };

fn ack_of(f: &FileInfo) -> AckFile {
    AckFile { id: f.id, record: f.record, size: f.size, crc32: f.crc32 }
}

/// A watch with workouts of `seconds` archived.
fn with(seconds: &[u32]) -> Watch {
    let w = Watch::new(8, common::shape(SLOTS, 600));
    for &s in seconds {
        w.record(s);
        assert!(w.archive_one(true));
    }
    w
}

/// Where the first record's data starts.
fn data() -> u32 {
    common::data(SLOTS)
}

fn commit(seq: u32) -> u32 {
    2048 + 4 * (seq % SLOTS) + 1
}

#[test]
fn a_file_is_listed_in_each_state() {
    let w = with(&[60, 60]);
    let waits = w.record(60);
    let given_up = w.record(60);
    let s = w.stored()[3];
    w.log.0.borrow_mut().mark(&s, Mark::GivenUp).unwrap();
    w.start();
    w.harm(|card| card.kill(commit(1)));

    let (first, second) = (w.stored()[0].header, w.archived()[&2]);
    let named = |id: wrist_workout::WorkoutId, state| FileInfo {
        id: id.to_u64(),
        kind: FileKind::Activity,
        state,
        start: id.start_utc,
        sport: 10,
        sub_sport: 26,
        ..FileInfo::default()
    };
    let ready = FileInfo {
        size: second.len,
        crc32: second.crc,
        record: 2,
        ..named(second.header().id(), FileState::Ready)
    };
    let (listed, end) = all(&w, &[]);
    let want = [
        named(waits, FileState::NotYet),
        named(given_up, FileState::Failed),
        named(first.id(), FileState::Failed),
        ready,
    ];
    assert_eq!(listed, want, "and none for the one being recorded");
    assert_eq!((end.archive, end.unread), (Archive::Ready, 0));
}

#[test]
fn a_record_that_does_not_say_whose_it_is_has_its_name_from_the_log_or_is_counted() {
    let w = Watch::new(2, common::shape(SLOTS, 600));
    let id = w.record_and_archive().to_u64();
    let f = files(&w)[0];
    w.record_and_archive();
    w.harm(|card| {
        for at in common::intents(SLOTS, 1).into_iter().chain([commit(1)]) {
            card.kill(at);
        }
    });
    let given = |page: &FileList| {
        let state = page.files.iter().find(|f| f.id == id).map(|f| f.state);
        (state, page.unread)
    };
    assert_eq!(given(&ask(&w, &[])), (Some(FileState::Failed), 0));
    let mut p = Phones::new();
    assert_eq!(FIRST.read(&mut p, &w, &f, 0), Err(ErrorCode::Damaged));
    assert_eq!(FIRST.ack(&mut p, &w, &f), Err(ErrorCode::Damaged));
    while w.stored().iter().any(|s| s.header.id().to_u64() == id) {
        w.record(2000);
    }
    let (listed, end) = all(&w, &[]);
    assert!(listed.iter().all(|f| f.id != id));
    assert_eq!(end.unread, 1);
}

#[test]
fn a_list_goes_on_from_its_cursor() {
    let w = with(&[60; 12]);
    let (listed, end) = all(&w, &[]);
    let records: Vec<_> = listed.iter().map(|f| f.record).collect();
    assert_eq!(records, (1..=12).collect::<Vec<_>>());
    assert_eq!(ask(&w, &[]).files.len(), PAGE);
    assert_eq!(ask(&w, &end.cursor).files.len(), 0, "fetched or not");
    w.record_and_archive();
    assert_eq!(all(&w, &end.cursor).0[0].record, 13);
    let garbled: Vec<_> = end.cursor.iter().map(|b| b ^ 0x55).collect();
    for unknown in [&end.cursor[1..], &garbled, &[0; 40]] {
        assert_eq!(all(&w, unknown).0.len(), 13, "{unknown:?}");
    }
}

/// Another has the archive after `from` holds of it.
struct Contended<'a> {
    of: &'a watch::Kept,
    holds: Cell<u32>,
    from: u32,
}

impl wrist_archive::Shared for Contended<'_> {
    type Card = FakeCard;

    async fn hold(
        &self,
    ) -> Result<
        impl DerefMut<Target = wrist_archive::Archive<FakeCard>>,
        wrist_archive::ErrorOf<Self>,
    > {
        self.holds.set(self.holds.get() + 1);
        if self.holds.get() > self.from {
            pending::<()>().await;
        }
        self.of.hold().await
    }

    fn turns(&self) -> &'static wrist_archive::Turns {
        common::turns()
    }
}

#[test]
fn a_page_that_is_not_the_last_goes_on() {
    let w = with(&[60; 12]);
    let cursor = ask(&w, &[]).cursor;
    let (mut failing, mut ready) = (0, 0);
    for from in 0..12 {
        let archive = Contended { of: &w.archive, holds: Cell::new(0), from };
        let r = ListFiles { cursor: cursor.clone() };
        let polls = Cell::new(0);
        let page = block_on(list(&w.log, &archive, &r, over(3, &polls))).unwrap();
        assert!(!page.more || page.cursor != cursor, "{from}");
        failing += usize::from(page.archive == Archive::Failing);
        // Those it has looked at are given, and the next goes on from there.
        let read = page.files.iter().all(|f| f.state == FileState::Ready);
        let some = (1..PAGE).contains(&page.files.len());
        ready += usize::from(page.archive == Archive::Ready && page.more && some && read);
    }
    assert!(failing > 0 && ready > 0, "{failing} {ready}");
}

/// A log's place has no workout to look for again, and `stop` is a search's.
#[test]
fn only_what_a_list_gives_is_a_cursor() {
    let bytes = |place, after: u64, stop: u8| {
        let mut bytes = [0; Cursor::LEN];
        bytes[0] = place;
        bytes[1..9].copy_from_slice(&after.to_le_bytes());
        bytes[33] = stop;
        bytes
    };
    let good = [
        (0, 0, 0),
        (1, 7, 0),
        (2, 0, 0),
        (3, 0, 0),
        (3, 0, 9),
        (4, 0, 9),
        (5, 7, 9),
        (6, 0, 0),
        (7, 7, 0),
    ];
    let bad = [
        (0, 7, 0),
        (0, 0, 9),
        (1, 0, 0),
        (1, 7, 9),
        (2, 7, 0),
        (2, 0, 9),
        (3, 7, 0),
        (4, 7, 0),
        (5, 0, 0),
        (6, 7, 0),
        (7, 0, 0),
        (8, 0, 0),
    ];
    for (place, after, stop) in good {
        let bytes = bytes(place, after, stop);
        assert_eq!(Cursor::from_bytes(&bytes).unwrap().to_bytes(), bytes);
        assert_eq!(Cursor::from_bytes(&bytes[..36]), None);
        assert_eq!(Cursor::from_bytes(&[&bytes[..], &[0]].concat()), None);
    }
    for (place, after, stop) in bad {
        assert_eq!(Cursor::from_bytes(&bytes(place, after, stop)), None, "{place} {after} {stop}");
    }
}

#[test]
fn with_no_archive_that_reads_the_logs_workouts_are_listed_on_demand() {
    let w = with(&[60, 60]);
    let waits = w.record(60);
    let given_up = w.record(60);
    let stored = w.stored();
    w.log.0.borrow_mut().mark(&stored[1], Mark::Saved).unwrap();
    w.log.0.borrow_mut().mark(&stored[3], Mark::GivenUp).unwrap();
    w.start();
    let states = |files: &[FileInfo]| -> HashSet<_> {
        assert!(files.iter().all(|f| (f.size, f.crc32, f.record) == (0, 0, 0)));
        files.iter().map(|f| (f.id, f.state, f.synced)).collect()
    };
    let want: HashSet<_> = [
        (stored[0].header.id(), FileState::OnDemand, false),
        (stored[1].header.id(), FileState::OnDemand, true),
        (waits, FileState::OnDemand, false),
        (given_up, FileState::Failed, false),
    ]
    .map(|(id, state, synced)| (id.to_u64(), state, synced))
    .into();
    w.vanish();
    for _ in 0..2 {
        let (listed, end) = all(&w, &[]);
        assert_eq!(states(&listed), want);
        assert_eq!((end.archive, end.unread), (Archive::Failing, 0));
        w.away();
    }

    let Some(Card::Away(card)) = w.archive.0.take() else { panic!() };
    *w.archive.0.borrow_mut() = Some(Card::Unclaimed(card));
    let page = ask(&w, &[]);
    assert_eq!((page.archive, states(&page.files)), (Archive::Unclaimed, want));
}

#[test]
fn a_file_reads_in_chunks_to_an_empty_one() {
    let w = with(&[4000, 60]);
    let mut p = Phones::new();
    let listed = files(&w);
    assert!(listed[0].size > 3 * 4096, "{}", listed[0].size);
    let whole = FIRST.fetch(&mut p, &w, &listed[0]).unwrap();
    assert_eq!(FIRST.read(&mut p, &w, &listed[0], 1000).unwrap(), whole[1000..1448]);
    assert_eq!(FIRST.read(&mut p, &w, &listed[0], listed[0].size + 1), Err(ErrorCode::Malformed));
    FIRST.fetch(&mut p, &w, &listed[1]).unwrap();
}

/// The first superblock is what it reads to ask, and does not read here.
#[test]
fn a_card_is_not_asked_whether_it_answers_for_each_chunk() {
    let w = with(&[4000]);
    let f = files(&w)[0];
    let mut p = Phones::<2>::new();
    FIRST.read(&mut p, &w, &f, 0).unwrap();
    w.on_card(|card| {
        card.kill(0);
        card.fails_after = SLOW;
    });
    let polls = Cell::new(0);
    let r = ReadFile { id: f.id, record: f.record, offset: 448 };
    block_on(p.read(&w.archive, 0, &r, 0, over(LATE, &polls))).unwrap();
    assert_eq!(polls.get(), 0);
}

#[test]
fn a_file_is_the_workout_and_the_record_both() {
    let w = with(&[60, 60]);
    let mut p = Phones::new();
    let [a, b] = &files(&w)[..] else { panic!() };
    let none = [
        FileInfo { record: 2, ..*a },
        FileInfo { record: 0, ..*a },
        FileInfo { record: 3, ..*a },
        FileInfo { id: b.id, ..*a },
        FileInfo { id: 0, ..*a },
    ];
    for kept in [false, true] {
        for f in &none {
            assert_eq!(FIRST.read(&mut p, &w, f, 0), Err(ErrorCode::NotFound), "{f:?}");
            assert_eq!(FIRST.ack(&mut p, &w, f), Err(ErrorCode::NotFound), "{f:?}");
        }
        assert_eq!(p.oldest().is_some(), kept);
        FIRST.fetch(&mut p, &w, a).unwrap();
    }
}

#[test]
fn a_record_that_does_not_read_is_still_known_by_its_name() {
    let w = with(&[60, 60]);
    let [first, second] = files(&w)[..] else { panic!() };
    w.harm(|card| card.kill(commit(1)));
    let mut p = Phones::new();
    for (id, why) in [(first.id, ErrorCode::Damaged), (second.id, ErrorCode::NotFound)] {
        let f = FileInfo { id, ..first };
        assert_eq!(FIRST.read(&mut p, &w, &f, 0), Err(why));
        assert_eq!(FIRST.ack(&mut p, &w, &f), Err(why));
    }
}

/// It is not the file that is at fault.
#[test]
fn a_card_that_goes_at_any_moment_of_a_read_or_an_acknowledgement_is_busy() {
    let gone = |after, ask: &dyn Fn(&Watch, &mut Phones<2>, &FileInfo) -> Result<(), ErrorCode>| {
        let w = with(&[1500]);
        let f = files(&w)[0];
        w.on_card(|card| card.vanish_after(after, 1000));
        let mut p = Phones::new();
        let first = ask(&w, &mut p, &f);
        w.on_card(|card| card.vanish(0));
        assert_eq!(ask(&w, &mut p, &f), Ok(()), "{after}");
        first
    };
    let read = |w: &Watch, p: &mut Phones<2>, f: &FileInfo| FIRST.read(p, w, f, 0).map(drop);
    let ack = |w: &Watch, p: &mut Phones<2>, f: &FileInfo| FIRST.ack(p, w, f);
    for (ask, least) in [(&read as &dyn Fn(&_, &mut _, &_) -> _, 3), (&ack, 1)] {
        let busy = (0..1000).take_while(|&n| match gone(n, ask) {
            Ok(()) => false,
            Err(e) => {
                assert_eq!(e, ErrorCode::Busy, "{n}");
                true
            }
        });
        let busy = busy.count();
        assert!((least..1000).contains(&busy), "{busy}");
    }
}

#[test]
fn a_claim_in_the_middle_of_a_read_ends_it() {
    // In the middle of the check, and after it.
    for seconds in [4000, 60] {
        let w = with(&[seconds]);
        let f = files(&w)[0];
        let mut p = Phones::<2>::new();
        let r = ReadFile { id: f.id, record: f.record, offset: 0 };
        let mut claimed = false;
        let claim = poll_fn(|_| {
            if !std::mem::replace(&mut claimed, true) {
                w.claim();
            }
            Poll::Pending
        });
        let read = block_on(within(claim, p.read(&w.archive, 0, &r, 0, pending())));
        assert_eq!(read.map(drop), Err(ErrorCode::NotFound), "{seconds}");
        assert_eq!(p.oldest(), None);
    }
}

#[test]
fn a_file_is_looked_at_whole_before_its_first_byte_is_given() {
    let w = with(&[4000]);
    let f = &files(&w)[0];
    let last = data() + (f.size - 1) / 512;
    let harms: [&dyn Fn(&mut FakeCard); 3] =
        [&|card| card.kill(last), &|card| card.plant(last, &[Sector::ZERO]).unwrap(), &|card| {
            card.kill(commit(1));
        }];
    for (n, harm) in harms.iter().enumerate() {
        let good = w.harm(harm);
        let mut p = Phones::new();
        assert_eq!(FIRST.read(&mut p, &w, f, 0), Err(ErrorCode::Damaged), "{n}");
        assert_eq!(p.oldest(), None, "{n}: not kept");
        w.put_card(good);
        FIRST.fetch(&mut p, &w, f).unwrap();
    }
}

#[test]
fn a_file_that_stops_reading_part_way_is_damaged() {
    let w = with(&[4000]);
    let f = &files(&w)[0];
    let mut p = Phones::new();
    FIRST.read(&mut p, &w, f, 0).unwrap();
    w.harm(|card| card.kill(data() + 1));
    assert_eq!(FIRST.read(&mut p, &w, f, 448), Err(ErrorCode::Damaged));
    assert_eq!(p.oldest(), None);
}

#[test]
fn a_card_that_does_not_answer_is_busy() {
    let w = with(&[4000]);
    let f = &files(&w)[0];
    let mut p = Phones::new();
    FIRST.read(&mut p, &w, f, 0).unwrap();
    w.away();
    assert_eq!(FIRST.read(&mut p, &w, f, 448), Err(ErrorCode::Busy));
    assert_eq!(FIRST.ack(&mut p, &w, f), Err(ErrorCode::Busy));
    let Some(Card::Away(card)) = w.archive.0.take() else { panic!() };
    *w.archive.0.borrow_mut() = Some(Card::Unclaimed(card.clone()));
    assert_eq!(FIRST.read(&mut p, &w, f, 448), Err(ErrorCode::Busy), "it may be there yet");
    w.put_card(card);
    FIRST.fetch(&mut p, &w, f).unwrap();
}

#[test]
fn only_the_same_bytes_are_acknowledged() {
    let w = with(&[60]);
    let f = &files(&w)[0];
    let mut p = Phones::new();
    FIRST.read(&mut p, &w, f, 0).unwrap();
    for other in [FileInfo { size: f.size - 1, ..*f }, FileInfo { crc32: !f.crc32, ..*f }] {
        assert_eq!(FIRST.ack(&mut p, &w, &other), Err(ErrorCode::Differs));
    }
    assert!(!files(&w)[0].synced && p.oldest().is_some());
    for _ in 0..2 {
        assert_eq!(FIRST.ack(&mut p, &w, f), Ok(()));
        assert_eq!((files(&w)[0].synced, p.oldest()), (true, None));
    }
    w.harm(|card| card.kill(commit(1)));
    assert_eq!(FIRST.ack(&mut p, &w, f), Err(ErrorCode::Damaged));
}

/// The archive has it, whatever became of it in the log.
#[test]
fn one_the_log_let_go_of_is_read_and_acknowledged() {
    let (w, s) = Watch::with_a_page_not_erased();
    let mut p = Phones::new();
    for _ in 0..2 {
        let mine: Vec<_> =
            files(&w).into_iter().filter(|f| f.id == s.header.id().to_u64()).collect();
        let [f] = &mine[..] else { panic!("{mine:?}") };
        assert_eq!((f.state, f.record), (FileState::Ready, 1));
        FIRST.fetch(&mut p, &w, f).unwrap();
        FIRST.ack(&mut p, &w, f).unwrap();
        assert!(w.archived()[&1].exported);
        w.reset();
    }
}

/// The log cannot say it is archived, and lists it as well.
#[test]
fn one_with_no_place_left_for_a_mark_is_ready_last() {
    let w = with(&[60]);
    w.record(60);
    let s = w.stored()[1];
    let kept =
        |seq| Mark::Kept(wrist_workout::Kept { area: wrist_workout::marks::Area([9; 8]), seq });
    assert!((1..100).any(|seq| w.log.0.borrow_mut().mark(&s, kept(seq)).is_err()));
    assert!(w.archive_one(true));
    let mut p = Phones::new();
    for synced in [false, true] {
        let (mut mine, end) = all(&w, &[]);
        mine.retain(|f| f.id == s.header.id().to_u64());
        let later: Vec<_> = all(&w, &end.cursor).0.iter().map(|f| (f.id, f.state)).collect();
        assert_eq!(later, [(mine[0].id, FileState::NotYet)], "beside the one that is ready");
        let states: Vec<_> = mine.iter().map(|f| (f.state, f.synced)).collect();
        assert_eq!(states, [(FileState::NotYet, false), (FileState::Ready, synced)]);
        FIRST.fetch(&mut p, &w, &mine[1]).unwrap();
        FIRST.ack(&mut p, &w, &mine[1]).unwrap();
    }
}

/// Archives workouts until a reader keeps the archive from it; how many went in.
fn fill(w: &Watch) -> usize {
    (0..60)
        .take_while(|_| {
            w.record(60);
            w.archive_one(true)
        })
        .count()
}

#[test]
fn a_file_is_kept_while_it_is_read_and_no_longer() {
    let w = with(&[60, 60, 60]);
    let [a, b, _] = &files(&w)[..] else { panic!() };
    let mut p = Phones::new();
    let at = |who, now| Client { who, now };
    at(0, 20).read(&mut p, &w, b, 0).unwrap();
    at(1, 10).read(&mut p, &w, a, 0).unwrap();
    assert!(fill(&w) < 60);
    at(1, 12).read(&mut p, &w, a, 448).unwrap();
    assert_eq!(p.oldest(), Some(12));

    p.let_go_before(13);
    assert_eq!(p.oldest(), Some(20));
    assert!(w.archive_one(true), "the first let go");
    assert_eq!(at(1, 30).read(&mut p, &w, a, 0), Err(ErrorCode::NotFound));
    assert_eq!(fill(&w), 0, "the second kept");
    at(0, 20).fetch(&mut p, &w, b).unwrap();
    at(0, 20).ack(&mut p, &w, b).unwrap();
    assert!(w.archive_one(true));
}

#[test]
fn each_session_keeps_the_last_two_it_read() {
    let w = with(&[60; 5]);
    let f = files(&w);
    let mut p = Phones::new();
    let at = |who, now| Client { who, now };
    at(1, 1).read(&mut p, &w, &f[1], 0).unwrap();
    for (now, n) in [(2, 0), (3, 1), (4, 0), (5, 2)] {
        at(0, now).read(&mut p, &w, &f[n], 0).unwrap();
    }
    assert_eq!(p.oldest(), Some(1), "the other session's stays");
    p.let_go_before(2);
    assert_eq!(p.oldest(), Some(4), "the third took the place of the one read longest ago");
    assert!(fill(&w) < 60);
    at(0, 6).read(&mut p, &w, &f[3], 0).unwrap();
    assert_eq!(p.oldest(), Some(5));
    assert!(w.archive_one(true), "the first two may go");
}

/// Both read it: neither lets go of the other's.
#[test]
fn a_session_that_acknowledges_leaves_the_others_reading() {
    let w = with(&[4000]);
    let f = &files(&w)[0];
    let mut p = Phones::new();
    FIRST.read(&mut p, &w, f, 0).unwrap();
    SECOND.read(&mut p, &w, f, 0).unwrap();
    FIRST.ack(&mut p, &w, f).unwrap();
    assert_eq!(p.oldest(), Some(0));
    assert!(fill(&w) < 60);
    SECOND.fetch(&mut p, &w, f).unwrap();
}

/// Its numbers begin again, and the log may have other workouts for them.
#[test]
fn a_record_of_the_area_before_a_claim_is_not_answered_from() {
    let w = with(&[60, 60]);
    let f = files(&w);
    let mut p = Phones::new();
    FIRST.read(&mut p, &w, &f[0], 0).unwrap();
    let s = w.stored()[0];
    w.log.0.borrow_mut().mark(&s, Mark::GivenUp).unwrap();
    w.claim();
    assert_eq!(FIRST.read(&mut p, &w, &f[0], 0), Err(ErrorCode::NotFound));
    assert_eq!(p.oldest(), None);
    assert!(w.archive_one(true));
    let now = files(&w).pop().unwrap();
    assert_eq!((now.record, now.id), (1, f[1].id));
    FIRST.fetch(&mut p, &w, &now).unwrap();
    assert_eq!(FIRST.read(&mut p, &w, &f[0], 0), Err(ErrorCode::NotFound));
}

/// What `work` comes to, or busy once `limit` is over: it is dropped where it waits.
async fn within<T>(
    limit: impl Future<Output = ()>,
    work: impl Future<Output = Result<T, ErrorCode>>,
) -> Result<T, ErrorCode> {
    match select(work, pin!(limit)).await {
        Either::First(done) => done,
        Either::Second(()) => Err(ErrorCode::Busy),
    }
}

/// Over once it was looked at `polls` times.
fn looks(polls: usize) -> impl Future<Output = ()> {
    let mut left = polls;
    poll_fn(move |_| {
        if left == 0 {
            return Poll::Ready(());
        }
        left -= 1;
        Poll::Pending
    })
}

/// Every wait of a request on a card that waits, dropped there: it is busy, and what it did does
/// no harm to the same one asked again. How many there were.
fn dropped_at_every_wait<T: PartialEq + std::fmt::Debug>(
    seconds: u32,
    ask: &impl AsyncFn(&Watch, &mut Phones<2>, &FileInfo) -> Result<T, ErrorCode>,
    then: impl Fn(&Watch, &mut Phones<2>, &FileInfo),
) -> usize {
    for polls in 0..10_000 {
        let w = with(&[seconds, 60]);
        w.harm(|card| card.waits = 1);
        let f = files(&w)[0];
        let mut p = Phones::new();
        let first = block_on(within(looks(polls), ask(&w, &mut p, &f)));
        let again = block_on(ask(&w, &mut p, &f)).unwrap();
        then(&w, &mut p, &f);
        assert_eq!(files(&w).len(), 2);
        w.record(60);
        assert!(w.archive_one(true), "after {polls}");
        match first {
            Ok(first) => {
                assert_eq!(first, again);
                return polls;
            }
            Err(e) => assert_eq!(e, ErrorCode::Busy),
        }
    }
    panic!("without end");
}

#[test]
fn a_read_dropped_at_any_wait_is_busy() {
    let waits = dropped_at_every_wait(
        1500,
        &async |w, p, f| {
            let r = ReadFile { id: f.id, record: f.record, offset: 0 };
            p.read(&w.archive, 0, &r, 0, pending()).await
        },
        |w, p, f| drop(FIRST.fetch(p, w, f).unwrap()),
    );
    assert!(waits > 8, "{waits}");
}

/// What the next test would see if the mark were dropped.
#[test]
fn a_mark_dropped_while_it_is_written_loses_its_record() {
    let mut lost = 0;
    for polls in 0..20 {
        let w = with(&[60, 60]);
        w.on_card(|card| card.waits = 1);
        let r = w.archived()[&1];
        let mark = async {
            let mut a = w.archive.hold().await.unwrap();
            a.mark_exported(&r).await.map_err(|_| ErrorCode::Damaged)
        };
        let _ = block_on(within(looks(polls), mark));
        let left: Vec<_> = w.archived().into_keys().collect();
        assert!(left == [1, 2] || left == [2], "{left:?}");
        lost += usize::from(left == [2]);
    }
    assert!(lost > 0);
}

/// The card may be cut off while it programs, with the record beside the mark.
#[test]
fn a_mark_is_written_to_its_end_whenever_the_answer_is_due() {
    let mut late = 0;
    for limit in 0..100 {
        let w = with(&[60, 60]);
        w.on_card(|card| card.waits = 1);
        let f = files(&w)[0];
        let mut p = Phones::new();
        let first = FIRST.ack_by(&mut p, &w, &f, usize::MAX, limit);
        assert!(w.archived()[&1].exported, "after {limit}");
        w.reset();
        assert_eq!(files(&w).len(), 2);
        assert_eq!(FIRST.ack(&mut p, &w, &f), Ok(()), "after {limit}");
        match first {
            Some(done) => {
                assert_eq!(done, Ok(()));
                assert!(late > 4, "{late}");
                return;
            }
            None => late += 1,
        }
    }
    panic!("without end");
}

/// Though the mark is written by the time it is seen to be late.
#[test]
fn an_acknowledgement_not_answered_in_time_has_been_told_to_be() {
    let mut late = 0;
    for limit in 0..60 {
        let w = with(&[60, 60]);
        w.on_card(|card| card.waits = 1);
        let f = files(&w)[0];
        let mut p = Phones::<2>::new();
        let (polls, told) = (Cell::new(0), Cell::new(false));
        let over_ = poll_fn(|_| {
            told.set(true);
            Poll::Pending
        });
        let acked =
            block_on(p.ack(&w.archive, 0, &ack_of(&f), pending(), over(limit, &polls), over_));
        assert_eq!(acked.is_none(), told.get(), "{limit}");
        late += usize::from(told.get());
    }
    assert!((1..60).contains(&late), "{late}");
}

#[test]
fn an_acknowledgement_whose_record_is_not_found_in_time_writes_nothing() {
    for late in 0..100 {
        let w = with(&[60, 60]);
        w.on_card(|card| card.waits = 1);
        let f = files(&w)[0];
        let mut p = Phones::new();
        let first = FIRST.ack_by(&mut p, &w, &f, late, usize::MAX).unwrap();
        assert_eq!(first.is_ok(), w.archived()[&1].exported, "after {late}");
        assert_eq!(FIRST.ack(&mut p, &w, &f), Ok(()), "after {late}");
        match first {
            Ok(()) => return,
            Err(e) => assert!(matches!(e, ErrorCode::Busy | ErrorCode::Damaged), "{e:?}"),
        }
    }
    panic!("without end");
}

/// If the write is known to have failed only after the answer, the same one asked again is told.
#[test]
fn a_mark_that_cannot_be_written_is_damaged() {
    let harms: [&dyn Fn(&mut FakeCard); 3] = [
        &|card| card.fail_call(0, vec![]),
        &|card| card.misprint = Some(0),
        // The newest: where the next goes is not known.
        &|card| {
            for at in common::intents(SLOTS, 2).into_iter().chain([commit(2)]) {
                card.kill(at);
            }
        },
    ];
    for (n, harm) in harms.into_iter().enumerate() {
        for in_time in [true, false] {
            let w = with(&[60, 60]);
            let f = files(&w)[0];
            let good = w.harm(|card| {
                card.waits = 1;
                harm(card);
            });
            let mut p = Phones::new();
            let limit = if in_time { usize::MAX } else { 1 };
            let damaged = Err(ErrorCode::Damaged);
            let first = FIRST.ack_by(&mut p, &w, &f, usize::MAX, limit);
            assert_eq!(first, in_time.then_some(damaged), "{n}");
            if !in_time {
                if n < 2 {
                    let other = files(&w)[1];
                    assert_eq!(FIRST.ack(&mut p, &w, &other), Ok(()), "{n}: another file");
                    assert_eq!(SECOND.ack(&mut p, &w, &f), Ok(()), "{n}: another session");
                }
                assert_eq!(FIRST.ack(&mut p, &w, &f), damaged, "{n}");
            }
            w.put_card(good);
            assert_eq!(FIRST.ack(&mut p, &w, &f), Ok(()), "{n}");
        }
    }
}

#[test]
fn a_record_that_takes_too_long_to_look_at_is_damaged_and_a_card_that_does_is_busy() {
    for (dead, why) in [(true, ErrorCode::Damaged), (false, ErrorCode::Busy)] {
        let w = with(&[60, 60]);
        let f = files(&w)[0];
        w.harm(|card| {
            card.fails_after = SLOW;
            card.kill(commit(1));
        });
        if !dead {
            w.vanish();
        }
        let mut p = Phones::<2>::new();
        let r = ReadFile { id: f.id, record: f.record, offset: 0 };
        let polls = Cell::new(0);
        let read = block_on(p.read(&w.archive, 0, &r, 0, over(LATE, &polls)));
        assert_eq!((read.map(drop), polls.get()), (Err(why), LATE + 1));
        assert_eq!(FIRST.ack_by(&mut p, &w, &f, LATE, 40), Some(Err(why)));
    }
}

/// However long a file, a phone that asks again and again gets it.
#[test]
fn a_check_cut_short_goes_on_where_it_was() {
    let w = with(&[20_000]);
    w.harm(|card| card.waits = 1);
    let f = files(&w)[0];
    let mut p = Phones::new();
    let r = ReadFile { id: f.id, record: f.record, offset: 0 };
    let limit = 12;
    let tries = (0..100)
        .take_while(|_| {
            block_on(within(looks(limit), p.read(&w.archive, 0, &r, 0, pending()))).is_err()
        })
        .count();
    assert!((2..100).contains(&tries), "{tries}");
    assert_eq!(SECOND.fetch(&mut p, &w, &f), FIRST.fetch(&mut p, &w, &f));
}

/// What a client keeps, by the schema's rules.
#[derive(Default)]
struct Shelf {
    cursor: Vec<u8>,
    /// The last `READY` of each file whose bytes it does not have.
    ready: HashMap<u64, FileInfo>,
    /// Any other state, for the list it came in.
    others: HashMap<u64, FileState>,
    has: HashMap<u64, u32>,
    /// To be acknowledged.
    owed: HashMap<u64, FileInfo>,
    /// Those that ended a sync and had no other answer since, the one longest ago first.
    put_off: Vec<u64>,
    /// Those the watch is always busy for, and those whose requests it never answers.
    busy: Vec<u64>,
    mute: Vec<u64>,
}

impl Shelf {
    /// `ask` for `id` until it is not busy, or `None` if that ends the sync: after 10 times in a
    /// row, or with no answer before the client began again, nor after.
    fn patiently<T>(
        &mut self,
        id: u64,
        mut ask: impl FnMut() -> Result<T, ErrorCode>,
    ) -> Option<Result<T, ErrorCode>> {
        let answer = if self.busy.contains(&id) || self.mute.contains(&id) {
            None
        } else {
            (0..10).map(|_| ask()).find(|r| !matches!(r, Err(ErrorCode::Busy)))
        };
        self.put_off.retain(|put_off| *put_off != id);
        if answer.is_none() {
            self.put_off.push(id);
        }
        answer
    }

    fn list(&mut self, w: &Watch, between: &mut impl FnMut()) {
        self.others.clear();
        for _ in 0..200 {
            between();
            let page = ask(w, &self.cursor);
            for f in &page.files {
                if f.state != FileState::Ready {
                    self.others.insert(f.id, f.state);
                } else if self.has.get(&f.id) == Some(&f.crc32) {
                    self.ready.remove(&f.id);
                    self.owed.insert(f.id, *f);
                } else {
                    self.ready.insert(f.id, *f);
                }
            }
            self.cursor = page.cursor.to_vec();
            if !page.more {
                return;
            }
        }
        panic!("a list without an end");
    }

    /// One sync: every page, then what it wants. `between` comes before each request.
    fn sync(&mut self, w: &Watch, p: &mut Phones<2>, mut between: impl FnMut()) {
        self.list(w, &mut between);
        let mut ids: Vec<_> = self.ready.keys().chain(self.owed.keys()).copied().collect();
        ids.sort_unstable();
        ids.dedup();
        ids.sort_by_key(|id| self.put_off.iter().position(|put_off| put_off == id));
        for id in ids {
            if let Some(f) = self.ready.get(&id).copied() {
                let read = self.patiently(id, || {
                    between();
                    FIRST.fetch(p, w, &f)
                });
                match read {
                    None => return,
                    Some(Ok(bytes)) => {
                        assert_eq!(crc32(&bytes), f.crc32);
                        self.has.insert(id, f.crc32);
                        self.ready.remove(&id);
                        self.owed.insert(id, f);
                    }
                    Some(Err(ErrorCode::NotFound)) => drop(self.ready.remove(&id)),
                    Some(Err(ErrorCode::Damaged)) => {}
                    Some(Err(e)) => panic!("{e:?}"),
                }
            }
            let Some(f) = self.owed.get(&id).copied() else { continue };
            let acked = self.patiently(id, || {
                between();
                FIRST.ack(p, w, &f)
            });
            match acked {
                None => return,
                Some(Ok(()) | Err(ErrorCode::NotFound | ErrorCode::Differs)) => {
                    self.owed.remove(&id);
                }
                Some(Err(ErrorCode::Damaged)) => {}
                Some(Err(e)) => panic!("{e:?}"),
            }
        }
    }
}

/// Its first record does not read, and later lists give only that one.
#[test]
fn a_file_that_failed_in_a_later_list_is_still_the_ready_one() {
    let w = with(&[60, 60, 60]);
    let s = w.stored()[1];
    let id = s.header.id().to_u64();
    w.harm(|card| card.sicken(commit(2), u32::MAX, Sick::Errors));
    let kept = w.keep(&s).unwrap();
    assert_eq!(kept.seq, 4);
    w.log.0.borrow_mut().mark(&s, Mark::Kept(kept)).unwrap();

    let (mut p, mut shelf) = (Phones::new(), Shelf::default());
    for _ in 0..2 {
        shelf.list(&w, &mut || {});
        assert_eq!(shelf.ready.get(&id).map(|f| f.record), Some(4));
        assert_eq!(shelf.others.get(&id), Some(&FileState::Failed));
    }
    let later = ask(&w, &shelf.cursor);
    assert!(later.files.iter().all(|f| f.state == FileState::Failed), "not given as ready again");
    shelf.sync(&w, &mut p, || {});
    assert_eq!(shelf.has.get(&id), Some(&w.archived()[&4].crc));
    assert!(w.archived()[&4].exported);
}

#[test]
fn files_busy_or_not_answered_for_keep_no_other_from_a_phone() {
    let w = with(&[60; 6]);
    let all: Vec<_> = files(&w).iter().map(|f| f.id).collect();
    let (a, b) = (all[0], all[2]);
    for (busy, mute) in [(vec![a, b], vec![]), (vec![], vec![a, b]), (vec![b], vec![a])] {
        let mut p = Phones::new();
        let mut shelf = Shelf { busy, mute, ..Shelf::default() };
        for _ in 0..3 {
            shelf.sync(&w, &mut p, || {});
        }
        let has: HashSet<_> = shelf.has.keys().copied().collect();
        assert_eq!(has, [all[1], all[3], all[4], all[5]].into());
        assert!(shelf.owed.is_empty());
        for order in [[b, a], [a, b]] {
            assert_eq!(shelf.put_off, order, "by turns");
            shelf.sync(&w, &mut p, || {});
        }
        (shelf.busy, shelf.mute) = (vec![], vec![]);
        shelf.sync(&w, &mut p, || {});
        assert_eq!((shelf.has.len(), shelf.put_off.len()), (6, 0));
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, ..ProptestConfig::default() })]

    /// Whatever happens to the watch between two requests, a phone that goes on from its cursor
    /// ends with every workout the archive holds, whole.
    #[test]
    fn a_phone_misses_none(ops in prop::collection::vec((any::<u8>(), any::<u8>()), 1..60)) {
        let w = Watch::new(6, common::shape(SLOTS, 600));
        w.on_card(|card| card.fails_after = SLOW);
        let mut p = Phones::new();
        let mut shelf = Shelf::default();
        let ops = Cell::new(&ops[..]);
        let step = || {
            let Some((&(op, n), rest)) = ops.get().split_first() else { return };
            ops.set(rest);
            let at = commit(n.into());
            match op % 16 {
                0..=5 => drop(w.record(60 + 4 * u32::from(n))),
                6..=10 => drop(w.archive_one(n % 4 > 0)),
                11 => w.reset(),
                12 if n % 2 == 0 => w.away(),
                12 => w.vanish(),
                13 => w.back(),
                14 if !w.is_away() => drop(w.harm(|card| card.sicken(at, 3, Sick::Errors))),
                15 if n < 40 && !w.is_away() => w.claim(),
                _ => {}
            }
        };
        while !ops.get().is_empty() {
            step();
            step();
            shelf.sync(&w, &mut p, step);
        }
        w.back();
        p.let_go_before(1);
        // One with no place left for a mark waits for good.
        for _ in 0..60 {
            w.archive_one(true);
        }
        for _ in 0..4 {
            shelf.sync(&w, &mut p, || {});
        }
        for r in w.archived().values() {
            prop_assert_eq!(shelf.has.get(&id(r)), Some(&r.crc), "{}", r.seq);
            prop_assert!(r.exported, "{}", r.seq);
        }
        prop_assert!(shelf.ready.is_empty() && shelf.owed.is_empty());
        let names: HashSet<_> = files(&w).iter().map(|f| f.id).collect();
        prop_assert!(!names.contains(&0));
    }

    /// Any bytes are a cursor, or none: a list from them ends.
    #[test]
    fn any_bytes_are_safe_as_a_cursor(mut bytes in prop::collection::vec(any::<u8>(), 37), place in 0u8..9) {
        bytes[0] = place;
        if let Some(cursor) = Cursor::from_bytes(&bytes) {
            prop_assert_eq!(&cursor.to_bytes()[..], &bytes[..]);
        }
        let w = with(&[60, 60]);
        all(&w, &bytes);
        // The area's own, with any numbers.
        let own = ask(&w, &[]).cursor;
        bytes[9..17].copy_from_slice(&own[9..17]);
        all(&w, &bytes);
    }
}
