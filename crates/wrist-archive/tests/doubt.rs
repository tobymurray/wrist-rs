//! Sectors that do not read, for a while or for good: one hides at most the record it finished, stops
//! nothing, and never decides a write.

#![allow(clippy::cast_possible_truncation)]

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{claim, intents, list};
use embassy_futures::block_on;
use wrist_archive::fake::{FakeCard, Fault, Sick, Tear};
use wrist_archive::{
    look, Archive, AreaId, Card, Error, Facts, File, Found, Holds, Identity, Listed, New, Sector,
    Shape, Volume, SECTOR,
};
use wrist_flash::plan::crc32;

const PLACE: u32 = 409_600;
const AREA: AreaId = AreaId([3; 16]);
const SLOTS: u32 = 8;
const UNITS: u32 = 21;
const INDEX: u32 = 2048;
const DATA: u32 = INDEX + 5 * SLOTS;

fn shape() -> Shape {
    common::shape(SLOTS, UNITS)
}

/// What a test does to the reads of a [`Marginal`] card while an archive holds it.
#[derive(Debug, Default)]
struct Reads {
    /// A read that touches one of these fails.
    bad: Vec<u32>,
    /// Every other read fails, wherever it is.
    alternate: bool,
    count: u32,
}

/// A card whose reads fail as its [`Reads`] say, for as long as they say.
#[derive(Debug)]
struct Marginal {
    card: FakeCard,
    reads: Rc<RefCell<Reads>>,
}

impl Card for Marginal {
    type Error = Fault;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Fault> {
        let range = at..at + out.len() as u32;
        {
            let mut reads = self.reads.borrow_mut();
            reads.count += 1;
            if reads.alternate && reads.count % 2 == 1 {
                return Err(Fault::Failed);
            }
            if let Some(&bad) = reads.bad.iter().find(|bad| range.contains(bad)) {
                return Err(Fault::Unreadable(bad));
            }
        }
        self.card.read(at, out).await
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        self.card.write(at, data).await
    }
}

type Fake = Archive<Marginal>;

struct Made {
    new: New,
    fit: Vec<u8>,
    raw: Vec<u8>,
}

/// Workout `id`: three units.
fn made(id: u32) -> Made {
    let bytes = |n: usize, salt: u32| {
        (0..n)
            .map(|i| (i as u32 ^ id.wrapping_mul(0x9E37) ^ salt).to_le_bytes()[0] | 1)
            .collect::<Vec<u8>>()
    };
    let (fit, raw) = (bytes(5000, 0), bytes(160, 0x55));
    let identity = Identity {
        id,
        start_utc: 1_790_000_000 + id,
        zone_quarters: None,
        sport: 10,
        sub_sport: 26,
        channels: 1,
    };
    let new = New {
        identity,
        facts: Facts { duration: id * 3, laps: 1, heart_rate: None },
        fit_len: fit.len() as u32,
        raw_len: raw.len() as u32,
        raw_crc: crc32(&raw),
    };
    Made { new, fit, raw }
}

impl Made {
    fn bytes(&self) -> Vec<u8> {
        [&self.fit[..], &self.raw[..]].concat()
    }
}

fn append<C: Card>(a: &mut Archive<C>, id: u32) -> Result<u32, Error<C::Error>> {
    let m = made(id);
    common::append(a, m.new, &m.bytes())
}

fn holds<C: Card>(a: &mut Archive<C>, id: u32) -> Result<Holds, Error<C::Error>> {
    let new = made(id).new;
    block_on(a.holds(&new.identity, new.raw_len, new.raw_crc))
}

fn keep<C: Card>(a: &mut Archive<C>, id: u32) -> Result<u32, Error<C::Error>> {
    let m = made(id);
    common::keep(a, m.new, &m.bytes())
}

/// The workouts listed, each read whole and found its own.
fn ids<C: Card<Error = Fault>>(a: &mut Archive<C>) -> Vec<u32> {
    let all = list(a).0;
    for r in &all {
        let m = made(r.identity.id);
        for (raw, bytes) in [(false, &m.fit), (true, &m.raw)] {
            let mut out = vec![Sector::ZERO; bytes.len().div_ceil(SECTOR)];
            block_on(a.read(r, raw, 0, &mut out)).unwrap();
            let read: Vec<u8> = out.iter().flat_map(|s| s.0).take(bytes.len()).collect();
            assert!(read == *bytes, "record {} is workout {}'s", r.seq, r.identity.id);
        }
    }
    all.iter().map(|r| r.identity.id).collect()
}

/// A card holding workouts 1 to `n`.
fn card_of(n: u32) -> FakeCard {
    let mut card = FakeCard::new(shape().sectors());
    claim(&mut card, PLACE, shape(), AREA).unwrap();
    let mut a = block_on(Archive::mount(card, PLACE, shape().sectors())).unwrap();
    for id in 1..=n {
        append(&mut a, id).unwrap();
    }
    a.into_inner()
}

fn mount(card: FakeCard, reads: &Rc<RefCell<Reads>>) -> Result<Fake, Error<Fault>> {
    block_on(Archive::mount(Marginal { card, reads: reads.clone() }, PLACE, shape().sectors()))
}

fn slot(seq: u32) -> u32 {
    INDEX + 4 * (seq % SLOTS)
}

/// Every sector the index and the superblock have.
fn index() -> impl Iterator<Item = u32> + Clone {
    [0, 1024].into_iter().chain(INDEX..DATA)
}

/// Any one sector failing to read while a mount and an append are made, then reading again: the
/// append is made, and nothing goes but what it lets go anyway.
#[test]
fn a_sector_that_fails_for_a_while_loses_and_refuses_nothing() {
    for n in [1, 3, 7, 8, 13, 20] {
        let card = card_of(n);
        let reads = Rc::<RefCell<Reads>>::default();
        let mut whole = mount(card.clone(), &reads).unwrap();
        append(&mut whole, n + 1).unwrap();
        let after = ids(&mut whole);
        for at in index() {
            let what = format!("{n} appended, {at} unreadable");
            let (first, copy) = (intents(SLOTS, n + 1)[0], intents(SLOTS, n + 1)[1]);
            // These are written and read back: with them failing still, the append must fail.
            let written = [first, first + 1, copy].contains(&at);
            reads.borrow_mut().bad = vec![at];
            let mut a = mount(card.clone(), &reads).unwrap();
            if written {
                let refused = append(&mut a, n + 1);
                assert_eq!(refused, Err(Error::Card(Fault::Unreadable(at))), "{what}");
                reads.borrow_mut().bad.clear();
            }
            keep(&mut a, n + 1).unwrap();
            reads.borrow_mut().bad.clear();
            // An append refused at its commit left its record's place taken.
            let listed = ids(&mut mount(a.into_inner().card, &reads).unwrap());
            if [first, copy].contains(&at) || !written {
                assert!(after.ends_with(&listed) && listed.last() == after.last(), "{what}");
            }
            assert!(written || listed == after, "{what}");
        }
    }
}

/// Any one sector of the index dead, over two more laps with a mount before each: nothing is ever
/// refused, and what is held is what it would have been, but for the record whose commit it was.
#[test]
fn a_dead_sector_never_stops_the_archive() {
    let reads = Rc::<RefCell<Reads>>::default();
    for n in [0, 1, 5, 8, 11] {
        for at in index() {
            let what = format!("{n} appended, {at} dead");
            let mut good = card_of(n);
            let mut card = good.clone();
            card.kill(at);
            for id in n + 1..=n + 17 {
                let mut a = mount(good, &reads).unwrap();
                keep(&mut a, id).unwrap();
                let expected = ids(&mut a);
                good = a.into_inner().card;
                let mut a = mount(card, &reads).unwrap();
                assert_eq!(keep(&mut a, id), Ok(id), "{what}, {id}");
                let unread = list(&mut a).1;
                let mut listed = ids(&mut a);
                listed.extend(&unread);
                listed.sort_unstable();
                assert_eq!(listed, expected, "{what}, {id}");
                let finished = unread.iter().map(|&seq| slot(seq) + 1).collect::<Vec<_>>();
                assert!(finished.is_empty() || finished == [at], "{what}, {id}: {unread:?}");
                card = a.into_inner().card;
            }
        }
    }
}

/// A cut in each write an append makes to the index, then any sector of it dead: what the cut left
/// half written is made whole by the next append, so nothing is refused.
#[test]
fn a_dead_sector_after_a_cut_was_recovered_from_never_stops_the_archive() {
    let reads = Rc::<RefCell<Reads>>::default();
    let n = 7;
    {
        let card = card_of(n);
        for (call, tear) in (0..5).flat_map(|call| Tear::ALL.map(|tear| (call, tear))) {
            let mut cut = card.clone();
            cut.cut_in_call(call, vec![(0, tear)]);
            let mut a = mount(cut, &reads).unwrap();
            assert!(append(&mut a, n + 1).is_err());
            let mut cut = a.into_inner().card;
            assert!(cut.power_on());
            let mut a = mount(cut, &reads).unwrap();
            keep(&mut a, n + 1).unwrap();
            let cut = a.into_inner().card;
            for at in index() {
                let what = format!("{n} appended, call {call} cut {tear:?}, then {at} dead");
                let mut card = cut.clone();
                card.kill(at);
                for id in n + 2..=n + 11 {
                    let mut a = mount(card, &reads).unwrap();
                    keep(&mut a, id).unwrap_or_else(|e| panic!("{what}, {id}: {e:?}"));
                    assert_eq!(ids(&mut a).last(), Some(&id), "{what}");
                    card = a.into_inner().card;
                }
            }
        }
    }
}

/// Both copies of the next record's intent and its commit dead: there may be one, so nothing is
/// written on a guess, all else that is held is listed, and it goes on once one of them reads.
#[test]
fn a_next_record_of_which_nothing_reads_refuses_and_loses_nothing() {
    for n in [3, 7, 12] {
        let reads = Rc::<RefCell<Reads>>::default();
        let card = card_of(n);
        let writes = card.writes;
        let mut held = ids(&mut mount(card.clone(), &reads).unwrap());
        // The record a lap before has the same three sectors.
        held.retain(|id| id + SLOTS != n + 1);
        let [first, copy] = intents(SLOTS, n + 1);
        reads.borrow_mut().bad = vec![first, first + 1, copy];
        let mut a = mount(card, &reads).unwrap();
        for _ in 0..2 {
            assert_eq!(ids(&mut a), held);
            assert_eq!(keep(&mut a, n + 1), Err(Error::Unread));
            assert_eq!(block_on(a.repair()), Err(Error::Unread));
            assert_eq!(block_on(a.mark_exported(n)), Err(Error::Unread));
            a = mount(a.into_inner().card, &reads).unwrap();
        }
        assert_eq!(a.into_inner().card.writes, writes);
        let mut a = mount(card_of(n), &reads).unwrap();
        reads.borrow_mut().bad.clear();
        assert_eq!(keep(&mut a, n + 1), Ok(n + 1));
    }
}

/// An append cut anywhere and then one or both copies of its intent dead: the next is kept, what
/// the first wrote over is no longer listed, and nothing else goes.
#[test]
fn a_cut_append_whose_intent_then_dies_stops_nothing_and_leaves_only_whole_records() {
    let reads = Rc::<RefCell<Reads>>::default();
    for n in [0, 3, 6, 7, 12] {
        let whole = card_of(n);
        let before = ids(&mut mount(whole.clone(), &reads).unwrap());
        for (after, tear) in (0..30).flat_map(|w| Tear::ALL.map(|tear| (w, tear))) {
            let mut card = whole.clone();
            card.cut_after(after, tear);
            let mut a = mount(card, &reads).unwrap();
            let kept = append(&mut a, n + 1).is_ok();
            let mut cut = a.into_inner().card;
            cut.power_on();
            let [first, copy] = intents(SLOTS, n + 1);
            for dead in [vec![first], vec![copy], vec![first, copy]] {
                let what = format!("{n} appended, {after} {tear:?}, {dead:?}");
                let mut card = cut.clone();
                for &at in &dead {
                    card.kill(at);
                }
                let mut a = mount(card, &reads).unwrap();
                if kept {
                    assert_eq!(ids(&mut a).contains(&(n + 1)), dead.len() == 1, "{what}");
                    continue;
                }
                // The commit was the sector the cut spoiled: nothing says what the record was.
                let commit = cut.sector(first + 1);
                let torn = commit[508..] != crc32(&commit[..508]).to_le_bytes();
                if dead.len() == 2 && commit != [0; SECTOR] && (torn || !cut.reads_at(first + 1)) {
                    assert_eq!(append(&mut a, n + 2), Err(Error::Unread), "{what}");
                    continue;
                }
                for id in n + 2..=n + 5 {
                    append(&mut a, id).unwrap_or_else(|e| panic!("{what}: {e:?}"));
                    let now = ids(&mut a);
                    assert_eq!(now.last(), Some(&id), "{what}");
                    let old: Vec<u32> = now.into_iter().filter(|&id| id <= n).collect();
                    assert!(before.ends_with(&old), "{what}");
                    // The next lets go what the first did, or the units after it.
                    assert!(old.len() + (id - n) as usize + 1 >= before.len().min(6), "{what}");
                    a = mount(a.into_inner().card, &reads).unwrap();
                }
            }
        }
    }
}

/// Another activity with the same quad-words is not the one held, whether or not that one reads.
#[test]
fn a_workout_is_held_by_its_identity() {
    let reads = Rc::<RefCell<Reads>>::default();
    for dead in [false, true] {
        let mut card = card_of(3);
        if dead {
            card.kill(slot(2) + 1);
        }
        let mut a = mount(card, &reads).unwrap();
        let mut new = made(2).new;
        new.identity.start_utc += 1;
        let held = block_on(a.holds(&new.identity, new.raw_len, new.raw_crc));
        assert!(matches!(held, Ok(Holds::No)), "{held:?}");
    }
}

/// A mark a lap old is not the new record's.
#[test]
fn an_exported_mark_goes_with_its_record() {
    let mut a = block_on(Archive::mount(card_of(1), PLACE, shape().sectors())).unwrap();
    block_on(a.mark_exported(1)).unwrap();
    for id in 2..=SLOTS + 1 {
        append(&mut a, id).unwrap();
    }
    assert!(!block_on(a.record(SLOTS + 1)).unwrap().unwrap().exported);
}

/// A record may take every unit there is, and no more.
#[test]
fn a_record_may_fill_the_area() {
    for (units, ok) in [(UNITS, true), (UNITS + 1, false)] {
        let bytes = vec![7; 4096 * units as usize];
        let mut new = made(1).new;
        (new.fit_len, new.raw_len) = (4096 * (units - 1), 4096);
        new.raw_crc = crc32(&bytes[..4096]);
        let mut a = block_on(Archive::mount(card_of(3), PLACE, shape().sectors())).unwrap();
        let done = common::append(&mut a, new, &bytes);
        assert_eq!(done, if ok { Ok(4) } else { Err(Error::TooLarge) });
        assert_eq!(list(&mut a).0.len(), if ok { 1 } else { 3 });
    }
}

/// Two whole copies of the superblock that name different archives: the first is believed, and the
/// other made the same.
#[test]
fn a_superblock_that_disagrees_with_the_first_is_rewritten() {
    let mut card = card_of(2);
    let other = common::superblock([4; 16], PLACE, shape().sectors(), SLOTS);
    block_on(card.write(1024, &[other])).unwrap();
    let mut a = block_on(Archive::mount(card, PLACE, shape().sectors())).unwrap();
    assert_eq!(a.area(), AREA);
    assert_eq!(block_on(a.repair()), Ok(true));
    let card = a.into_inner();
    assert_eq!(card.sector(0), card.sector(1024));
}

/// The same, the first longer than the next: of what it wrote over, the next would let go only some.
#[test]
fn what_a_long_cut_append_wrote_over_is_let_go_by_a_short_one() {
    let reads = Rc::<RefCell<Reads>>::default();
    let (mut went, mut stayed) = (0, 0);
    for n in 5..=20 {
        let whole = card_of(n);
        let before = ids(&mut mount(whole.clone(), &reads).unwrap());
        for units in [6, 9, 12] {
            let bytes = vec![0xA5; 4096 * units as usize];
            let (fit, raw) = bytes.split_at(4096 * (units as usize - 1));
            let mut new = made(n + 1).new;
            (new.fit_len, new.raw_len) = (fit.len() as u32, 4096);
            new.raw_crc = crc32(raw);
            for data in 0..=units {
                let mut card = whole.clone();
                card.cut_in_call(2 + data, vec![(0, Tear::Old)]);
                let mut a = mount(card, &reads).unwrap();
                assert!(common::append(&mut a, new, &bytes).is_err());
                let mut card = a.into_inner().card;
                card.power_on();
                for at in intents(SLOTS, n + 1) {
                    card.kill(at);
                }
                let mut a = mount(card, &reads).unwrap();
                let what = format!("{n} appended, {data} of {units} units");
                assert_eq!(append(&mut a, n + 2), Ok(n + 1), "{what}");
                // Each listed is read, and is what it was.
                let now = ids(&mut a);
                assert_eq!(now.last(), Some(&(n + 2)), "{what}");
                assert!(before.ends_with(&now[..now.len() - 1]), "{what}");
                let mut plain = mount(whole.clone(), &reads).unwrap();
                append(&mut plain, n + 2).unwrap();
                let least = ids(&mut plain).len();
                assert!(now.len() == least || data > 0, "{what}: {now:?}");
                went += u32::from(now.len() < least);
                stayed += u32::from(now.len() == least);
            }
        }
    }
    assert!(went > 50 && stayed > 50, "{went} {stayed}");
}

/// Both copies of a held record's intent dead: its commit says where it is and that it is another
/// workout, so those after it are kept, it goes in its turn, and it is not kept again itself.
#[test]
fn a_held_intent_lost_twice_stops_nothing() {
    let reads = Rc::<RefCell<Reads>>::default();
    for n in [3u32, 7, 12] {
        for seq in n.saturating_sub(5).max(1)..=n {
            let what = format!("{n} appended, {seq}'s dead");
            let mut card = card_of(n);
            for at in intents(SLOTS, seq) {
                card.kill(at);
            }
            let mut a = mount(card, &reads).unwrap();
            assert_eq!(list(&mut a).1, [seq], "{what}");
            assert_eq!(holds(&mut a, seq), Err(Error::Unread), "{what}");
            for id in n + 1..=n + 10 {
                assert_eq!(keep(&mut a, id), Ok(id), "{what}, {id}");
                assert_eq!(ids(&mut a).last(), Some(&id), "{what}");
                a = mount(a.into_inner().card, &reads).unwrap();
            }
            assert_eq!(list(&mut a).1, [], "{what}");
        }
    }
}

/// Two writes in turn that fail, the second with the power or without, and no mount between: a
/// retry does not spoil the one copy the first left, and the archive goes on.
#[test]
fn a_retry_that_fails_too_never_stops_the_archive() {
    let reads = Rc::<RefCell<Reads>>::default();
    for n in [0, 3, 7, 12] {
        let card = card_of(n);
        for (first, tear) in (0..3).flat_map(|call| Tear::ALL.map(|tear| (call, tear))) {
            for (second, tear2) in (0..4).flat_map(|call| Tear::ALL.map(|tear| (call, tear))) {
                for off in [false, true] {
                    let what = format!("{n} appended, {first} {tear:?}, {second} {tear2:?}, {off}");
                    let mut card = card.clone();
                    card.fail_call(first, vec![(0, tear)]);
                    let faults = Rc::new(RefCell::new(card));
                    let mut a =
                        block_on(Archive::mount(Lent(faults.clone()), PLACE, shape().sectors()))
                            .unwrap();
                    let before = ids(&mut a);
                    assert!(append(&mut a, n + 1).is_err(), "{what}");
                    let ends = vec![(0, tear2)];
                    if off {
                        faults.borrow_mut().cut_in_call(second, ends);
                    } else {
                        faults.borrow_mut().fail_call(second, ends);
                    }
                    // A copy that will not be written again stops nothing.
                    let kept = append(&mut a, n + 1).is_ok();
                    assert!(!(kept && off), "{what}");
                    faults.borrow_mut().power_on();
                    let mut a = mount(faults.borrow().clone(), &reads).unwrap();
                    let mut now = ids(&mut a);
                    assert!(!kept || now.pop() == Some(n + 1), "{what}");
                    assert!(before.ends_with(&now), "{what}");
                    for id in n + 1..=n + 3 {
                        keep(&mut a, id).unwrap_or_else(|e| panic!("{what}: {e:?}"));
                        assert_eq!(ids(&mut a).last(), Some(&id), "{what}");
                    }
                }
            }
        }
    }
}

/// A card a test keeps a hold of while an archive has it.
#[derive(Debug)]
struct Lent(Rc<RefCell<FakeCard>>);

impl Card for Lent {
    type Error = Fault;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Fault> {
        let mut card = self.0.replace(FakeCard::new(0));
        let done = card.read(at, out).await;
        self.0.replace(card);
        done
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        let mut card = self.0.replace(FakeCard::new(0));
        let done = card.write(at, data).await;
        self.0.replace(card);
        done
    }
}

/// A claim cut at its last write leaves one copy of the superblock: the first append makes the
/// other, so what is archived then outlives either.
#[test]
fn an_append_makes_up_for_a_superblock_a_cut_left_alone() {
    let reads = Rc::<RefCell<Reads>>::default();
    let whole = card_of(0);
    for tear in [Tear::Old, Tear::Half, Tear::Noise, Tear::Dead] {
        for dead in [0, 1024] {
            let mut card = FakeCard::new(shape().sectors());
            card.cut_after(whole.writes - 1, tear);
            assert!(claim(&mut card, PLACE, shape(), AREA).is_err());
            assert!(card.power_on());
            let mut a = mount(card, &reads).unwrap();
            append(&mut a, 1).unwrap();
            let mut card = a.into_inner().card;
            card.kill(dead);
            assert_eq!(ids(&mut mount(card, &reads).unwrap()), [1], "{tear:?}, {dead}");
        }
    }
}

/// With one copy of the superblock blank and the other unreadable, there may be an archive: it is
/// not said to be another's, or none.
#[test]
fn an_area_whose_superblock_does_not_read_is_not_said_to_be_free() {
    for (blank, dead) in [(0, 1024), (1024, 0)] {
        let mut card = card_of(2);
        block_on(card.write(blank, &[Sector::ZERO])).unwrap();
        card.kill(dead);
        assert_eq!(block_on(look(&mut card, PLACE, shape().sectors())), Ok(Found::Unread));
        let mounted = block_on(Archive::mount(&mut card, PLACE, shape().sectors())).map(|_| ());
        assert_eq!(mounted, Err(Error::Unread));
        claim(&mut card, PLACE, shape(), AREA).unwrap();
    }
}

#[test]
fn reads_that_fail_alternately_let_go_only_what_a_retry_does() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut a = mount(card_of(7), &reads).unwrap();
    for first in [false, true] {
        *reads.borrow_mut() =
            Reads { alternate: true, count: u32::from(first), ..Reads::default() };
        assert!(append(&mut a, 8).is_err());
    }
    reads.borrow_mut().alternate = false;
    let mut a = mount(a.into_inner().card, &reads).unwrap();
    let listed = ids(&mut a);
    assert!([1, 2, 3, 4, 5, 6, 7].ends_with(&listed) && listed.len() >= 5, "{listed:?}");
    keep(&mut a, 8).unwrap();
    assert!(ids(&mut a).ends_with(&[4, 5, 6, 7, 8]));
}

/// A held record that does not read is told from one there never was, and from one let go, and is
/// there again once it reads.
#[test]
fn a_record_that_does_not_read_is_not_said_to_be_gone() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut a = mount(card_of(9), &reads).unwrap();
    assert_eq!(block_on(a.record(77)), Ok(None));
    assert_eq!(block_on(a.record(1)), Ok(None));
    let whole = block_on(a.record(5)).unwrap().unwrap();
    for bad in [vec![slot(5) + 1], intents(SLOTS, 5).to_vec()] {
        reads.borrow_mut().bad = bad;
        assert_eq!(block_on(a.record(5)), Err(Error::Unread));
        assert_eq!(block_on(a.next(4)), Ok(Some(Listed::Unread(5))));
        assert_eq!(block_on(a.mark_exported(5)), Err(Error::Unread));
        assert_eq!(list(&mut a).1, [5]);
        reads.borrow_mut().bad.clear();
        assert_eq!(block_on(a.record(5)), Ok(Some(whole)));
        assert_eq!(block_on(a.next(4)), Ok(Some(Listed::Record(whole))));
    }
    // A mark that does not read is none: its file is offered again, and not let go unasked.
    block_on(a.mark_exported(5)).unwrap();
    reads.borrow_mut().bad = vec![slot(5) + 2];
    assert_eq!(block_on(a.record(5)), Ok(Some(whole)));
}

/// The commit of the newest torn by a cut so that it says nothing, at each mount: the workout is not
/// kept twice, those after it are kept, and its own commit is written again as it was.
#[test]
fn a_commit_torn_by_a_cut_is_written_again_and_holds_up_nothing() {
    let mut whole = block_on(Archive::mount(card_of(3), PLACE, shape().sectors())).unwrap();
    append(&mut whole, 4).unwrap();
    let whole = whole.into_inner();
    let calls = whole.calls - card_of(3).calls;
    for tear in [Tear::Half, Tear::Noise, Tear::Dead] {
        for later in [false, true] {
            let mut card = card_of(3);
            card.cut_in_call(calls - 1, vec![(0, tear)]);
            let reads = Rc::<RefCell<Reads>>::default();
            let mut a = mount(card, &reads).unwrap();
            assert_eq!(append(&mut a, 4), Err(Error::Card(Fault::Off)));
            let mut card = a.into_inner().card;
            assert!(card.power_on());
            let mut a = mount(card, &reads).unwrap();
            assert_eq!(holds(&mut a, 4), Ok(Holds::Unread(4)));
            assert_eq!((ids(&mut a), list(&mut a).1), (vec![1, 2, 3], vec![4]));
            if later {
                assert_eq!(keep(&mut a, 5), Ok(5), "another workout is not held up");
            }
            assert_eq!(keep(&mut a, 4), Ok(4));
            let expected: &[u32] = if later { &[1, 2, 3, 4, 5] } else { &[1, 2, 3, 4] };
            assert_eq!(ids(&mut a), expected);
            let card = a.into_inner().card;
            assert_eq!(card.sector(slot(4) + 1), whole.sector(slot(4) + 1), "byte for byte");
        }
    }
}

/// The workout of a record whose commit does not read, rendered otherwise since: it is not taken
/// for what the record holds, and goes in again.
#[test]
fn a_record_that_does_not_read_is_not_confirmed_with_other_bytes() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(3);
    card.kill(slot(3) + 1);
    for spoil in 0..3 {
        let mut a = mount(card.clone(), &reads).unwrap();
        let m = made(3);
        let (mut new, mut bytes) = (m.new, m.bytes());
        match spoil {
            // Another byte, a length of as many units, and one of more.
            0 => bytes[100] ^= 1,
            1 => {
                new.fit_len += 1;
                bytes.insert(5000, 1);
            }
            _ => {
                new.fit_len += 4096;
                bytes.splice(5000..5000, [1; 4096]);
            }
        }
        let writes = a.into_inner().card.writes;
        a = mount(card.clone(), &reads).unwrap();
        assert_eq!(common::confirm(&mut a, 3, new, &bytes), Err(Error::Differs), "{spoil}");
        assert_eq!(common::confirm(&mut a, 77, new, &bytes), Err(Error::NoSuchRecord));
        let card = a.into_inner().card;
        assert_eq!(card.writes, writes);
        let mut a = mount(card, &reads).unwrap();
        assert_eq!(common::keep(&mut a, new, &bytes), Ok(4));
        assert_eq!(list(&mut a).1, [3]);
        assert_eq!(common::keep(&mut a, new, &bytes), Ok(4), "once");
    }
}

/// Neither the commit nor a sector of the data reads: what cannot be confirmed goes in again, but not
/// for a card that is away.
#[test]
fn a_record_whose_data_does_not_read_either_is_kept_again() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(3);
    card.kill(slot(3) + 1);
    card.kill(DATA + 8 * 7 + 3);
    let mut a = mount(card, &reads).unwrap();
    assert_eq!(keep(&mut a, 3), Ok(4));
    assert_eq!(ids(&mut a), [1, 2, 3]);
    let m = made(3);
    let mut card = card_of(3);
    card.kill(slot(3) + 1);
    let card = Rc::new(RefCell::new(card));
    let mut a = block_on(Archive::mount(Lent(card.clone()), PLACE, shape().sectors())).unwrap();
    let mut unit = [Sector::ZERO; 8];
    let refused = block_on(async {
        let mut w = a.confirm(&mut unit, 3, m.new).await?;
        w.write(&m.bytes()).await?;
        card.borrow_mut().vanish(4);
        w.finish().await
    });
    assert_eq!(refused, Err(Error::Card(Fault::Failed)));
}

/// A write to the index that fails with the power on, each way it can end, and the workout tried
/// again: with no mount between and with one, nothing is lost and nothing held twice.
#[test]
fn a_failed_write_is_tried_again_with_or_without_a_mount() {
    let reads = Rc::<RefCell<Reads>>::default();
    for n in [3, 7, 12] {
        let mut whole = mount(card_of(n), &reads).unwrap();
        let before = ids(&mut whole);
        append(&mut whole, n + 1).unwrap();
        let after = ids(&mut whole);
        for (call, tear) in (0..5).flat_map(|call| Tear::ALL.map(|tear| (call, tear))) {
            for again in [false, true] {
                let what = format!("{n} appended, call {call} {tear:?}, mounted again: {again}");
                let mut card = card_of(n);
                card.fail_call(call, vec![(0, tear)]);
                let mut a = mount(card, &reads).unwrap();
                assert_eq!(append(&mut a, n + 1), Err(Error::Card(Fault::Failed)), "{what}");
                let now = ids(&mut a);
                assert!(before.ends_with(&now), "{what}: {now:?}");
                if again {
                    a = mount(a.into_inner().card, &reads).unwrap();
                }
                keep(&mut a, n + 1).unwrap();
                let now = ids(&mut a);
                assert!(after.ends_with(&now) && now.last() == Some(&(n + 1)), "{what}: {now:?}");
                assert_eq!(ids(&mut mount(a.into_inner().card, &reads).unwrap()), now, "{what}");
            }
        }
    }
}

/// Another owner's boot sector in the area's first sector, a superblock left further in, and the
/// first sector unreadable for a while: it is not written, and nothing is once it reads.
#[test]
fn another_owners_first_sector_is_not_written_for_failing_to_read_for_a_while() {
    let mut card = card_of(1);
    let mut boot = Sector([0x11; SECTOR]);
    boot.0[510..].copy_from_slice(&[0x55, 0xAA]);
    block_on(card.write(0, &[boot])).unwrap();
    let writes = card.writes;
    let reads = Rc::<RefCell<Reads>>::default();
    assert_eq!(mount(card.clone(), &reads).unwrap_err(), Error::Unclaimed);
    reads.borrow_mut().bad = vec![0];
    let mut a = mount(card, &reads).unwrap();
    assert_eq!(ids(&mut a), [1]);
    assert_eq!(block_on(a.repair()), Ok(false));
    reads.borrow_mut().bad.clear();
    assert_eq!(block_on(a.repair()), Err(Error::Unclaimed));
    assert_eq!(append(&mut a, 2), Err(Error::Unclaimed));
    assert_eq!(block_on(a.mark_exported(1)), Err(Error::Unclaimed));
    assert_eq!(holds(&mut a, 1), Err(Error::Unclaimed));
    let card = a.into_inner().card;
    assert_eq!((card.sector(0), card.writes), (boot.0, writes));
}

/// The same, with the first sector dead for good and more of the other owner's beside it: nothing is
/// written there.
#[test]
fn another_owners_area_is_not_written_while_its_first_sector_does_not_read() {
    for beside in [1, 6, 63] {
        let mut card = card_of(1);
        block_on(card.write(beside, &[Sector([0x11; SECTOR])])).unwrap();
        card.kill(0);
        let writes = card.writes;
        let reads = Rc::<RefCell<Reads>>::default();
        let mut a = mount(card, &reads).unwrap();
        assert_eq!(append(&mut a, 2), Err(Error::Unclaimed));
        assert_eq!(block_on(a.repair()), Err(Error::Unclaimed));
        assert_eq!(a.into_inner().card.writes, writes);
    }
}

/// One sector dead for good, a copy of the superblock or any sector of the index: all but the
/// record it finished is listed, read and shown as a drive, the area is not one to claim, and only
/// marking that record fails.
#[test]
fn a_sector_dead_for_good_hides_only_the_record_it_finished() {
    for at in index() {
        let what = format!("{at} dead");
        let mut card = card_of(7);
        card.kill(at);
        assert_eq!(block_on(look(&mut card, PLACE, shape().sectors())), Ok(Found::Archive(AREA)));
        let reads = Rc::<RefCell<Reads>>::default();
        let mut a = mount(card, &reads).unwrap();
        let hidden = (1..=7).find(|&seq| slot(seq) + 1 == at);
        let listed: Vec<u32> = (1..=7).filter(|&id| Some(id) != hidden).collect();
        assert_eq!(ids(&mut a), listed, "{what}");
        assert_eq!(list(&mut a).1, Vec::from_iter(hidden), "{what}");
        block_on(a.room()).unwrap();
        let mut table = [File::default(); 8];
        let volume = block_on(Volume::open(&mut a, &mut table, |_, _| "row")).unwrap();
        assert_eq!(volume.files(), listed.len(), "{what}");
        let mut out = [Sector::ZERO];
        for sector in 0..volume.sectors() {
            block_on(volume.read(&mut a, sector, &mut out)).unwrap();
        }
        for id in 1..=7 {
            let marked = block_on(a.mark_exported(id));
            assert_eq!(marked, if hidden == Some(id) { Err(Error::Unread) } else { Ok(()) });
        }
        // The first sector may be another owner's while it does not read; the rest are written.
        let twice = at == 1024 || intents(SLOTS, 7).contains(&at);
        assert_eq!(block_on(a.repair()), Ok(twice), "{what}");
        assert!(!twice || a.into_inner().card.reads_at(at), "{what}");
    }
}

/// Something done to a card.
type Harm = Box<dyn Fn(&mut FakeCard)>;

/// The superblock, or all of a slot, fails to read for a few reads from a mount on, or the card
/// is away for a few: the workout is kept once it reads, and nothing else goes.
#[test]
fn a_fault_that_clears_is_followed_by_an_append_that_loses_nothing() {
    let card = card_of(7);
    let reads = Rc::<RefCell<Reads>>::default();
    let mut whole = mount(card.clone(), &reads).unwrap();
    append(&mut whole, 8).unwrap();
    let after = ids(&mut whole);
    assert_eq!(after, [2, 3, 4, 5, 6, 7, 8]);
    let places = [0..1, 1024..1025].into_iter().chain((0..SLOTS).map(|s| slot(s)..slot(s) + 4));
    let mut faults: Vec<Harm> = Vec::new();
    for place in places {
        for times in 1..=4 {
            let place = place.clone();
            faults.push(Box::new(move |card| {
                place.clone().for_each(|at| card.sicken(at, times, Sick::Errors));
            }));
        }
    }
    for calls in [1, 2, 3, 5, 9, 30] {
        faults.push(Box::new(move |card| card.vanish(calls)));
    }
    for fault in faults {
        let mut card = card.clone();
        fault(&mut card);
        // As the watch does: the archive read afresh after an error, and the workout kept.
        let mut passes = 0;
        let kept = loop {
            passes += 1;
            assert!(passes < 40, "never kept");
            let mut a = match block_on(Archive::mount(&mut card, PLACE, shape().sectors())) {
                Ok(a) => a,
                Err(e) => {
                    assert!(matches!(e, Error::Card(_)), "{e:?}");
                    continue;
                }
            };
            match keep(&mut a, 8) {
                Ok(seq) => break seq,
                Err(e) => assert!(matches!(e, Error::Card(_)), "{e:?}"),
            }
        };
        // With every sector reading again, so that none is only hidden.
        for at in (0..DATA).chain([1024]) {
            card.sicken(at, 0, Sick::Errors);
        }
        let listed =
            ids(&mut block_on(Archive::mount(&mut card, PLACE, shape().sectors())).unwrap());
        assert_eq!((kept, listed), (8, after.clone()));
    }
}
