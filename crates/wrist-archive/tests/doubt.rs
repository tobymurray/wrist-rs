//! Sectors that do not read, for a while or for good: one hides at most the record it finished, stops
//! nothing, and never decides a write.

#![allow(clippy::cast_possible_truncation)]

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{claim, intents, list, Workout as _};
use embassy_futures::block_on;
use wrist_archive::fake::{FakeCard, Fault, Sick, Tear};
use wrist_archive::{
    look, Archive, AreaId, Card, Error, Facts, File, Found, Holds, Listed, New, Raw, Sector, Shape,
    SECTOR,
};
use wrist_flash::plan::crc32;
use wrist_workout::format::Channels;
use wrist_workout::{Header, Nonce};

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
    /// A write that touches one of these fails, and leaves what was there.
    stuck: Vec<u32>,
    /// Every other read fails, wherever it is.
    alternate: bool,
    count: u32,
}

/// A card whose reads fail as its [`Reads`] say, for as long as they say.
#[derive(Debug, Clone)]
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
        let range = at..at + data.len() as u32;
        if self.reads.borrow().stuck.iter().any(|stuck| range.contains(stuck)) {
            return Err(Fault::Failed);
        }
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
    let header = Header {
        nonce: Nonce::new(id).unwrap(),
        start_utc: 1_790_000_000 + id,
        zone_quarters: None,
        sport: 10,
        sub_sport: 26,
        channels: Channels::from_bits(1),
    };
    let new = New {
        header,
        facts: Facts { duration: id * 3, laps: 1, heart_rate: None },
        fit_len: fit.len() as u32,
        raw: Raw { len: raw.len() as u32, crc: crc32(&raw) },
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
    common::holds(a, new.header)
}

fn keep<C: Card>(a: &mut Archive<C>, id: u32) -> Result<u32, Error<C::Error>> {
    let m = made(id);
    common::keep(a, m.new, &m.bytes())
}

/// The workouts listed, each read whole and found its own.
fn ids<C: Card<Error = Fault>>(a: &mut Archive<C>) -> Vec<u32> {
    let all = list(a).0;
    for r in &all {
        let m = made(r.header().nonce.get());
        for (raw, bytes) in [(false, &m.fit), (true, &m.raw)] {
            let mut out = vec![Sector::ZERO; bytes.len().div_ceil(SECTOR)];
            block_on(a.read(r, raw, 0, &mut out)).unwrap();
            let read: Vec<u8> = out.iter().flat_map(|s| s.0).take(bytes.len()).collect();
            assert!(read == *bytes, "record {} is workout {}'s", r.seq, r.header().nonce.get());
        }
    }
    all.iter().map(|r| r.header().nonce.get()).collect()
}

/// A card holding workouts 1 to `n`.
fn card_of(n: u32) -> FakeCard {
    let mut card = FakeCard::new(shape().sectors());
    claim(&mut card, PLACE, shape(), AREA).unwrap();
    let mut a = common::mount(card, PLACE, shape().sectors()).unwrap();
    for id in 1..=n {
        append(&mut a, id).unwrap();
    }
    a.into_inner()
}

fn mount(card: FakeCard, reads: &Rc<RefCell<Reads>>) -> Result<Fake, Error<Fault>> {
    common::mount(Marginal { card, reads: reads.clone() }, PLACE, shape().sectors())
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
            // These are written and read back: with them failing still, the append must fail. The
            // intent's first copy need not be.
            let written = [first + 1, copy].contains(&at);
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
            if copy == at || !written {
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
            assert_eq!(common::export(&mut a, n), Err(Error::Unread));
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
                // What is listed before anything is written is whole, if its data reads.
                if tear != Tear::Dead {
                    let mut listed = ids(&mut a);
                    listed.retain(|&id| id <= n);
                    assert!(before.ends_with(&listed), "{what}");
                }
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

/// An activity of the same nonce and another start is not the one held, whether or not that one
/// reads.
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
        new.header.start_utc += 1;
        let held = common::holds(&mut a, new.header);
        assert!(matches!(held, Ok(Holds::No)), "{held:?}");
    }
}

/// A mark a lap old is not the new record's.
#[test]
fn an_exported_mark_goes_with_its_record() {
    let mut a = common::mount(card_of(1), PLACE, shape().sectors()).unwrap();
    common::export(&mut a, 1).unwrap();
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
        new.fit_len = 4096 * (units - 1);
        new.raw = Raw { len: 4096, crc: crc32(&bytes[..4096]) };
        let mut a = common::mount(card_of(3), PLACE, shape().sectors()).unwrap();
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
    card.plant(1024, &[other]).unwrap();
    let mut a = common::mount(card, PLACE, shape().sectors()).unwrap();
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
            new.fit_len = fit.len() as u32;
            new.raw = Raw { len: 4096, crc: crc32(raw) };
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

/// Both copies of a held record's intent dead: its commit says where it is and which workout it is,
/// so those after it are kept, it goes in its turn, and it is not kept again itself.
#[test]
fn a_held_intent_lost_twice_stops_nothing() {
    let reads = Rc::<RefCell<Reads>>::default();
    for n in [3u32, 7, 12] {
        for seq in n.saturating_sub(5).max(1)..=n {
            let what = format!("{n} appended, {seq}'s dead");
            let mut a = mount(card_of(n), &reads).unwrap();
            if seq % 2 == 0 {
                common::export(&mut a, seq).unwrap();
            }
            let whole = holds(&mut a, seq);
            assert!(matches!(whole, Ok(Holds::Record(r)) if r.exported == (seq % 2 == 0)));
            let mut card = a.into_inner().card;
            for at in intents(SLOTS, seq) {
                card.kill(at);
            }
            let mut a = mount(card, &reads).unwrap();
            assert_eq!(list(&mut a).1, [seq], "{what}");
            assert_eq!(holds(&mut a, seq), whole, "{what}");
            let mut new = made(seq).new;
            new.header.nonce = Nonce::new(100 + seq).unwrap();
            let other = common::holds(&mut a, new.header);
            assert_eq!(other, Ok(Holds::No), "{what}");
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
                        common::mount(Lent(faults.clone()), PLACE, shape().sectors()).unwrap();
                    let before = ids(&mut a);
                    if append(&mut a, n + 1).is_ok() {
                        assert_eq!(first, 0, "{what}");
                        continue;
                    }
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
        card.plant(blank, &[Sector::ZERO]).unwrap();
        card.kill(dead);
        assert_eq!(block_on(look(&mut card, PLACE, shape().sectors())), Ok(Found::Unread));
        let mounted = common::mount(&mut card, PLACE, shape().sectors()).map(|_| ());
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
        let named = block_on(a.header(5)).unwrap();
        assert_eq!(common::next(&mut a, 4), Ok(Some(Listed::Unread(5, named))));
        assert_eq!(common::export(&mut a, 5), Err(Error::Unread));
        assert_eq!(list(&mut a).1, [5]);
        reads.borrow_mut().bad.clear();
        assert_eq!(block_on(a.record(5)), Ok(Some(whole)));
        assert_eq!(common::next(&mut a, 4), Ok(Some(Listed::Record(whole))));
    }
    // A mark that does not read is none: its file is offered again, and not let go unasked.
    common::export(&mut a, 5).unwrap();
    reads.borrow_mut().bad = vec![slot(5) + 2];
    assert_eq!(block_on(a.record(5)), Ok(Some(whole)));
}

/// The commit of the newest torn by a cut so that it says nothing, at each mount: the workout is not
/// kept twice, those after it are kept, and its own commit is written again as it was.
#[test]
fn a_commit_torn_by_a_cut_is_written_again_and_holds_up_nothing() {
    let mut whole = common::mount(card_of(3), PLACE, shape().sectors()).unwrap();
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
    let mut a = common::mount(Lent(card.clone()), PLACE, shape().sectors()).unwrap();
    let mut unit = [Sector::ZERO; 8];
    let refused = block_on(async {
        let turn = a.turns().turn().await;
        let mut d = a.confirm(turn, &mut unit, 3, m.new).await?;
        a.write(&mut d, &m.bytes()).await?;
        card.borrow_mut().vanish(4);
        common::finish(&mut a, d, &[]).await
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
                if call == 0 && !matches!(tear, Tear::Old | Tear::New) {
                    // The intent's other copy serves.
                    assert_eq!(append(&mut a, n + 1), Ok(n + 1), "{what}");
                } else {
                    let failed = append(&mut a, n + 1);
                    assert_eq!(failed, Err(Error::Card(Fault::Failed)), "{what}");
                    let now = ids(&mut a);
                    assert!(before.ends_with(&now), "{what}: {now:?}");
                }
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
    card.plant(0, &[boot]).unwrap();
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
    assert_eq!(common::export(&mut a, 1), Err(Error::Unclaimed));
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
        card.plant(beside, &[Sector([0x11; SECTOR])]).unwrap();
        card.kill(0);
        let writes = card.writes;
        let reads = Rc::<RefCell<Reads>>::default();
        assert_eq!(block_on(look(&mut card, PLACE, shape().sectors())), Ok(Found::Other));
        assert_eq!(mount(card.clone(), &reads).unwrap_err(), Error::Unclaimed);
        assert_eq!(card.writes, writes);
        // Written by the other owner without a boot sector's mark, it reads.
        card.plant(0, &[Sector([0x22; SECTOR])]).unwrap();
        assert_eq!(block_on(look(&mut card, PLACE, shape().sectors())), Ok(Found::Other));
        claim(&mut card, PLACE, shape(), AREA).unwrap();
    }
}

/// The first sector fails for a while from a mount on, and the other owner wrote beside it since:
/// the archive that was mounted writes nothing.
#[test]
fn an_area_taken_while_mounted_with_its_first_sector_unread_is_not_written() {
    let reads = Rc::<RefCell<Reads>>::default();
    reads.borrow_mut().bad = vec![0];
    let card = Rc::new(RefCell::new(card_of(1)));
    let lent = Lent(card.clone());
    card.borrow_mut().kill(0);
    let mut a = common::mount(lent, PLACE, shape().sectors()).unwrap();
    card.borrow_mut().plant(6, &[Sector([0x11; SECTOR])]).unwrap();
    let writes = card.borrow().writes;
    assert_eq!(append(&mut a, 2), Err(Error::Unclaimed));
    assert_eq!(block_on(a.repair()), Err(Error::Unclaimed));
    assert_eq!(card.borrow().writes, writes);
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
        common::room(&mut a).unwrap();
        let mut table = [File::default(); 8];
        let volume = common::volume(&mut a, &mut table).unwrap();
        assert_eq!(volume.files(), listed.len(), "{what}");
        let mut out = [Sector::ZERO];
        for sector in 0..volume.sectors() {
            block_on(volume.read(&mut a, sector, &mut out)).unwrap();
        }
        for id in 1..=7 {
            let marked = common::export(&mut a, id);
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
            let mut a = match common::mount(&mut card, PLACE, shape().sectors()) {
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
        let listed = ids(&mut common::mount(&mut card, PLACE, shape().sectors()).unwrap());
        assert_eq!((kept, listed), (8, after.clone()));
    }
}

/// Any one sector, the data's too, that does not read even once it is written, for two laps, or takes
/// no write either and then reads as it was, or takes none and reads: each workout is kept, though
/// perhaps not where it was tried first, and what is held is whole. A slot's first sector that goes on
/// reading as another record's is left out: an append there is refused.
#[test]
fn a_sector_that_never_holds_a_write_stops_nothing() {
    let reads = Rc::<RefCell<Reads>>::default();
    for at in [0, 1024].into_iter().chain(INDEX..common::end(SLOTS, UNITS)) {
        let first = (0..SLOTS).any(|seq| slot(seq) == at);
        for (bad, stuck) in [(true, false), (true, true), (false, true)] {
            for again in [false, true] {
                if !bad && first {
                    continue;
                }
                *reads.borrow_mut() = Reads::default();
                let mut a = mount(card_of(5), &reads).unwrap();
                reads.borrow_mut().bad = if bad { vec![at] } else { vec![] };
                reads.borrow_mut().stuck = if stuck { vec![at] } else { vec![] };
                let last = 6 + 2 * SLOTS;
                for id in 6..=last {
                    let what = format!("{at} {bad} {stuck}, workout {id}, mounted again: {again}");
                    let tries = (0..4).take_while(|_| keep(&mut a, id).is_err()).count();
                    assert!(tries < 4, "{what}");
                    if again {
                        a = mount(a.into_inner().card, &reads).unwrap();
                    }
                    let held = list(&mut a).0;
                    assert_eq!(held.last().map(|r| r.header().nonce.get()), Some(id), "{what}");
                }
                *reads.borrow_mut() = Reads::default();
                let mut a = mount(a.into_inner().card, &reads).unwrap();
                assert_eq!(ids(&mut a).last(), Some(&last), "{at} {bad} {stuck}");
                let newest = list(&mut a).0.last().unwrap().seq;
                assert_eq!(keep(&mut a, last + 1), Ok(newest + 1), "{at} {bad} {stuck}");
                assert!(ids(&mut a).ends_with(&[last, last + 1]), "{at} {bad} {stuck}");
            }
        }
    }
}

/// A finished record the first copy of whose intent took no write, and reads again as a lap ago's or
/// blank, and whose other copy does not read: it is not said to be gone, and nothing goes for it.
#[test]
fn a_finished_record_beside_an_old_intent_is_not_said_to_be_gone() {
    let reads = Rc::<RefCell<Reads>>::default();
    for n in [1, 7, 11] {
        let [first, copy] = intents(SLOTS, n);
        let mut a = mount(card_of(n - 1), &reads).unwrap();
        *reads.borrow_mut() = Reads { bad: vec![first], stuck: vec![first], ..Reads::default() };
        assert_eq!(append(&mut a, n), Ok(n));
        *reads.borrow_mut() = Reads { bad: vec![copy], ..Reads::default() };
        let mut a = mount(a.into_inner().card, &reads).unwrap();
        assert_eq!(block_on(a.record(n)), Err(Error::Unread), "{n}");
        assert_eq!(list(&mut a).1, [n], "{n}");
        assert!(matches!(holds(&mut a, n), Ok(Holds::Record(r)) if r.seq == n), "{n}");
        assert_eq!(append(&mut a, n + 1), Ok(n + 1), "{n}");
        reads.borrow_mut().bad.clear();
        assert!(ids(&mut a).ends_with(&[n, n + 1]), "{n}");
    }
}

/// An intent whose write was reported to have failed, and another workout's then given the same
/// number, which that sector does not take: it is refused, not kept where no list finds it.
#[test]
fn a_number_tried_twice_is_not_taken_beside_the_first_ones_intent() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(3);
    card.fail_call(0, vec![(0, Tear::New)]);
    let mut a = mount(card, &reads).unwrap();
    assert_eq!(append(&mut a, 100), Err(Error::Card(Fault::Failed)));
    reads.borrow_mut().stuck = vec![slot(4)];
    assert_eq!(append(&mut a, 4), Err(Error::Card(Fault::Failed)));
    reads.borrow_mut().stuck.clear();
    assert_eq!(append(&mut a, 4), Ok(4));
    assert_eq!(ids(&mut a), [1, 2, 3, 4]);
}

/// Any one sector a claim writes that does not read even then: but for the superblock's two the area
/// is claimed and keeps workouts, and is the same archive once the sector reads as it was. For those
/// the claim fails, and what was held is there when the sector reads again.
#[test]
fn a_claim_needs_no_sector_but_the_superblocks() {
    let reads = Rc::<RefCell<Reads>>::default();
    let area = AreaId([4; 16]);
    for at in (1..64).chain(INDEX..DATA) {
        *reads.borrow_mut() = Reads { bad: vec![at], stuck: vec![at], ..Reads::default() };
        let mut card = Marginal { card: card_of(3), reads: reads.clone() };
        claim(&mut card, PLACE, shape(), area).unwrap();
        let mut a = mount(card.card, &reads).unwrap();
        assert_eq!((a.area(), list(&mut a)), (area, (vec![], vec![])), "{at}");
        assert!((0..3).any(|_| keep(&mut a, 1).is_ok()), "{at}");
        *reads.borrow_mut() = Reads::default();
        let mut a = mount(a.into_inner().card, &reads).unwrap();
        assert_eq!((a.area(), ids(&mut a)), (area, vec![1]), "{at}");
    }
    for at in [0, 1024] {
        for bad in [vec![at], vec![]] {
            *reads.borrow_mut() = Reads { bad, stuck: vec![at], ..Reads::default() };
            let mut card = Marginal { card: card_of(3), reads: reads.clone() };
            claim(&mut card, PLACE, shape(), area).unwrap_err();
            *reads.borrow_mut() = Reads::default();
            assert_eq!(ids(&mut mount(card.card, &reads).unwrap()), [1, 2, 3], "{at}");
        }
    }
}

/// The slot the first record goes in has a copy a lap old of its intent, and later the other does not
/// read: that lap is not taken for the newest.
#[test]
fn an_old_copy_in_the_first_slot_does_not_hide_a_lap() {
    const MANY: u32 = 16;
    let shape = common::shape(MANY, 80);
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = FakeCard::new(shape.sectors());
    claim(&mut card, PLACE, shape, AREA).unwrap();
    let mount =
        |card| common::mount(Marginal { card, reads: reads.clone() }, PLACE, shape.sectors());
    let mut a = mount(card).unwrap();
    for id in 1..=MANY {
        append(&mut a, id).unwrap();
    }
    let [first, copy] = intents(MANY, MANY + 1);
    reads.borrow_mut().stuck = vec![copy];
    assert!(append(&mut a, MANY + 1).is_err());
    append(&mut a, MANY + 2).unwrap();
    reads.borrow_mut().stuck.clear();
    for id in MANY + 3..=MANY + 10 {
        append(&mut a, id).unwrap();
    }
    let before = ids(&mut a);
    reads.borrow_mut().bad = vec![first];
    let mut a = mount(a.into_inner().card).unwrap();
    assert_eq!(ids(&mut a), before);
    assert_eq!(append(&mut a, MANY + 11), Ok(MANY + 11));
}

/// The write of the last unit of a record's data fails: finishing it then writes it again.
#[test]
fn a_record_whose_last_write_failed_can_be_finished() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut a = mount(card_of(1), &reads).unwrap();
    let (mut new, bytes) = (made(2).new, vec![7; 2 * 4096]);
    new.fit_len = 4096;
    new.raw = Raw { len: 4096, crc: crc32(&bytes[4096..]) };
    let mut unit = [Sector::ZERO; 8];
    let kept = block_on(async {
        let turn = a.turns().turn().await;
        let mut d = a.draft(turn, &mut unit, new).await?;
        a.write(&mut d, &bytes[..8000]).await?;
        reads.borrow_mut().stuck = (DATA..shape().sectors()).collect();
        assert_eq!(a.write(&mut d, &bytes[8000..]).await, Err(Error::Card(Fault::Failed)));
        reads.borrow_mut().stuck.clear();
        common::finish(&mut a, d, &[]).await
    });
    assert_eq!(kept, Ok(2));
    let r = list(&mut a).0[1];
    let mut out = [Sector::ZERO; 8];
    block_on(a.read(&r, true, 0, &mut out)).unwrap();
    assert!(out.iter().all(|s| s.0 == [7; SECTOR]));
}

/// A commit that did not read, and does again before its workout is confirmed, is not written: a
/// cut could spoil it.
#[test]
fn a_commit_that_reads_again_is_not_written_over() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut a = mount(card_of(3), &reads).unwrap();
    reads.borrow_mut().bad = vec![slot(3) + 1];
    assert_eq!(holds(&mut a, 3), Ok(Holds::Unread(3)));
    reads.borrow_mut().bad.clear();
    let (m, writes) = (made(3), card_of(3).writes);
    assert_eq!(common::confirm(&mut a, 3, m.new, &m.bytes()), Ok(3));
    assert_eq!(a.into_inner().card.writes, writes);
}

/// A mounted archive says what a mount would of an area no copy of whose superblock says anything.
#[test]
fn a_superblock_that_stops_saying_so_is_unread_to_a_mounted_archive_too() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(1);
    card.kill(1024);
    let card = Rc::new(RefCell::new(card));
    let mut a = common::mount(Lent(card.clone()), PLACE, shape().sectors()).unwrap();
    card.borrow_mut().spoil(0);
    assert_eq!(mount(card.borrow().clone(), &reads).unwrap_err(), Error::Unread);
    let writes = card.borrow().writes;
    assert_eq!(append(&mut a, 2), Err(Error::Unread));
    // It may be another owner's by now.
    for at in [slot(1), slot(1) + 1, intents(SLOTS, 1)[1]] {
        card.borrow_mut().kill(at);
    }
    assert_eq!(common::give_up(&mut a), Err(Error::Unread));
    assert_eq!(card.borrow().writes, writes);
}

/// A copy of the newest intent that takes no write does not keep the superblock from being made
/// whole.
#[test]
fn a_repair_makes_whole_what_it_can() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(1);
    card.spoil(1024);
    card.spoil(intents(SLOTS, 1)[1]);
    reads.borrow_mut().stuck = vec![intents(SLOTS, 1)[1]];
    let mut a = mount(card, &reads).unwrap();
    assert_eq!(block_on(a.repair()), Err(Error::Card(Fault::Failed)));
    let card = a.into_inner().card;
    assert_eq!(card.sector(0), card.sector(1024));
}

/// None of the newest record's three sectors reads: it is listed as one that does not, not said to
/// be gone.
#[test]
fn a_newest_record_of_which_nothing_reads_is_not_said_to_be_gone() {
    let reads = Rc::<RefCell<Reads>>::default();
    for n in [1, 7, 12] {
        reads.borrow_mut().bad.clear();
        let card = card_of(n);
        let [first, copy] = intents(SLOTS, n);
        reads.borrow_mut().bad = vec![first, first + 1, copy];
        let mut a = mount(card, &reads).unwrap();
        assert_eq!(block_on(a.record(n)), Err(Error::Unread), "{n}");
        assert_eq!(block_on(a.record(n + 1)), Ok(None), "{n}");
        assert_eq!(list(&mut a).1, [n], "{n}");
        reads.borrow_mut().bad.clear();
        assert_eq!(ids(&mut a).last(), Some(&n), "{n}");
    }
}

/// The newest record's three sectors failing for any few reads each from a mount on: it is not
/// written over, nor its number given to another.
#[test]
fn a_newest_record_that_reads_again_during_a_mount_is_not_lost() {
    let reads = Rc::<RefCell<Reads>>::default();
    let whole = card_of(7);
    let [first, copy] = intents(SLOTS, 7);
    for times in 0..9 * 9 * 9 {
        let mut card = whole.clone();
        card.sicken(first, times % 9, Sick::Errors);
        card.sicken(first + 1, times / 9 % 9, Sick::Errors);
        card.sicken(copy, times / 81, Sick::Errors);
        let mut a = mount(card, &reads).unwrap();
        let mut tries = 0;
        while let Err(e) = keep(&mut a, 8) {
            tries += 1;
            assert!(e == Error::Unread && tries < 40, "{times}: {e:?}");
        }
        let mut card = a.into_inner().card;
        for at in [first, first + 1, copy] {
            card.sicken(at, 0, Sick::Errors);
        }
        assert!(ids(&mut mount(card, &reads).unwrap()).ends_with(&[7, 8]), "{times}");
    }
}

/// Records of which nothing reads, the next one's place among them, stop what would write until
/// they are given up: then all else that is held stays, and no number is used twice.
#[test]
fn what_does_not_read_can_be_given_up() {
    for n in [1, 5, 7, 12] {
        for lost in
            [vec![n], vec![n + 1], vec![n, n + 1], vec![n.max(5) - 4], vec![n.max(5) - 4, n]]
        {
            let what = format!("{n} appended, {lost:?} dead");
            let reads = Rc::<RefCell<Reads>>::default();
            let mut card = card_of(n);
            let before = ids(&mut mount(card.clone(), &reads).unwrap());
            for at in lost.iter().flat_map(|&seq| {
                let [first, copy] = intents(SLOTS, seq);
                [first, first + 1, copy]
            }) {
                card.kill(at);
            }
            let mut a = mount(card, &reads).unwrap();
            assert_eq!(keep(&mut a, n + 1), Err(Error::Unread), "{what}");
            let gone = common::give_up(&mut a).unwrap();
            assert!(gone > 0, "{what}");
            assert_eq!(list(&mut a).1, [], "{what}");
            for again in [false, true] {
                if again {
                    a = mount(a.into_inner().card, &reads).unwrap();
                }
                let id = n + 1 + u32::from(again);
                assert!(keep(&mut a, id).unwrap() > n, "{what}");
            }
            assert_eq!(common::give_up(&mut a), Ok(0), "{what}");
            let now = ids(&mut a);
            let old: Vec<u32> =
                before.into_iter().filter(|id| !lost.contains(id) && now.contains(id)).collect();
            assert!(now.ends_with(&[n + 1, n + 2]) && now.starts_with(&old), "{what}: {now:?}");
            assert_eq!(now.len(), old.len() + 2, "{what}");
        }
    }
}

/// An append cut in its data, both copies of its intent then dead, and a sector of the oldest record's
/// data too: whether that was written over does not read, and it stops nothing.
#[test]
fn data_that_does_not_read_stops_no_append_after_a_cut_one() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(3);
    for at in [&intents(SLOTS, 4)[..], &[DATA + 3]].concat() {
        card.kill(at);
    }
    let mut a = mount(card, &reads).unwrap();
    assert_eq!(append(&mut a, 4), Ok(4));
    assert_eq!(list(&mut a).0.len(), 4);
}

/// An append cut at any sector of the data it writes over the oldest record, which does not read
/// after, and both copies of its intent then dead: the old record's file is not read whole with the
/// other's bytes in it, and the next append lets it go.
#[test]
fn a_file_written_over_does_not_read_as_whole() {
    let reads = Rc::<RefCell<Reads>>::default();
    let (whole, old) = (card_of(7), made(1));
    for written in 0..UNITS / 7 * 8 {
        let mut card = whole.clone();
        card.cut_after(2 + written, Tear::Dead);
        let mut a = mount(card, &reads).unwrap();
        assert!(append(&mut a, 8).is_err());
        let mut card = a.into_inner().card;
        card.power_on();
        assert!(!card.reads_at(DATA + written));
        for at in intents(SLOTS, 8) {
            card.kill(at);
        }
        let mut a = mount(card, &reads).unwrap();
        if let Some(r) = block_on(a.record(1)).unwrap() {
            let mut file = vec![0; old.fit.len()];
            let read = block_on(a.read_at(&r, 0, &mut file));
            assert_eq!(read, Err(Error::Unread), "{written} sectors written");
        }
        assert_eq!(append(&mut a, 8), Ok(8));
        let mut a = mount(a.into_inner().card, &reads).unwrap();
        assert_eq!(ids(&mut a), [2, 3, 4, 5, 6, 7, 8]);
    }
}

/// An append cut before its data, both copies of its intent then dead, and a sector of the oldest
/// record past its file: that is still held, and its file reads.
#[test]
fn a_file_before_a_sector_that_does_not_read_is_kept() {
    let reads = Rc::<RefCell<Reads>>::default();
    let old = made(1);
    for dead in (old.fit.len().div_ceil(SECTOR) as u32)..UNITS / 7 * 8 {
        let mut card = card_of(7);
        card.cut_in_call(2, vec![]);
        let mut a = mount(card, &reads).unwrap();
        assert!(append(&mut a, 8).is_err());
        let mut card = a.into_inner().card;
        card.power_on();
        for at in [&intents(SLOTS, 8)[..], &[DATA + dead]].concat() {
            card.kill(at);
        }
        let mut a = mount(card, &reads).unwrap();
        let r = block_on(a.record(1)).unwrap().unwrap();
        let mut file = vec![0; old.fit.len()];
        assert_eq!(block_on(a.read_at(&r, 0, &mut file)), Ok(file.len()));
        assert!(file == old.fit, "sector {dead} dead");
    }
}

/// Both copies of the intent of a record that was never finished dead, with newer ones held: it held
/// nothing, and is not listed.
#[test]
fn a_record_never_finished_is_not_listed_with_its_intent_dead() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(3);
    card.cut_in_call(3, vec![]);
    let mut a = mount(card, &reads).unwrap();
    assert!(append(&mut a, 4).is_err());
    let mut card = a.into_inner().card;
    card.power_on();
    let mut a = mount(card, &reads).unwrap();
    append(&mut a, 5).unwrap();
    let mut card = a.into_inner().card;
    for at in intents(SLOTS, 4) {
        card.kill(at);
    }
    let mut a = mount(card, &reads).unwrap();
    assert_eq!((ids(&mut a), list(&mut a).1), (vec![1, 2, 3, 5], vec![]));
    assert_eq!(block_on(a.record(4)), Ok(None));
}

/// A sector of the oldest record's data fails one read, as a mount asks whether a cut append wrote
/// over it: the mount fails, and the next does not list what was written over.
#[test]
fn data_that_fails_one_read_is_asked_again_and_not_held_whole() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(7);
    card.cut_in_call(4, vec![]);
    let mut a = mount(card, &reads).unwrap();
    assert!(append(&mut a, 8).is_err());
    let mut card = a.into_inner().card;
    card.power_on();
    for at in intents(SLOTS, 8) {
        card.kill(at);
    }
    let whole = ids(&mut mount(card.clone(), &reads).unwrap());
    assert_eq!(whole, [2, 3, 4, 5, 6, 7]);
    // Its first sector is read before, for a capture's mark.
    card.sicken(DATA + 1, 1, Sick::Errors);
    let failed = mount(card.clone(), &reads).unwrap_err();
    assert_eq!(failed, Error::Card(Fault::Unreadable(DATA + 1)));
}

/// A next record whose intent does not read at the mount, never finished by its commit; that then
/// does not read either: nothing is written on what it said before.
#[test]
fn a_commit_that_stops_reading_after_the_mount_stops_a_write() {
    let reads = Rc::<RefCell<Reads>>::default();
    let card = card_of(3);
    let [first, copy] = intents(SLOTS, 4);
    reads.borrow_mut().bad = vec![first, copy];
    let mut a = mount(card, &reads).unwrap();
    assert_eq!(list(&mut a).1, []);
    reads.borrow_mut().bad.push(first + 1);
    assert_eq!(append(&mut a, 4), Err(Error::Unread));
    assert_eq!(list(&mut a).1, [4]);
}

/// A confirmed record's commit takes the second write, or the power goes at it: it is not said to
/// differ.
#[test]
fn a_commit_that_takes_a_second_write_is_confirmed() {
    let reads = Rc::<RefCell<Reads>>::default();
    let m = made(3);
    let mut card = card_of(3);
    card.kill(slot(3) + 1);
    for off in [false, true] {
        let mut card = card.clone();
        if off {
            card.cut_in_call(0, vec![(0, Tear::Dead)]);
        } else {
            card.fail_call(0, vec![(0, Tear::Dead)]);
        }
        let mut a = mount(card, &reads).unwrap();
        let done = common::confirm(&mut a, 3, m.new, &m.bytes());
        assert_eq!(done, if off { Err(Error::Card(Fault::Off)) } else { Ok(3) });
    }
}

/// The newest record has only the second copy of its intent, the first being its slot's of a lap
/// ago, and nothing reads of the one before it: it is the newest still.
#[test]
fn a_newest_record_with_one_copy_is_found_past_one_that_does_not_read() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut a = mount(card_of(10), &reads).unwrap();
    let first = intents(SLOTS, 11)[0];
    *reads.borrow_mut() = Reads { bad: vec![first], stuck: vec![first], ..Reads::default() };
    append(&mut a, 11).unwrap();
    *reads.borrow_mut() = Reads::default();
    let mut card = a.into_inner().card;
    let [first, copy] = intents(SLOTS, 10);
    for at in [first, first + 1, copy] {
        card.kill(at);
    }
    let mut a = mount(card, &reads).unwrap();
    assert_eq!((ids(&mut a).last(), list(&mut a).1), (Some(&11), vec![10]));
}

/// The first sector and one beside it dead: the rest beside is blank, so it is the archive's.
#[test]
fn a_dead_sector_beside_a_dead_first_one_says_nothing() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(1);
    card.kill(0);
    card.kill(5);
    assert_eq!(ids(&mut mount(card, &reads).unwrap()), [1]);
}

/// A sector of the index that takes no write and holds a record's: the area is not claimed.
#[test]
fn a_claim_that_leaves_a_sector_of_the_old_index_fails() {
    let reads = Rc::<RefCell<Reads>>::default();
    for at in [INDEX, INDEX + 1, INDEX + 4] {
        reads.borrow_mut().stuck = vec![at];
        let mut card = Marginal { card: card_of(8), reads: reads.clone() };
        claim(&mut card, PLACE, shape(), AREA).unwrap_err();
    }
}

/// One that takes no write and is blank, among others that are not: it is.
#[test]
fn a_blank_sector_that_takes_no_write_stops_no_claim() {
    let reads = Rc::<RefCell<Reads>>::default();
    for at in [INDEX + 2, INDEX + 3] {
        reads.borrow_mut().stuck = vec![at];
        let mut card = Marginal { card: card_of(8), reads: reads.clone() };
        assert_eq!(claim(&mut card, PLACE, shape(), AREA), Ok(()), "{at}");
    }
}

/// The first copy of an intent failed its write and the second served: a repair writes the first.
#[test]
fn a_copy_of_the_intent_that_failed_is_mended_after() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(3);
    card.fail_call(0, vec![(0, Tear::Noise)]);
    let mut a = mount(card, &reads).unwrap();
    assert_eq!(append(&mut a, 4), Ok(4));
    assert_eq!(block_on(a.repair()), Ok(true));
    assert_eq!(block_on(a.repair()), Ok(false));
    let card = a.into_inner().card;
    let [first, copy] = intents(SLOTS, 4);
    assert_eq!(card.sector(first), card.sector(copy));
}

/// Giving up the newest place cut at any write: its number is not given to a workout after.
#[test]
fn a_number_given_up_is_not_used_though_a_cut_came() {
    let reads = Rc::<RefCell<Reads>>::default();
    for (call, tear) in (0..3).flat_map(|call| Tear::ALL.map(|tear| (call, tear))) {
        let mut card = card_of(3);
        let [first, copy] = intents(SLOTS, 4);
        for at in [first, first + 1, copy] {
            card.kill(at);
        }
        card.cut_in_call(call, vec![(0, tear)]);
        let mut a = mount(card, &reads).unwrap();
        common::give_up(&mut a).unwrap_err();
        let mut card = a.into_inner().card;
        assert!(card.power_on());
        let mut a = mount(card, &reads).unwrap();
        if call > 0 {
            assert_eq!(list(&mut a).1, [], "{call} {tear:?}");
        }
        common::give_up(&mut a).unwrap();
        assert!(keep(&mut a, 4).unwrap() > 4, "{call} {tear:?}");
    }
}

/// A commit of the same number under another intent is not the record's: confirming writes its own.
#[test]
fn a_commit_of_another_intent_is_written_over() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(3);
    let other = common::commit(AREA.0, 3, &Sector([9; SECTOR]), (6, 3), 1, (5000, 160));
    card.plant(slot(3) + 1, &[other]).unwrap();
    let mut a = mount(card, &reads).unwrap();
    let m = made(3);
    assert_eq!(common::confirm(&mut a, 3, m.new, &m.bytes()), Ok(3));
    assert_eq!(ids(&mut a), [1, 2, 3]);
}

/// A number tried for one workout, then for another when its first sector neither reads nor takes a
/// write; that sector then reads as the first try left it. The second is held, or if it was cut, what
/// it let go is not listed.
#[test]
fn a_number_tried_twice_is_the_second_workouts() {
    let reads = Rc::<RefCell<Reads>>::default();
    for n in [3, 7, 10] {
        let first = slot(n + 1);
        for cut in [false, true] {
            let mut card = card_of(n);
            card.cut_in_call(0, vec![(0, Tear::New)]);
            let mut a = mount(card, &reads).unwrap();
            assert!(append(&mut a, 100).is_err());
            let mut card = a.into_inner().card;
            card.power_on();
            *reads.borrow_mut() =
                Reads { bad: vec![first], stuck: vec![first], ..Reads::default() };
            let mut a = mount(card, &reads).unwrap();
            let m = made(n + 1);
            let mut new = m.new;
            if cut {
                new.fit_len += 1;
                assert_eq!(common::append(&mut a, new, &m.bytes()), Err(Error::Length));
            } else {
                assert_eq!(append(&mut a, n + 1), Ok(n + 1));
            }
            *reads.borrow_mut() = Reads::default();
            for repair in [false, true] {
                if repair {
                    assert_eq!(block_on(a.repair()), Ok(true));
                }
                let held = ids(&mut a);
                assert_eq!(held.last(), Some(&(if cut { n } else { n + 1 })), "{n} {repair}");
                a = mount(a.into_inner().card, &reads).unwrap();
                assert_eq!(ids(&mut a), held, "{n} {repair}");
            }
        }
    }
}

/// The newest's number is taken by a record that lets go of none that reads.
#[test]
fn those_before_one_given_up_with_the_newest_stay() {
    for dead in 1..=5 {
        let mut card = card_of(6);
        for seq in [dead, 6] {
            let [first, copy] = intents(SLOTS, seq);
            for at in [first, first + 1, copy] {
                card.kill(at);
            }
        }
        let mut a = mount(card, &Rc::default()).unwrap();
        assert_eq!(common::give_up(&mut a), Ok(2));
        let left: Vec<u32> = (1..=5).filter(|&seq| seq != dead).collect();
        assert_eq!((ids(&mut a), list(&mut a).1), (left, vec![]), "{dead} dead");
    }
}

/// Up to three of the newest, and the second of three with a commit that reads.
#[test]
fn no_number_given_up_is_used_again_however_many_of_the_newest_do_not_read() {
    for (n, dead) in [3, 6, 12].into_iter().flat_map(|n| [(n, 2), (n, 3)]) {
        for (told, cut) in (0..14).flat_map(|cut| [(false, cut), (true, cut)]) {
            for tear in Tear::ALL {
                let mut card = card_of(n);
                for seq in n + 1 - dead..=n {
                    let [first, copy] = intents(SLOTS, seq);
                    card.kill(first);
                    card.kill(copy);
                    if !(told && dead == 3 && seq == n - 1) {
                        card.kill(first + 1);
                    }
                }
                card.cut_after(cut, tear);
                let reads = Rc::<RefCell<Reads>>::default();
                let mut a = mount(card, &reads).unwrap();
                let whole = common::give_up(&mut a).is_ok();
                let mut card = a.into_inner().card;
                assert_ne!(card.power_on(), whole);
                let mut a = mount(card, &reads).unwrap();
                common::give_up(&mut a).unwrap();
                let what = format!("{n} appended, {dead} dead, {told}, cut {cut}, {tear:?}");
                // It has its place still.
                let left = if told && dead == 3 { vec![n - 1] } else { vec![] };
                assert_eq!(list(&mut a).1, left, "{what}");
                assert!(keep(&mut a, n + 1).unwrap() > n, "{what}");
            }
        }
    }
}

/// The newest record did not read at the mount and does when it would be given up: it is held.
#[test]
fn what_reads_again_is_not_given_up() {
    let reads = Rc::<RefCell<Reads>>::default();
    let [first, copy] = intents(SLOTS, 4);
    reads.borrow_mut().bad = vec![first, first + 1, copy];
    let mut a = mount(card_of(4), &reads).unwrap();
    assert_eq!(list(&mut a).1, [4]);
    reads.borrow_mut().bad.clear();
    assert_eq!(common::give_up(&mut a), Ok(0));
    assert_eq!(ids(&mut a), [1, 2, 3, 4]);
}

/// A commit whose lengths are not its run's, of a record neither intent of which reads: it is no
/// record, as its bytes would be read past the ring.
#[test]
fn a_commit_of_more_than_its_run_is_none() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(3);
    let mut commit = Sector(card.sector(slot(3) + 1));
    commit.0[42..46].copy_from_slice(&0xFFFF_0000u32.to_le_bytes());
    let crc = crc32(&commit.0[..SECTOR - 4]);
    commit.0[SECTOR - 4..].copy_from_slice(&crc.to_le_bytes());
    card.plant(slot(3) + 1, &[commit]).unwrap();
    for at in intents(SLOTS, 3) {
        card.kill(at);
    }
    let mut a = mount(card, &reads).unwrap();
    assert!(!matches!(holds(&mut a, 3), Ok(Holds::Record(_))));
}

/// Workout `id` in one unit.
fn small(id: u32) -> (New, Vec<u8>) {
    let m = made(id);
    let fit = m.fit[..700].to_vec();
    (New { fit_len: 700, raw: Raw { len: 0, crc: 0 }, ..m.new }, fit)
}

/// Where the oldest record starts does not read, for a while: an append that would reach it waits.
#[test]
fn a_record_whose_place_does_not_read_is_not_let_go() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut a = mount(card_of(7), &reads).unwrap();
    let [first, copy] = intents(SLOTS, 1);
    reads.borrow_mut().bad = vec![first, first + 1, copy];
    assert_eq!(append(&mut a, 8), Err(Error::Unread));
    reads.borrow_mut().bad.clear();
    assert_eq!(ids(&mut a), [1, 2, 3, 4, 5, 6, 7]);
}

/// Neither copy of the next intent reads, so what it may have written over is looked for: a record
/// whose slot does not read for a while is not taken for that.
#[test]
fn a_record_that_does_not_read_is_not_taken_for_written_over() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut card = card_of(7);
    for at in intents(SLOTS, 8) {
        card.kill(at);
    }
    let [first, copy] = intents(SLOTS, 1);
    reads.borrow_mut().bad = vec![first, first + 1, copy];
    let mut a = mount(card, &reads).unwrap();
    reads.borrow_mut().bad.clear();
    assert_eq!(ids(&mut a), [1, 2, 3, 4, 5, 6, 7]);
}

/// Nothing in the newest record's slot reads, and the record a lap before is held as far as the
/// others say: giving up, cut anywhere and tried again, leaves nothing that does not read, and does
/// not give the newest's number to another.
#[test]
fn a_number_given_up_in_a_slot_of_two_is_not_used_again() {
    for cut in 0..5 {
        for tear in Tear::ALL {
            let mut a = common::mount(card_of(0), PLACE, shape().sectors()).unwrap();
            for id in 1..=SLOTS + 1 {
                let (new, fit) = small(id);
                assert_eq!(common::append(&mut a, new, &fit), Ok(id));
            }
            let mut card = a.into_inner();
            let [first, copy] = intents(SLOTS, SLOTS + 1);
            for at in [first, first + 1, copy] {
                card.kill(at);
            }
            card.cut_after(cut, tear);
            let mut a = common::mount(card, PLACE, shape().sectors()).unwrap();
            let _ = common::give_up(&mut a);
            let mut card = a.into_inner();
            card.power_on();
            let mut a = common::mount(card, PLACE, shape().sectors()).unwrap();
            common::give_up(&mut a).unwrap();
            assert_eq!(list(&mut a).1, [], "cut {cut}, {tear:?}");
            let (new, fit) = small(20);
            let seq = common::append(&mut a, new, &fit).unwrap();
            assert!(seq > SLOTS + 1, "cut {cut}, {tear:?}: {seq}");
        }
    }
}

/// The last number there is, on a full index, holds its record, and there is none after it.
#[test]
fn the_last_number_holds_a_record() {
    let mut card = card_of(0);
    let first = u32::MAX - SLOTS;
    for (unit, seq) in (0..).zip(first..u32::MAX) {
        let [slot, copy] = intents(SLOTS, seq);
        let intent = common::intent(AREA.0, seq, (unit, 1), first);
        let commit = common::commit(AREA.0, seq, &intent, (unit, 1), first, (700, 0));
        for (at, s) in [(slot, intent), (copy, intent), (slot + 1, commit)] {
            card.plant(at, &[s]).unwrap();
        }
    }
    let mut a = common::mount(card, PLACE, shape().sectors()).unwrap();
    let (new, fit) = small(1);
    assert_eq!(common::append(&mut a, new, &fit), Ok(u32::MAX));
    for _ in 0..2 {
        let held: Vec<u32> = list(&mut a).0.iter().map(|r| r.seq).collect();
        assert_eq!(held, (first + 1..=u32::MAX).collect::<Vec<_>>());
        assert_eq!(common::append(&mut a, new, &fit), Err(Error::Spent));
        a = common::mount(a.into_inner(), PLACE, shape().sectors()).unwrap();
    }
}
