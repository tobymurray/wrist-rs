//! Recordings taken as they are made: what a cut or a dead sector leaves of a part, what it lets
//! go, and what a reader keeps from it.

#![allow(clippy::cast_possible_truncation)]

mod common;
mod fat;

use common::{claim, list};
use embassy_futures::block_on;
use fat::Reader;
use proptest::prelude::*;
use wrist_archive::fake::{FakeCard, Fault, Sick, Tear};
use wrist_archive::{
    Archive, AreaId, Capture, Card as _, End, Error, Facts, File, Growing, New, Part, Raw,
    Reader as Who, Record, Sector, Shape, Unit, What, SECTOR,
};
use wrist_flash::plan::crc32;
use wrist_workout::format::Channels;
use wrist_workout::{Header, Nonce};

const PLACE: u32 = 409_600;
const SLOTS: u32 = 8;
const UNITS: u32 = 31;
const DATA: u32 = 2048 + 5 * SLOTS;
const UNIT: usize = 4096;
const EMPTY: [Unit; 2] = [[Sector::ZERO; 8]; 2];

type Fake = Archive<FakeCard>;

fn shape() -> Shape {
    common::shape(SLOTS, UNITS)
}

fn claimed() -> FakeCard {
    let mut card = FakeCard::new(shape().sectors());
    claim(&mut card, PLACE, shape(), AreaId([3; 16])).unwrap();
    card
}

fn try_mount(card: FakeCard) -> Result<Fake, Error<Fault>> {
    common::mount(card, PLACE, shape().sectors())
}

fn mount(card: FakeCard) -> Fake {
    try_mount(card).unwrap()
}

/// What record `id` holds: the first of its endless bytes.
fn bytes(id: u32, len: usize) -> Vec<u8> {
    (0..len as u32).map(|i| (i.wrapping_mul(id * 2 + 1) ^ (i >> 8)).to_le_bytes()[0] | 1).collect()
}

fn capture(id: u32) -> Capture {
    Capture { recording: id, part: 2, kind: 7, start_utc: 1_798_057_805, zone_quarters: Some(-20) }
}

fn open<'a>(a: &mut Fake, units: &'a mut [Unit; 2], id: u32) -> Result<Growing<'a>, Error<Fault>> {
    block_on(async {
        let turn = a.turns().turn().await;
        a.open(turn, units, capture(id)).await
    })
}

/// Gives the part all of `bytes`, `piece` at a time; how many it took.
fn give(
    a: &mut Fake,
    g: &mut Growing<'_>,
    bytes: &[u8],
    piece: usize,
) -> Result<usize, Error<Fault>> {
    let mut at = 0;
    while at < bytes.len() {
        let end = bytes.len().min(at + piece);
        match block_on(a.grow(g, &bytes[at..end]))? {
            0 => break,
            n => at += n,
        }
    }
    Ok(at)
}

fn stream(a: &mut Fake, id: u32, len: usize) -> Result<u32, Error<Fault>> {
    let mut units = EMPTY;
    let mut g = open(a, &mut units, id)?;
    give(a, &mut g, &bytes(id, len), 700)?;
    block_on(a.close(&mut g, 60))
}

fn new(id: u32, len: usize) -> (New, Vec<u8>) {
    let header = Header {
        nonce: Nonce::new(id).unwrap(),
        start_utc: 1_798_057_805,
        zone_quarters: Some(-20),
        sport: 10,
        sub_sport: 0,
        channels: Channels::from_bits(0),
    };
    let raw = [1; 16];
    let new = New {
        header,
        facts: Facts::default(),
        fit_len: len as u32,
        raw: Raw { len: 16, crc: crc32(&raw) },
    };
    (new, [&bytes(id, len)[..], &raw].concat())
}

fn workout(a: &mut Fake, id: u32, len: usize) -> Result<u32, Error<Fault>> {
    let (new, bytes) = new(id, len);
    common::append(a, new, &bytes)
}

fn id(r: &Record) -> u32 {
    match r.what {
        What::Workout { header, .. } => header.nonce.get(),
        What::Capture { capture, .. } => capture.recording,
    }
}

/// The records held, all of which read.
fn check(a: &mut Fake) -> Vec<Record> {
    let (all, unread) = check_some(a);
    assert_eq!(unread, []);
    all
}

/// The records held, each found to be a start of what it was given, and those that do not read.
fn check_some(a: &mut Fake) -> (Vec<Record>, Vec<u32>) {
    let (all, unread) = list(a);
    for r in &all {
        let len = r.len as usize;
        let mut got = vec![0; len + 9];
        assert_eq!(block_on(a.read_at(r, 0, &mut got)), Ok(len));
        assert!(got[..len] == bytes(id(r), len), "record {} of {len}", r.seq);
        assert_eq!(crc32(&got[..len]), r.crc);
        if let What::Capture { capture: c, .. } = r.what {
            assert_eq!(c, capture(id(r)));
        }
    }
    (all, unread)
}

fn ids(all: &[Record]) -> Vec<u32> {
    all.iter().map(id).collect()
}

fn is_cut(r: &Record) -> bool {
    matches!(r.what, What::Capture { end: End::Cut, .. })
}

#[test]
fn a_part_of_any_length_is_what_it_was_given() {
    for len in [1, 511, 4095, 4096, 4097, 8 * UNIT, 8 * UNIT + 1, 16 * UNIT, 24 * UNIT + 5] {
        let mut a = mount(claimed());
        assert_eq!(stream(&mut a, 1, len), Ok(1));
        for again in [false, true] {
            if again {
                a = mount(a.into_inner());
            }
            let all = check(&mut a);
            assert_eq!(all.len(), 1);
            let r = all[0];
            let end = End::Closed { duration: 60 };
            assert_eq!((r.len as usize, r.what), (len, What::Capture { capture: capture(1), end }));
            let all = bytes(1, len);
            for from in [0, 1, 511, 512, 4000, 4096, 40_000, len - 1, len, len + 1] {
                for want in [1, 244, 448, 513, 5000] {
                    let mut out = vec![0; want];
                    let n = block_on(a.read_at(&r, from as u32, &mut out)).unwrap();
                    let there = all.get(from..).unwrap_or_default();
                    assert!(
                        out[..n] == there[..want.min(there.len())],
                        "{want} at {from} of {len}"
                    );
                }
            }
            let mut out = vec![Sector::ZERO; len.div_ceil(UNIT) * 8];
            block_on(a.read(&r, false, 0, &mut out)).unwrap();
            let read: Vec<u8> = out.iter().flat_map(|s| s.0).collect();
            assert!(read[..len] == all && read[len..].iter().all(|&b| b == 0));
            let past = out.len() as u32;
            assert_eq!(block_on(a.read(&r, false, past, &mut out[..1])), Err(Error::Length));
            assert_eq!(block_on(a.read(&r, true, 0, &mut out[..1])), Err(Error::Length));
        }
    }
}

/// As above for a part cut between two chunks, and for one whose commit does not read: of the small
/// records after it, only those are gone that the next chunk was written to, or that come before.
#[test]
fn what_a_part_may_have_reached_is_there_if_it_is_whole() {
    let cases = (9..=16usize).flat_map(|chunks| [1, 2].map(|size| (chunks, size)));
    for ((chunks, size), sectors) in cases.flat_map(|c| (0..=8).map(move |n| (c, n))) {
        let what = format!("{chunks} chunks, then records of {size}, {sectors} sectors written");
        let (end, next) = (chunks + chunks.div_ceil(8), chunks + chunks / 8 + 1);
        let starts = [end, end + size, end + 2 * size, end + 3 * size];
        let mut a = mount(claimed());
        for units in [end, size, size, size, UNITS as usize - starts[3]] {
            let id = a.numbers().map_or(1, |all| all.end() + 1);
            workout(&mut a, id, (units - 1) * UNIT).unwrap();
        }
        let mut units = EMPTY;
        let mut g = open(&mut a, &mut units, 9).unwrap();
        give(&mut a, &mut g, &bytes(9, chunks * UNIT), 700).unwrap();
        block_on(a.close(&mut g, 1)).unwrap();
        assert_eq!(ids(&check(&mut a)), [2, 3, 4, 5, 9], "{what}");
        let mut card = a.into_inner();
        card.kill(common::intents(SLOTS, 6)[0] + 1);
        let torn = [Sector([9; SECTOR]); 8];
        card.plant(DATA + 8 * next as u32, &torn[..sectors]).unwrap();
        let there = (2..).zip(starts).filter(|(_, at)| sectors == 0 || *at > next);
        let want: Vec<u32> = there.map(|(id, _)| id).chain([9]).collect();
        let mut a = mount(card);
        assert_eq!(ids(&check(&mut a)), want, "{what}");
        workout(&mut a, 10, UNIT).unwrap();
        let now = check(&mut a);
        assert_eq!(check(&mut mount(a.into_inner())), now, "{what}");
    }
}

/// A part let records go for a chunk it never wrote, and the next began after them. Neither copy of
/// the next's intent reads: it is found all the same, and what it wrote over stays gone.
#[test]
fn a_cut_part_past_a_chunk_never_written_keeps_its_number() {
    // One whole record, or a whole one after one never finished.
    for one in [true, false] {
        let mut a = mount(claimed());
        workout(&mut a, 1, 8 * UNIT).unwrap();
        if one {
            workout(&mut a, 2, UNIT).unwrap();
        } else {
            unfinished(&mut a, 2);
            workout(&mut a, 3, 0).unwrap();
        }
        workout(&mut a, 4, 15 * UNIT).unwrap();
        workout(&mut a, 5, 3 * UNIT).unwrap();
        let mut units = EMPTY;
        let mut g = open(&mut a, &mut units, 8).unwrap();
        give(&mut a, &mut g, &bytes(8, 8 * UNIT), UNIT).unwrap();
        block_on(a.grow(&mut g, &[])).unwrap();
        let mut card = a.into_inner();
        card.fail_call(0, vec![(0, Tear::Old)]);
        let mut a = mount(card);
        assert!(give(&mut a, &mut g, &[8; UNIT + 1], UNIT).is_err());
        drop(g);
        let mut units = EMPTY;
        let mut g = open(&mut a, &mut units, 9).unwrap();
        give(&mut a, &mut g, &bytes(9, 5 * UNIT + 1), UNIT).unwrap();
        let seq = g.seq();
        drop(g);
        let all = check(&mut a);
        let mut card = a.into_inner();
        for at in common::intents(SLOTS, seq) {
            card.sicken(at, u32::MAX, Sick::Errors);
        }
        let mut a = mount(card);
        let (now, unread) = check_some(&mut a);
        assert_eq!((&now[..], &unread[..]), (&all[..all.len() - 1], &[seq][..]), "{one}");
        assert_eq!(workout(&mut a, 10, 100), Err(Error::Unread), "{one}");
    }
}

/// Past a cut part's marks are a whole record, then one that `then` makes another of.
fn past_the_marks(then: impl FnOnce(&mut Fake)) -> Fake {
    let mut a = mount(claimed());
    workout(&mut a, 1, 8 * UNIT).unwrap();
    workout(&mut a, 2, 0).unwrap();
    then(&mut a);
    workout(&mut a, 4, (UNITS as usize - 12) * UNIT).unwrap();
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 9).unwrap();
    give(&mut a, &mut g, &bytes(9, 8 * UNIT), UNIT).unwrap();
    block_on(a.grow(&mut g, &[])).unwrap();
    a
}

/// Begins a workout and leaves it.
fn unfinished(a: &mut Fake, id: u32) {
    let turn = block_on(a.turns().turn());
    drop(block_on(a.draft(turn, &mut [Sector::ZERO; 8], new(id, 0).0)).unwrap());
}

/// Whether its data reads or not.
#[test]
fn what_a_reader_keeps_past_a_cut_part_stays() {
    let whole = |a: &mut Fake| assert_eq!(workout(a, 3, 0), Ok(3));
    let mut a = past_the_marks(whole);
    let pin = a.pin(Who::Phone, 3).unwrap();
    assert_eq!(ids(&check(&mut mount(a.into_inner()))), [2, 3, 4, 9]);
    drop(pin);
    let mut a = past_the_marks(whole);
    let _pin = a.pin(Who::Phone, 2).unwrap();
    let mut card = a.into_inner();
    card.kill(DATA + 8 * 9);
    let mut a = mount(card);
    assert_eq!(a.numbers(), Some(2..=5));
    assert_eq!(workout(&mut a, 10, 100), Err(Error::Pinned));
}

/// A cut caught a chunk written over a record and not marked, past one that only its mark would be
/// over. Whatever of the record does not read at the mount, it is not listed once it does.
#[test]
fn what_a_chunk_not_marked_is_over_is_not_listed_again() {
    let mut a = mount(claimed());
    workout(&mut a, 1, 8 * UNIT).unwrap();
    workout(&mut a, 2, 0).unwrap();
    workout(&mut a, 3, 0).unwrap();
    workout(&mut a, 4, (UNITS as usize - 12) * UNIT).unwrap();
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 9).unwrap();
    give(&mut a, &mut g, &bytes(9, 9 * UNIT), UNIT).unwrap();
    let mut card = a.into_inner();
    card.cut_in_call(1, vec![]);
    let mut a = mount(card);
    assert!(block_on(a.grow(&mut g, &[])).is_err());
    drop(g);
    let mut card = a.into_inner();
    card.power_on();
    for at in [common::intents(SLOTS, 3)[0] + 1, DATA + 8 * 10] {
        for times in 0..20 {
            let mut card = card.clone();
            card.sicken(at, times, Sick::Errors);
            // A read that fails may fail the mount.
            let Ok(mut a) = try_mount(card) else { continue };
            assert_eq!(ids(&check(&mut a)), [4, 9], "{at} {times}");
        }
    }
}

/// Neither copy of the intent of a record never finished reads, and a part's mark is where it may
/// have begun: it is not taken for one of the part's.
#[test]
fn a_record_never_finished_after_a_part_keeps_no_number() {
    let mut a = mount(claimed());
    stream(&mut a, 1, UNIT).unwrap();
    unfinished(&mut a, 2);
    let mut card = a.into_inner();
    for at in common::intents(SLOTS, 2) {
        card.kill(at);
    }
    let mut a = mount(card);
    assert_eq!(workout(&mut a, 3, 100), Ok(2));
    assert_eq!(ids(&check(&mut a)), [1, 3]);
}

/// A part's first chunk is written over the second record before its marks go over the first, of one
/// unit, and neither copy of its intent reads: the first being whole does not end the look.
#[test]
fn a_first_chunk_is_over_what_a_whole_unit_does_not_vouch_for() {
    let mut a = mount(claimed());
    let small = New { raw: Raw { len: 0, crc: 0 }, ..new(1, 100).0 };
    common::append(&mut a, small, &bytes(1, 100)).unwrap();
    workout(&mut a, 2, 2 * UNIT).unwrap();
    workout(&mut a, 3, 26 * UNIT).unwrap();
    let mut card = a.into_inner();
    card.cut_in_call(3, vec![]);
    let mut a = mount(card);
    assert!(stream(&mut a, 4, 2 * UNIT).is_err());
    let mut card = a.into_inner();
    card.power_on();
    for at in common::intents(SLOTS, 4) {
        card.kill(at);
    }
    assert_eq!(ids(&check(&mut mount(card))), [3]);
}

/// The two newest do not read, and a reader keeps the last: neither is given up.
#[test]
fn the_second_newest_is_not_given_up_while_the_newest_is_pinned() {
    let mut a = mount(claimed());
    for id in 1..=3 {
        workout(&mut a, id, 100).unwrap();
    }
    let all = check(&mut a);
    let _pin = a.pin(Who::Phone, 3).unwrap();
    let sicken = |a: Fake, times| {
        let mut card = a.into_inner();
        for [first, copy] in [2, 3].map(|seq| common::intents(SLOTS, seq)) {
            for at in [first, first + 1, copy] {
                card.sicken(at, times, Sick::Errors);
            }
        }
        mount(card)
    };
    let mut a = sicken(a, u32::MAX);
    assert_eq!(common::give_up(&mut a), Err(Error::Pinned));
    assert_eq!(check(&mut sicken(a, 0)), all);
}

/// A cut left units that do not read where a part's next marks go: no record past them is let go,
/// though one of them does not read.
#[test]
fn marks_that_do_not_read_take_no_record_after_them() {
    let mut a = mount(claimed());
    workout(&mut a, 1, 7 * UNIT).unwrap();
    let mut card = a.into_inner();
    card.cut_in_call(3, (0..8).map(|n| (n, Tear::Dead)).collect());
    let mut a = mount(card);
    assert!(workout(&mut a, 2, 7 * UNIT).is_err());
    let mut card = a.into_inner();
    card.power_on();
    let mut a = mount(card);
    for id in 3..=6 {
        workout(&mut a, id, 2 * UNIT).unwrap();
    }
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 9).unwrap();
    give(&mut a, &mut g, &bytes(9, 8 * UNIT), UNIT).unwrap();
    block_on(a.grow(&mut g, &[])).unwrap();
    drop(g);
    let all = check(&mut a);
    assert_eq!(ids(&all), [3, 4, 5, 6, 9]);
    let mut card = a.into_inner();
    assert_eq!(check(&mut mount(card.clone())), all);
    let at = DATA + 8 * 19;
    card.sicken(at, u32::MAX, Sick::Errors);
    assert_eq!(mount(card).numbers(), Some(3..=7));
}

/// A record of one unit lies whole where a part's next marks go, and the chunk after them is written
/// first: a cut there, and the mark before it dead, does not leave the record under the chunk listed.
#[test]
fn a_record_where_marks_go_does_not_vouch_for_the_next() {
    let shape = common::shape(SLOTS, 40);
    let mount = |card| common::mount(card, PLACE, shape.sectors()).unwrap();
    let mut card = FakeCard::new(shape.sectors());
    claim(&mut card, PLACE, shape, AreaId([3; 16])).unwrap();
    let mut a = mount(card);
    workout(&mut a, 1, 17 * UNIT).unwrap();
    let small = New { raw: Raw { len: 0, crc: 0 }, ..new(2, 100).0 };
    common::append(&mut a, small, &bytes(2, 100)).unwrap();
    workout(&mut a, 3, 3 * UNIT).unwrap();
    workout(&mut a, 4, 16 * UNIT).unwrap();
    let full = a.into_inner();
    let torn = [(0, Tear::New), (1, Tear::New), (2, Tear::New), (3, Tear::Dead)];
    for calls in 0.. {
        let mut card = full.clone();
        card.cut_in_call(calls, torn.to_vec());
        let mut a = mount(card);
        let gave = stream(&mut a, 5, 17 * UNIT);
        let mut card = a.into_inner();
        if !card.power_on() {
            assert_eq!(gave, Ok(5));
            break;
        }
        card.kill(DATA + 8 * 9 + 7);
        let mut a = mount(card);
        for r in list(&mut a).0 {
            let was = bytes(id(&r), r.len as usize);
            for (n, was) in was.chunks(SECTOR).enumerate() {
                let mut got = vec![0; was.len()];
                let read = block_on(a.read_at(&r, (n * SECTOR) as u32, &mut got));
                assert!(read.is_err() || got == was, "cut {calls}: sector {n} of {}", id(&r));
            }
        }
    }
}

/// A close whose mark is on the card though its write failed, and the part goes on instead: its last
/// chunk is written again with more in it, over nothing but itself.
#[test]
fn a_last_chunk_may_be_written_again_with_more_in_it() {
    let mut a = mount(claimed());
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 1).unwrap();
    let all = bytes(1, UNIT);
    give(&mut a, &mut g, &all[..100], UNIT).unwrap();
    let mut card = a.into_inner();
    card.fail_call(1, vec![(0, Tear::New)]);
    let mut a = mount(card);
    assert_eq!(block_on(a.close(&mut g, 1)), Err(Error::Card(Fault::Failed)));
    give(&mut a, &mut g, &all[100..], UNIT).unwrap();
    block_on(a.grow(&mut g, &[])).unwrap();
    drop(g);
    assert_eq!(check(&mut a).last().map(|r| r.len as usize), Some(UNIT));
}

/// A write over a recording that leaves its first mark as it was is over it all the same.
#[test]
#[should_panic(expected = "record 1 is listed, and the archive wrote over it")]
fn a_recording_written_over_past_its_first_mark_is_not_to_be_listed() {
    let mut a = mount(claimed());
    stream(&mut a, 1, 2 * UNIT).unwrap();
    let mut card = a.into_inner();
    let mut over = [Sector([0x55; SECTOR]); 8];
    over[0] = Sector(card.sector(DATA));
    block_on(card.write(DATA, &over)).unwrap();
    list(&mut mount(card));
}

/// Six workouts, of which a part of [`LEN`] lets some go one by one as it grows.
fn filled() -> FakeCard {
    let mut a = mount(claimed());
    for id in 1..=6 {
        workout(&mut a, id, 3 * UNIT).unwrap();
    }
    a.into_inner()
}

const LEN: usize = 11 * UNIT + 100;

/// Records lie where a part's next unit begins, or its next two: each goes as the part comes to it,
/// and one that is pinned stops it there.
#[test]
fn a_part_lets_go_each_record_it_comes_to() {
    let runs: [&[usize]; 5] = [
        &[2, 2, 2, 2, 2, 21],
        &[3, 3, 3, 3, 3, 16],
        &[4, 4, 4, 4, 15],
        &[9, 2, 20],
        &[9, 2, 2, 18],
    ];
    for (units, pinned) in runs.into_iter().flat_map(|r| (1..=r.len()).map(move |seq| (r, seq))) {
        let what = format!("{units:?} {pinned}");
        let mut a = mount(claimed());
        for (id, units) in (1..).zip(units) {
            workout(&mut a, id, (units - 1) * UNIT).unwrap();
        }
        let mut both = EMPTY;
        let mut g = open(&mut a, &mut both, 99).unwrap();
        // The oldest left by a part of `chunks`: a unit of marks is before each eight, and the first
        // of those have their place from the start.
        let oldest = |chunks: usize| {
            let end = chunks.max(8) + chunks.max(8).div_ceil(8);
            1 + (0..units.len()).take_while(|&n| units[..n].iter().sum::<usize>() < end).count()
        };
        if pinned < oldest(0) {
            continue;
        }
        let _pin = a.pin(Who::Phone, pinned as u32).unwrap();
        for part in bytes(99, 28 * UNIT).chunks(UNIT) {
            let gave = give(&mut a, &mut g, part, UNIT);
            let chunks = g.kept() as usize / UNIT;
            let left: Vec<usize> = check(&mut a).iter().map(|r| r.seq as usize).collect();
            assert_eq!(left, Vec::from_iter(oldest(chunks)..=units.len()), "{what}");
            if gave.is_err() {
                assert_eq!(gave, Err(Error::Pinned), "{what}");
                assert_eq!(oldest(chunks + 1), pinned + 1, "{what}");
                break;
            }
            assert!(oldest(chunks) <= pinned, "{what}");
        }
    }
}

/// A closed part takes no more than its bytes: what begins right after them is there when it is
/// mounted again.
#[test]
fn a_closed_part_reaches_no_further_once_mounted() {
    for chunks in 9..=16 {
        let mut a = mount(claimed());
        workout(&mut a, 1, (chunks + 1) * UNIT).unwrap();
        workout(&mut a, 2, (UNITS as usize - chunks - 3) * UNIT).unwrap();
        assert_eq!(stream(&mut a, 9, chunks * UNIT), Ok(3));
        let all = check(&mut a);
        assert_eq!(ids(&all), [2, 9]);
        assert_eq!(check(&mut mount(a.into_inner())), all, "{chunks}");
    }
}

/// Gives part 9 [`LEN`] bytes on `card`, which fails on the way; what it had marked by then.
fn fail(card: FakeCard) -> (Fake, u32) {
    let mut a = mount(card);
    let (mut units, mut kept) = (EMPTY, 0);
    let done = open(&mut a, &mut units, 9).and_then(|mut g| {
        let gave = give(&mut a, &mut g, &bytes(9, LEN), 700);
        kept = g.kept();
        gave.and_then(|_| block_on(a.close(&mut g, 60)))
    });
    assert!(done.is_err());
    (a, kept)
}

#[test]
fn a_cut_at_any_write_costs_only_what_was_not_marked() {
    let card = filled();
    let first = card.writes;
    let before = ids(&check(&mut mount(card.clone())));
    let mut whole = mount(card.clone());
    stream(&mut whole, 9, LEN).unwrap();
    assert_eq!(ids(&check(&mut whole)).last(), Some(&9));
    let writes = whole.into_inner().writes - first;
    for (at, tear) in (0..writes).flat_map(|at| Tear::ALL.map(|tear| (at, tear))) {
        let what = format!("cut at {at} {tear:?}");
        let mut card = card.clone();
        card.cut_after(at, tear);
        let (a, kept) = fail(card);
        let mut card = a.into_inner();
        assert!(card.power_on());
        let written = card.writes;
        let mut a = mount(card);
        let (all, unread) = check_some(&mut a);
        // Its first mark, if that does not read: there may be a chunk.
        assert!(unread.is_empty() || (tear == Tear::Dead && kept == 0), "{what}");
        let old: Vec<u32> = ids(&all).into_iter().filter(|&id| id != 9).collect();
        assert!(before.ends_with(&old), "{before:?} then {old:?}, {what}");
        let there = all.iter().find(|r| id(r) == 9);
        let len = there.map_or(0, |r| r.len);
        // The last one's mark, or the commit, may be on the card and not known to be.
        assert!((kept..=kept + UNIT as u32).contains(&len), "{len} of {kept} kept, {what}");
        assert!(there.is_none_or(|r| is_cut(r) || r.len as usize == LEN), "{what}");
        block_on(a.repair()).unwrap();
        let card = a.into_inner();
        assert!(card.writes - written <= 1, "nothing is made up for it, {what}");
        let mut a = mount(card);
        assert_eq!(check_some(&mut a), (all, unread), "{what}");
        workout(&mut a, 10, 100).unwrap();
        let next = ids(&check_some(&mut a).0);
        assert_eq!(next.last(), Some(&10));
        assert_eq!(next.contains(&9), len > 0, "{what}");
        assert_eq!(ids(&check_some(&mut mount(a.into_inner())).0), next, "{what}");
    }
}

/// A write that fails with the power on, however it ends: the same call again takes it up, or the
/// archive goes on without it.
#[test]
fn a_failed_write_is_made_again() {
    let card = filled();
    let mut calls = 0;
    'calls: loop {
        for tear in Tear::ALL {
            let mut card = card.clone();
            card.fail_call(calls, vec![(0, tear)]);
            let before = card.calls;
            let mut a = mount(card);
            let (mut units, all) = (EMPTY, bytes(9, LEN));
            let mut failed = 0;
            let mut again = |what: Error<Fault>| {
                failed += 1;
                assert_eq!((what, failed), (Error::Card(Fault::Failed), 1));
            };
            let mut g = match open(&mut a, &mut units, 9) {
                Ok(g) => g,
                Err(e) => {
                    again(e);
                    stream(&mut a, 9, LEN).unwrap();
                    assert_eq!(check(&mut a).last().map(|r| r.len as usize), Some(LEN));
                    continue;
                }
            };
            let mut at = 0;
            while at < LEN {
                match block_on(a.grow(&mut g, &all[at..LEN.min(at + 900)])) {
                    Ok(n) => at += n,
                    Err(e) => again(e),
                }
            }
            let seq = block_on(a.close(&mut g, 1)).or_else(|e| {
                again(e);
                if g.kept() as usize == LEN {
                    assert_eq!(block_on(a.grow(&mut g, &[1])), Ok(0), "only the close is left");
                }
                block_on(a.close(&mut g, 1))
            });
            let last = *check(&mut a).last().unwrap();
            assert_eq!((Ok(last.seq), last.len as usize, is_cut(&last)), (seq, LEN, false));
            let card = a.into_inner();
            let done = card.calls - before <= calls;
            // The second copy of the intent serves for the first.
            assert!(failed == 1 || calls == 0 || done, "{calls} {tear:?}");
            assert_eq!(check(&mut mount(card)).last(), Some(&last));
            if done {
                break 'calls;
            }
        }
        calls += 1;
    }
    assert!(calls > 24, "every write failed once: {calls}");
}

/// A close that failed though the card took it: the part it closed takes no more, or what it took
/// after would be written over.
#[test]
fn a_part_takes_nothing_after_a_close_that_failed() {
    for tear in Tear::ALL {
        let mut a = mount(claimed());
        let mut units = EMPTY;
        let mut g = open(&mut a, &mut units, 1).unwrap();
        give(&mut a, &mut g, &bytes(1, UNIT), UNIT).unwrap();
        block_on(a.grow(&mut g, &[])).unwrap();
        let mut card = a.into_inner();
        card.fail_call(0, vec![(0, tear)]);
        let mut a = mount(card);
        assert_eq!(block_on(a.close(&mut g, 1)), Err(Error::Card(Fault::Failed)));
        assert_eq!(block_on(a.grow(&mut g, &[1; 9])), Ok(0), "{tear:?}");
        assert_eq!(block_on(a.close(&mut g, 1)), Ok(1), "{tear:?}");
        assert_eq!(check(&mut a)[0].len as usize, UNIT);
    }
}

/// A part whose commit was never written, neither copy of whose intent reads: its number is not
/// given to another, nor its bytes written over, while its marks say it is there.
#[test]
fn a_cut_part_without_an_intent_keeps_its_number() {
    // Alone, after a workout, after a part that may have been a chunk longer, and round the end.
    for (before, chunks) in [(0, 0), (1, 0), (2, 6), (2, 8), (3, 0), (4, 0)] {
        for pinned in [false, true] {
            let what = format!("{before} {chunks} {pinned}");
            let mut a = mount(claimed());
            match before {
                1 => drop(workout(&mut a, 1, 100).unwrap()),
                2 => {
                    let mut units = EMPTY;
                    let mut g = open(&mut a, &mut units, 1).unwrap();
                    give(&mut a, &mut g, &bytes(1, chunks * UNIT), UNIT).unwrap();
                    block_on(a.grow(&mut g, &[])).unwrap();
                }
                3 => drop(workout(&mut a, 1, 25 * UNIT).unwrap()),
                4 => {
                    workout(&mut a, 1, 13 * UNIT).unwrap();
                    workout(&mut a, 2, 11 * UNIT).unwrap();
                }
                _ => {}
            }
            let mut units = EMPTY;
            let mut g = open(&mut a, &mut units, 9).unwrap();
            give(&mut a, &mut g, &bytes(9, 5 * UNIT + 1), UNIT).unwrap();
            let seq = g.seq();
            drop(g);
            let all = check(&mut a);
            let pin = pinned.then(|| a.pin(Who::Phone, seq).unwrap());
            let mut card = a.into_inner();
            for at in common::intents(SLOTS, seq) {
                card.sicken(at, u32::MAX, Sick::Errors);
            }
            let mut a = mount(card);
            assert_eq!(check_some(&mut a).1, [seq], "{what}");
            assert_eq!(workout(&mut a, 10, 100), Err(Error::Unread), "{what}");
            let mut card = a.into_inner();
            for at in common::intents(SLOTS, seq) {
                card.sicken(at, 0, Sick::Errors);
            }
            let mut a = mount(card.clone());
            assert_eq!(check(&mut a), all, "{what}");
            for at in common::intents(SLOTS, seq) {
                card.kill(at);
            }
            let mut a = mount(card);
            if let Some(pin) = pin {
                assert_eq!(common::give_up(&mut a), Err(Error::Pinned), "{what}");
                drop(pin);
            }
            assert_eq!(common::give_up(&mut a), Ok(1), "{what}");
            assert_eq!(check(&mut a), all[..all.len() - 1], "{what}");
            assert_eq!(workout(&mut a, 10, 100), Ok(seq + 1), "{what}");
        }
    }
}

/// A slot's first sector that failed a write and did not read has the record of a lap before when it
/// reads again: the copy says which is there.
#[test]
fn a_part_begun_by_its_copy_is_not_hidden_by_the_lap_before() {
    let mut a = mount(claimed());
    for id in 1..=SLOTS {
        workout(&mut a, id, 100).unwrap();
    }
    let mut card = a.into_inner();
    let [first, _] = common::intents(SLOTS, SLOTS + 1);
    card.sicken(first, u32::MAX, Sick::Errors);
    card.fail_call(0, vec![(0, Tear::Old)]);
    let mut a = mount(card);
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 9).unwrap();
    give(&mut a, &mut g, &bytes(9, 5 * UNIT + 1), UNIT).unwrap();
    drop(g);
    let mut card = a.into_inner();
    card.sicken(first, 0, Sick::Errors);
    let all = check(&mut mount(card));
    assert_eq!(all.last().map(|r| (r.seq, r.len as usize)), Some((SLOTS + 1, 5 * UNIT)));
}

/// The oldest record does not read at a mount, and a part has written over it: once it reads it is
/// let go like any other, and what was not reached stays.
#[test]
fn a_record_written_over_goes_when_it_reads_again() {
    let mut a = mount(claimed());
    workout(&mut a, 1, 17 * UNIT).unwrap();
    let part = |a: &mut Fake, id, chunks: usize| {
        let mut units = EMPTY;
        let mut g = open(a, &mut units, id).unwrap();
        give(a, &mut g, &bytes(id, chunks * UNIT + 1), UNIT).unwrap();
        g.seq()
    };
    assert_eq!((part(&mut a, 2, 11), part(&mut a, 3, 20)), (2, 3));
    let mut card = a.into_inner();
    for at in common::intents(SLOTS, 2) {
        card.sicken(at, u32::MAX, Sick::Errors);
    }
    let mut card = mount(card).into_inner();
    let mut a = {
        for at in common::intents(SLOTS, 2) {
            card.sicken(at, 6, Sick::Errors);
        }
        mount(card)
    };
    workout(&mut a, 4, 100).unwrap();
    let now = check(&mut a);
    assert_eq!(ids(&now), [3, 4]);
    assert_eq!(check(&mut mount(a.into_inner())), now);
}

/// The newest record does not read while a reader keeps it: it is not given up, nor is an older one
/// that had its slot.
#[test]
fn the_newest_is_not_given_up_while_it_is_pinned() {
    for before in [0, SLOTS] {
        let mut a = mount(claimed());
        for id in 1..=before {
            workout(&mut a, id, 100).unwrap();
        }
        let seq = workout(&mut a, 9, 100).unwrap();
        let all = check(&mut a);
        let pin = a.pin(Who::Phone, seq).unwrap();
        let [first, copy] = common::intents(SLOTS, seq);
        let sicken = |a: Fake, times| {
            let mut card = a.into_inner();
            for at in [first, first + 1, copy] {
                card.sicken(at, times, Sick::Errors);
            }
            mount(card)
        };
        let mut a = sicken(a, u32::MAX);
        assert_eq!(common::give_up(&mut a), Err(Error::Pinned));
        assert_eq!(check(&mut sicken(a, 0)), all);
        drop(pin);
    }
}

/// Its mark was held and its bytes were not: a card may lose a write and keep a later one.
#[test]
fn a_cut_part_ends_at_its_last_whole_chunk() {
    let (card, start) = cut_part(9 * UNIT + 1);
    for (chunk, unit) in [(8, 10), (7, 8), (0, 1)] {
        let mut card = card.clone();
        for later in 8.min(chunk + 1)..9 {
            card.spoil(start + 8 * if later == 8 { 10 } else { later + 1 });
        }
        card.spoil(start + 8 * unit + 3);
        let all = check(&mut mount(card));
        assert_eq!(
            all.first().map(|r| r.len as usize),
            (chunk > 0).then_some(chunk as usize * UNIT)
        );
    }
}

/// A card with one part of `len` marked and not closed, and the sector its run starts at.
fn cut_part(len: usize) -> (FakeCard, u32) {
    let mut a = mount(claimed());
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 1).unwrap();
    give(&mut a, &mut g, &bytes(1, len), 512).unwrap();
    assert_eq!(g.kept() as usize, (len - 1) / UNIT * UNIT);
    drop(g);
    (a.into_inner(), DATA)
}

/// Any one sector of a cut part's that no longer reads: its marks past that one count, and the chunk
/// it was of is all that does not read. One that reads again later costs nothing, whatever was done
/// meanwhile.
#[test]
fn a_dead_sector_costs_a_cut_part_no_more_than_its_chunk() {
    let (card, start) = cut_part(10 * UNIT + 1);
    let intents = common::intents(SLOTS, 1);
    let marks = |n: u32| start + if n < 8 { n } else { 72 + n - 8 };
    let mut sectors: Vec<u32> = (start..start + 8 * 12).collect();
    sectors.extend([intents[0], intents[1], intents[0] + 1, intents[0] + 2]);
    for dead in sectors {
        let mut card = card.clone();
        card.kill(dead);
        let mut a = mount(card);
        let (all, unread) = list(&mut a);
        assert_eq!(unread, []);
        let r = all[0];
        let want = if dead == marks(9) { 9 } else { 10 } * UNIT;
        assert_eq!((r.len as usize, is_cut(&r)), (want, true), "{dead}");
        for at in (0..r.len).step_by(SECTOR) {
            let (chunk, within) = (at / 4096, at % 4096 / 512);
            let unit = chunk + 1 + chunk / 8;
            let read = block_on(a.read_at(&r, at, &mut [0; 512]));
            let died = start + unit * 8 + within == dead;
            assert_eq!(read, if died { Err(Error::Unread) } else { Ok(512) }, "{dead} at {at}");
        }
        // It is let go like any other, and no write is refused for it.
        workout(&mut a, 2, 100).unwrap();
        assert_eq!(list(&mut a).0.len(), 2);
        assert_eq!(list(&mut mount(a.into_inner())).0.len(), 2);
    }
}

/// Any sector that does not read for a while, or misreads once, as a card with a cut part is
/// mounted, mended and listed: once it reads, all is there that was, and what is written
/// meanwhile, if it is, lets go no more than it would have.
#[test]
fn a_sector_that_does_not_read_for_a_while_costs_nothing_once_it_does() {
    let mut a = mount(filled());
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 9).unwrap();
    give(&mut a, &mut g, &bytes(9, 9 * UNIT + 1), 1000).unwrap();
    drop(g);
    let card = a.into_inner();
    let before = check(&mut mount(card.clone()));
    assert_eq!(before.last().map(|r| r.len as usize), Some(9 * UNIT));
    let mut a = mount(card.clone());
    workout(&mut a, 10, 5 * UNIT).unwrap();
    let after = check(&mut a);
    let mut refused = 0;
    for at in (0..DATA)
        .filter(|at| [0, 1024].contains(at) || *at >= 2048)
        .chain(DATA..common::end(SLOTS, UNITS))
    {
        for (how, times) in [(Sick::Errors, 1000), (Sick::Errors, 2), (Sick::Lies, 1)] {
            let what = format!("{at} {how:?} {times}");
            let mut card = card.clone();
            card.sicken(at, times, how);
            let Ok(mut a) = try_mount(card) else {
                assert_eq!(times, 1000, "{what}");
                continue;
            };
            let _ = block_on(a.repair());
            let (all, _) = list(&mut a);
            assert!(all.len() <= before.len(), "{what}");
            let done = workout(&mut a, 10, 5 * UNIT);
            let mut card = a.into_inner();
            card.sicken(at, 0, how);
            let now = check(&mut mount(card));
            if done.is_ok() {
                assert_eq!(ids(&now), ids(&after), "{what}");
            } else {
                refused += 1;
                // It may be there and not have been known to be.
                let old: Vec<u32> = ids(&now).into_iter().filter(|&id| id != 10).collect();
                assert!(ids(&before).ends_with(&old), "{what}: {old:?}");
            }
            assert_eq!(now.iter().find(|r| id(r) == 9), before.last(), "{what}");
        }
    }
    assert_eq!(refused, 3 * 6 * 8 + 2, "only for the sectors it writes itself");
}

/// A closed part's commit that does not read for a while is not written again as another.
#[test]
fn a_closed_part_is_closed_again_once_its_commit_reads() {
    let mut a = mount(claimed());
    stream(&mut a, 1, 3 * UNIT + 5).unwrap();
    let whole = check(&mut a);
    let mut card = a.into_inner();
    let commit = common::intents(SLOTS, 1)[0] + 1;
    card.sicken(commit, 1000, Sick::Errors);
    let mut a = mount(card);
    block_on(a.repair()).unwrap();
    assert!(is_cut(&check(&mut a)[0]));
    let mut card = a.into_inner();
    card.sicken(commit, 0, Sick::Errors);
    assert_eq!(check(&mut mount(card)), whole);
}

/// A part of one chunk whose mark does not read may hold it.
#[test]
fn a_part_whose_only_mark_does_not_read_is_not_said_to_be_gone() {
    let (mut card, start) = cut_part(UNIT + 1);
    card.sicken(start, 1000, Sick::Errors);
    let mut a = mount(card);
    assert_eq!(check_some(&mut a), (vec![], vec![1]));
    let mut card = a.into_inner();
    card.sicken(start, 0, Sick::Errors);
    assert_eq!(ids(&check(&mut mount(card))), [1]);
}

/// A ring of one unit has no room for a chunk and its mark, and one of two has.
#[test]
fn an_area_too_small_for_a_part_takes_none() {
    for units in [1, 2] {
        let shape = common::shape(SLOTS, units);
        let mut card = FakeCard::new(shape.sectors());
        claim(&mut card, PLACE, shape, AreaId([3; 16])).unwrap();
        let mut a = common::mount(card, PLACE, shape.sectors()).unwrap();
        let done = stream(&mut a, 1, 10);
        assert_eq!(done, if units == 1 { Err(Error::TooLarge) } else { Ok(1) });
    }
}

/// A part whose commit does not read is still known by its marks, and never taken for one cut
/// shorter.
#[test]
fn a_closed_part_whose_commit_does_not_read_is_read_from_its_marks() {
    for len in [1, UNIT, 9 * UNIT + 77] {
        let mut a = mount(claimed());
        stream(&mut a, 1, len).unwrap();
        let mut card = a.into_inner();
        card.kill(common::intents(SLOTS, 1)[0] + 1);
        let writes = card.writes;
        let mut a = mount(card);
        block_on(a.repair()).unwrap();
        let r = check(&mut a)[0];
        assert_eq!((r.len as usize, is_cut(&r)), (len, true));
        assert_eq!(a.into_inner().writes, writes);
    }
}

/// The card is away from any of the reads that mount the archive and list it: what comes of it is
/// an error, and with the card back all of the part is there.
#[test]
fn a_card_that_is_away_shortens_no_part() {
    let (card, _) = cut_part(6 * UNIT + 1);
    let mut a = mount(card.clone());
    check(&mut a);
    let most = a.into_inner().reads - card.reads;
    for from in 0..most {
        let mut card = card.clone();
        card.vanish_after(from, 30);
        if let Ok(mut a) = try_mount(card.clone()) {
            while let Ok(Some(listed)) = common::next(&mut a, 0) {
                let wrist_archive::Listed::Record(r) = listed else { panic!("{listed:?}") };
                assert_eq!(r.len as usize, 6 * UNIT, "away from {from}");
                if !a_is_away(&mut a) {
                    break;
                }
            }
            card = a.into_inner();
        }
        card.vanish(0);
        assert_eq!(check(&mut mount(card))[0].len as usize, 6 * UNIT, "away from {from}");
    }
}

fn a_is_away(a: &mut Fake) -> bool {
    block_on(a.record(1)).is_err()
}

#[test]
fn a_part_at_the_end_of_the_area_goes_on_in_its_next() {
    let mut a = mount(claimed());
    workout(&mut a, 1, 12 * UNIT).unwrap();
    let all = bytes(2, 40 * UNIT);
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 2).unwrap();
    let took = give(&mut a, &mut g, &all, 1000).unwrap();
    assert_eq!(took, 16 * UNIT, "the 18 units left, less their marks");
    assert_eq!(block_on(a.grow(&mut g, &[1])), Ok(0));
    assert_eq!(block_on(a.close(&mut g, 5)), Ok(2));
    assert_eq!(block_on(a.close(&mut g, 5)), Err(Error::Lost), "it was closed");
    assert_eq!(ids(&check(&mut a)), [1, 2]);
    // The next starts the ring over, and the first goes.
    assert_eq!(stream(&mut a, 3, 100), Ok(3));
    assert_eq!(ids(&check(&mut a)), [2, 3]);
    assert_eq!(a.dropped(), 1);
}

/// Before the end of the ring there is not room for enough: a part does not begin there.
#[test]
fn no_part_begins_with_only_a_few_chunks_to_take() {
    for (before, first) in [(20, 1), (21, 1), (22, 0)] {
        let mut a = mount(claimed());
        workout(&mut a, 1, before * UNIT).unwrap();
        stream(&mut a, 2, 8 * UNIT).unwrap();
        assert_eq!(check(&mut a).len(), 1 + first, "after {before} units");
    }
}

#[test]
fn what_is_dropped_is_kept_as_far_as_it_was_marked() {
    let mut a = mount(claimed());
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 1).unwrap();
    assert_eq!(block_on(a.close(&mut g, 0)), Err(Error::Length), "it was given nothing");
    assert_eq!(list(&mut a).0, [], "nor is it listed while it is written");
    drop(g);
    let mut g = open(&mut a, &mut units, 2).unwrap();
    give(&mut a, &mut g, &bytes(2, 3 * UNIT + 5), 99).unwrap();
    assert_eq!(list(&mut a).0, []);
    drop(g);
    assert_eq!(workout(&mut a, 3, 10), Ok(3));
    let all = check(&mut a);
    assert_eq!(ids(&all), [2, 3]);
    assert_eq!((all[0].len as usize, is_cut(&all[0])), (3 * UNIT, true));
}

/// A cut part marked exported, and then one more of its marks reads: what was not copied is not
/// taken for copied.
#[test]
fn more_of_a_cut_part_than_was_exported_is_not_exported() {
    let (mut card, start) = cut_part(3 * UNIT + 1);
    card.sicken(start + 2, 30, Sick::Errors);
    let mut a = mount(card);
    let short = block_on(a.record(1)).unwrap().unwrap();
    assert_eq!(short.len as usize, 2 * UNIT);
    block_on(a.mark_exported(&short)).unwrap();
    let long = loop {
        let r = block_on(a.record(1)).unwrap().unwrap();
        if r.len > short.len {
            break r;
        }
        assert!(r.exported);
    };
    assert!(!long.exported);
    assert_eq!(block_on(a.mark_exported(&short)), Err(Error::Differs));
    block_on(a.mark_exported(&long)).unwrap();
    assert!(check(&mut mount(a.into_inner()))[0].exported);
}

/// A record of which nothing reads, among others, is not given up while a reader keeps it.
#[test]
fn what_is_pinned_is_not_given_up() {
    let mut card = filled();
    let [first, copy] = common::intents(SLOTS, 3);
    for at in [first, first + 1, copy] {
        card.kill(at);
    }
    let mut a = mount(card);
    let pin = a.pin(Who::Drive, 3).unwrap();
    let all = check_some(&mut a);
    assert_eq!(common::give_up(&mut a), Err(Error::Pinned));
    assert_eq!(check_some(&mut a), all);
    drop(pin);
    let _pin = a.pin(Who::Drive, 4).unwrap();
    assert_eq!(common::give_up(&mut a), Ok(1));
    assert_eq!(check(&mut a), all.0);
}

/// A part dropped before its first mark holds nothing, which does not say it was written over.
#[test]
fn a_part_with_no_mark_takes_no_older_record_with_it() {
    let mut a = mount(claimed());
    workout(&mut a, 1, 2 * UNIT).unwrap();
    open(&mut a, &mut { EMPTY }, 2).unwrap();
    workout(&mut a, 3, UNIT).unwrap();
    workout(&mut a, 4, UNIT).unwrap();
    let mut card = a.into_inner();
    let [first, copy] = common::intents(SLOTS, 4);
    for at in [DATA, first, first + 1, copy] {
        card.kill(at);
    }
    let (all, unread) = list(&mut mount(card));
    assert_eq!((ids(&all), unread), (vec![1, 3], vec![4]));
}

/// A cut part of any length of which neither intent nor commit reads: what it wrote over is not
/// listed, the rest is, and nothing is written until it is given up, which goes by the pins.
#[test]
fn a_cut_part_of_which_nothing_reads_is_given_up() {
    let mut a = mount(claimed());
    for id in 1..=5 {
        stream(&mut a, id, 100).unwrap();
    }
    workout(&mut a, 6, 20 * UNIT).unwrap();
    let parts = a.into_inner();
    for (chunks, n) in (1..30).flat_map(|chunks| (0..4).map(move |n| (chunks, n))) {
        let (finished, of_parts) = (n % 2 == 1, n / 2 == 1);
        let what = format!("{chunks} {finished} {of_parts}");
        let mut a = mount(if of_parts { parts.clone() } else { filled() });
        let before = check(&mut a);
        let mut units = EMPTY;
        let mut g = open(&mut a, &mut units, 9).unwrap();
        let _ = give(&mut a, &mut g, &bytes(9, chunks * UNIT + 1), UNIT);
        let seq = g.seq();
        if finished {
            block_on(a.close(&mut g, 1)).unwrap();
        }
        drop(g);
        let whole = check(&mut a);
        let mut card = a.into_inner();
        let [first, copy] = common::intents(SLOTS, seq);
        for at in [first, first + 1, copy] {
            card.kill(at);
        }
        let mut a = mount(card);
        let (all, unread) = check_some(&mut a);
        assert_eq!(unread, [seq], "{what}");
        assert!(ids(&before).ends_with(&ids(&all)), "{what}: {:?}", ids(&all));
        assert!(ids(&all).ends_with(&ids(&whole[..whole.len() - 1])), "{what}");
        assert_eq!(workout(&mut a, 10, 1), Err(Error::Unread), "{what}");
        let pin = a.pin(Who::Phone, all.first().map_or(seq, |r| r.seq)).unwrap();
        let refused = common::give_up(&mut a);
        assert!(matches!(refused, Ok(1) | Err(Error::Pinned)), "{what}: {refused:?}");
        assert!(check_some(&mut a).0.starts_with(&all), "{what}");
        drop(pin);
        if refused.is_err() {
            assert_eq!(common::give_up(&mut a), Ok(1), "{what}");
        }
        workout(&mut a, 10, 1).unwrap();
        let now = check(&mut a);
        assert_eq!(ids(&now).last(), Some(&10), "{what}");
        assert_eq!(check(&mut mount(a.into_inner())), now, "{what}");
    }
}

/// Pinned records stay, for a workout and for a part, across a mount, and go once they are not.
#[test]
fn a_pinned_record_stays_until_its_pin_goes() {
    let mut a = mount(filled());
    let all = check(&mut a);
    let first = all[0].seq;
    assert_eq!(block_on(async { a.pin(Who::Phone, 77).err() }), Some(Error::NoSuchRecord));
    let phone = a.pin(Who::Phone, first + 4).unwrap();
    assert_eq!(a.pin(Who::Phone, first).err(), Some(Error::InUse));
    let drive = a.pin(Who::Drive, first).unwrap();
    let mut units = EMPTY;
    assert_eq!(open(&mut a, &mut units, 9).map(drop), Err(Error::Pinned));
    assert_eq!(workout(&mut a, 9, 20 * UNIT), Err(Error::Pinned));
    let mut a = mount(a.into_inner());
    assert_eq!(open(&mut a, &mut units, 9).map(drop), Err(Error::Pinned));
    assert_eq!(check(&mut a), all, "nothing goes for what is refused");
    drop(drive);
    let given = bytes(9, 20 * UNIT);
    let mut g = open(&mut a, &mut units, 9).unwrap();
    let mut at = 0;
    let stopped = loop {
        match block_on(a.grow(&mut g, &given[at..given.len().min(at + 1000)])) {
            Ok(n) => at += n,
            Err(e) => break e,
        }
    };
    assert_eq!(stopped, Error::Pinned);
    assert_eq!(check(&mut a), all[4..]);
    // Cut there and mounted again, it has not reached what is pinned.
    assert_eq!(check(&mut mount(a.into_inner()))[..all.len() - 4], all[4..]);
    drop((g, phone));
}

#[test]
fn a_part_held_up_by_a_pin_goes_on_once_it_is_gone() {
    let mut a = mount(filled());
    let fifth = check(&mut a)[4].seq;
    let pin = a.pin(Who::Drive, fifth).unwrap();
    let given = bytes(9, 20 * UNIT);
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 9).unwrap();
    assert_eq!(give(&mut a, &mut g, &given, 1000), Err(Error::Pinned));
    let at = g.kept() as usize + UNIT;
    drop(pin);
    assert_eq!(give(&mut a, &mut g, &given[at..], 1000), Ok(given.len() - at));
    block_on(a.close(&mut g, 1)).unwrap();
    assert_eq!(check(&mut a).last().unwrap().len as usize, given.len());
}

/// Only a workout has one file whatever records it has.
#[test]
fn captures_of_one_start_are_each_a_file() {
    let mut a = mount(claimed());
    stream(&mut a, 1, 100).unwrap();
    stream(&mut a, 2, 100).unwrap();
    let all = check(&mut a);
    let start = |r: &Record| match r.what {
        What::Capture { capture, .. } => capture.start_utc,
        What::Workout { .. } => unreachable!(),
    };
    assert_eq!(start(&all[0]), start(&all[1]));
    let mut table = [File::default(); 4];
    assert_eq!(common::volume(&mut a, &mut table).unwrap().files(), 2);
}

/// Whatever is read off the drive stays as it was: what would write over it is refused, and what
/// goes in besides is not shown.
#[test]
fn the_drive_keeps_what_it_shows_and_lets_it_go_with_it() {
    let mut a = mount(claimed());
    workout(&mut a, 1, 5000).unwrap();
    stream(&mut a, 2, 17 * UNIT + 77).unwrap();
    workout(&mut a, 3, 10).unwrap();
    let mut table = [File::default(); 4];
    let volume = common::volume(&mut a, &mut table).unwrap();
    assert_eq!(common::volume(&mut a, &mut [File::EMPTY]).err(), Some(Error::InUse));
    assert_eq!(workout(&mut a, 4, 6 * UNIT), Err(Error::Pinned));
    workout(&mut a, 5, 100).unwrap();
    let mut a = mount(a.into_inner());
    assert_eq!(workout(&mut a, 4, 6 * UNIT), Err(Error::Pinned));
    let mut r = Reader { volume, archive: a };
    let (files, _) = r.files();
    let want = [
        ("2026-12-23-1530-workout-00000001.fit", 1, 5000),
        ("2026-12-23-1530-capture-2.bin", 2, 17 * UNIT + 77),
        ("2026-12-23-1530-workout-00000003.fit", 3, 10),
    ];
    assert_eq!(files.len(), want.len());
    for (name, id, len) in want {
        assert!(files.get(name) == Some(&bytes(id, len)), "{name} in {:?}", files.keys());
    }
    let Reader { volume, archive: mut a } = r;
    drop(volume);
    assert_eq!(workout(&mut a, 4, 6 * UNIT), Ok(5));
}

/// A table for fewer than are held keeps only those it has.
#[test]
fn the_drive_keeps_no_record_it_does_not_show() {
    let mut a = mount(filled());
    let newest = check(&mut a).last().copied().unwrap();
    let mut table = [File::EMPTY];
    let _volume = common::volume(&mut a, &mut table).unwrap();
    workout(&mut a, 9, 16 * UNIT).unwrap();
    assert_eq!(check(&mut a)[0], newest);
    let mut a = mount(claimed());
    let _volume = common::volume(&mut a, &mut []);
}

#[test]
fn what_is_being_written_is_not_room() {
    let mut a = mount(claimed());
    let mut units = EMPTY;
    let mut g = open(&mut a, &mut units, 1).unwrap();
    give(&mut a, &mut g, &bytes(1, 4 * UNIT + 1), 1000).unwrap();
    let room = common::room(&mut a).unwrap();
    assert_eq!((room.units, room.records), (UNITS - 5, SLOTS - 1));
    block_on(a.close(&mut g, 1)).unwrap();
    assert_eq!(common::room(&mut a).unwrap().units, UNITS - 6);
    common::export(&mut a, 1).unwrap();
    assert_eq!(common::room(&mut a).unwrap().units, UNITS);
}

/// An area claimed again under what is being written: it is told so, and writes nothing there.
#[test]
fn what_another_archive_took_the_place_of_is_lost() {
    let mut units = EMPTY;
    let mut a = mount(claimed());
    let mut g = open(&mut a, &mut units, 1).unwrap();
    give(&mut a, &mut g, &bytes(1, 4096), 4096).unwrap();
    let mut card = a.into_inner();
    claim(&mut card, PLACE, shape(), AreaId([4; 16])).unwrap();
    let mut a = mount(card);
    assert_eq!(block_on(a.grow(&mut g, &[1])), Err(Error::Lost));
    assert_eq!(block_on(a.close(&mut g, 1)), Err(Error::Lost));
    drop(g);
    assert_eq!(stream(&mut a, 1, 10), Ok(1));
    let mut unit = EMPTY[0];
    let (new, all) = new(2, 10);
    let mut d = block_on(async {
        let turn = a.turns().turn().await;
        a.draft(turn, &mut unit, new).await
    })
    .unwrap();
    let mut card = a.into_inner();
    claim(&mut card, PLACE, shape(), AreaId([5; 16])).unwrap();
    let mut a = mount(card);
    assert_eq!(block_on(a.write(&mut d, &all)), Err(Error::Lost));
    assert_eq!(block_on(a.verify(&mut d)), Err(Error::Lost));
    assert_eq!(block_on(a.commit(d)), Err(Error::Lost));
    assert_eq!(list(&mut a).0, []);
}

/// Another area's record may have the same number.
#[test]
fn a_draft_is_not_written_to_another_area() {
    let mut a = mount(claimed());
    let mut unit = EMPTY[0];
    let (new, all) = new(1, 10);
    let turn = block_on(a.turns().turn());
    let mut d = block_on(a.draft(turn, &mut unit, new)).unwrap();
    let mut card = claimed();
    claim(&mut card, PLACE, shape(), AreaId([5; 16])).unwrap();
    let mut other = block_on(Archive::mount(
        card,
        PLACE,
        shape().sectors(),
        Part::Mixed,
        wrist_archive::fake::turns(),
    ))
    .unwrap();
    workout(&mut other, 7, 10).unwrap();
    assert_eq!(block_on(other.write(&mut d, &all)), Err(Error::Lost));
    assert_eq!(block_on(a.write(&mut d, &all)), Ok(()));
}

/// What a test does next.
#[derive(Clone, Copy, Debug)]
enum Step {
    Workout(usize),
    Stream(usize),
    /// One that is dropped before it is closed.
    Dropped(usize),
    Pin(bool, usize),
    Unpin(bool),
    Export(usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (1usize..60_000).prop_map(Step::Workout),
        3 => (1usize..60_000).prop_map(Step::Stream),
        2 => (1usize..60_000).prop_map(Step::Dropped),
        1 => (any::<bool>(), 0usize..8).prop_map(|(who, n)| Step::Pin(who, n)),
        2 => any::<bool>().prop_map(Step::Unpin),
        1 => (0usize..8).prop_map(Step::Export),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// Records of any size and kind, cut anywhere: what was kept stays until it is the oldest and
    /// nothing pins it.
    #[test]
    fn any_history_holds_the_newest_whole(
        steps in prop::collection::vec(
            (step(), prop::option::of((0u32..80, 0usize..5)), any::<bool>()),
            1..30,
        ),
    ) {
        let mut a = mount(claimed());
        let mut pins = [None, None];
        let mut cuts = false;
        for (n, (step, cut, again)) in steps.into_iter().enumerate() {
            let id = n as u32 + 1;
            let (before, _) = check_some(&mut a);
            let mut card = a.into_inner();
            if let Some((at, tear)) = cut {
                card.cut_after(at, Tear::ALL[tear]);
            }
            a = mount(card);
            let mut marked = 0;
            let done = match step {
                Step::Workout(len) => workout(&mut a, id, len).map(drop),
                Step::Stream(len) => stream(&mut a, id, len).map(drop),
                Step::Dropped(len) => {
                    let mut units = EMPTY;
                    open(&mut a, &mut units, id).and_then(|mut g| {
                        let gave = give(&mut a, &mut g, &bytes(id, len), 900).map(drop);
                        marked = g.kept();
                        gave
                    })
                }
                Step::Pin(who, n) => {
                    if let Some(r) = before.get(n) {
                        let slot = &mut pins[usize::from(who)];
                        *slot = None;
                        let reader = if who { Who::Drive } else { Who::Phone };
                        *slot = Some((a.pin(reader, r.seq).unwrap(), r.seq));
                    }
                    Ok(())
                }
                Step::Unpin(who) => {
                    pins[usize::from(who)] = None;
                    Ok(())
                }
                Step::Export(n) => match before.get(n) {
                    Some(r) => block_on(a.mark_exported(r)),
                    None => Ok(()),
                },
            };
            let mut card = a.into_inner();
            let was_cut = card.power_on();
            prop_assert!(done.is_ok() || was_cut || done == Err(Error::Pinned), "{:?}", done);
            a = mount(card);
            if again {
                block_on(a.repair()).unwrap();
            }
            let (after, unread) = check_some(&mut a);
            // A workout is not known to be held by a commit torn.
            cuts |= was_cut;
            prop_assert!(unread.is_empty() || cuts, "{:?}", unread);
            let old: Vec<u32> = after.iter().map(|r| r.seq).filter(|s| before.iter().any(|b| b.seq == *s)).collect();
            let was: Vec<u32> = before.iter().map(|r| r.seq).collect();
            prop_assert!(was.ends_with(&old), "{:?} then {:?}", was, old);
            for (_, seq) in pins.iter().flatten() {
                prop_assert!(after.iter().any(|r| r.seq == *seq), "{} is pinned", seq);
            }
            let new = after.iter().find(|r| self::id(r) == id);
            match step {
                Step::Workout(len) if done.is_ok() => {
                    prop_assert_eq!(new.map(|r| r.len as usize), Some(len));
                }
                Step::Stream(len) if done.is_ok() => {
                    let r = new.unwrap();
                    // One at the end of the ring is as long as fits.
                    let whole = (r.len as usize).is_multiple_of(UNIT);
                    let part = whole && (8 * UNIT..len).contains(&(r.len as usize));
                    prop_assert!(!is_cut(r) && (r.len as usize == len || part), "{:?}", r);
                }
                Step::Dropped(_) => prop_assert!(new.map_or(0, |r| r.len) >= marked),
                _ => {}
            }
        }
    }
}

/// The units of a workout to write: one, as many as end where a part's marks go, or any.
fn units() -> impl Strategy<Value = usize> {
    prop_oneof![Just(1), Just(9), 1usize..12]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// A recording over workouts, cut in any write, and a sector dead that was among the last
    /// written before it: no workout is listed that the recording wrote over.
    #[test]
    fn a_cut_and_a_dead_sector_list_nothing_written_over(
        workouts in prop::collection::vec(units(), 1..9),
        chunks in 1usize..20,
        cut in 0u32..160,
        tear in prop_oneof![Just(Tear::Dead), prop::sample::select(&Tear::ALL[..])],
        (back, sector) in (0usize..3, 0u32..8),
    ) {
        let mut a = mount(claimed());
        for (id, units) in (1..).zip(&workouts) {
            let new = New { raw: Raw { len: 0, crc: 0 }, ..new(id, units * UNIT).0 };
            common::append(&mut a, new, &bytes(id, units * UNIT)).unwrap();
        }
        let mut card = a.into_inner();
        card.cut_after(cut, tear);
        a = mount(card);
        // Cut or not, the card has noted what it wrote over.
        let _ = stream(&mut a, 99, chunks * UNIT);
        let mut card = a.into_inner();
        card.power_on();
        let (at, sectors) = card.log[card.log.len() - 1 - back];
        card.kill(at + sector % sectors);
        list(&mut mount(card));
    }
}
