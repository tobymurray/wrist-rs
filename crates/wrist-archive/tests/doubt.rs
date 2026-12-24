//! Sectors that do not read, for a while or for good: one may hide a record from a list, and
//! never decides a write.

#![allow(clippy::cast_possible_truncation)]

use std::cell::RefCell;
use std::rc::Rc;

use embassy_futures::block_on;
use wrist_archive::fake::{FakeCard, Fault, Sick, Tear};
use wrist_archive::{
    claim, look, Archive, AreaId, Card, Error, Facts, File, Found, Identity, New, Record, Sector,
    Shape, Unit, Volume, SECTOR,
};
use wrist_flash::plan::crc32;

const PLACE: u32 = 409_600;
const AREA: AreaId = AreaId([3; 16]);
const SLOTS: u32 = 8;
const UNITS: u32 = 21;
const INDEX: u32 = 2048;
const DATA: u32 = INDEX + 4 * SLOTS;

fn shape() -> Shape {
    Shape::new(DATA + 8 * UNITS, SLOTS).unwrap()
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

fn append<C: Card>(a: &mut Archive<C>, id: u32) -> Result<u32, Error<C::Error>> {
    let m = made(id);
    let mut unit: Unit = [Sector::ZERO; 8];
    block_on(async {
        let mut w = a.begin(&mut unit, m.new).await?;
        w.write(&m.fit).await?;
        w.write(&m.raw).await?;
        w.finish().await
    })
}

fn holds<C: Card<Error = Fault>>(a: &mut Archive<C>, id: u32) -> Result<Option<Record>, Fault> {
    let new = made(id).new;
    block_on(a.holds(&new.identity, new.raw_len, new.raw_crc))
}

/// As the watch keeps a workout: only if the archive does not hold it already.
fn keep<C: Card<Error = Fault>>(a: &mut Archive<C>, id: u32) -> Result<u32, Error<Fault>> {
    match holds(a, id)? {
        Some(r) => Ok(r.seq),
        None => append(a, id),
    }
}

/// The workouts listed, each read whole and found its own.
fn ids<C: Card<Error = Fault>>(a: &mut Archive<C>) -> Vec<u32> {
    let mut all: Vec<Record> = Vec::new();
    while let Some(r) = block_on(a.next(all.last().map_or(0, |r| r.seq))).unwrap() {
        all.push(r);
    }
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
    block_on(claim(&mut card, PLACE, shape(), AREA)).unwrap();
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

/// The oldest record's intent does not read while the next is begun, with room to spare: the
/// append is refused, and made once it reads.
#[test]
fn an_append_lets_nothing_go_for_a_sector_that_fails_for_a_while() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut a = mount(card_of(3), &reads).unwrap();
    reads.borrow_mut().bad = vec![slot(1)];
    assert_eq!(append(&mut a, 4), Err(Error::Card(Fault::Unreadable(slot(1)))));
    reads.borrow_mut().bad.clear();
    append(&mut a, 4).unwrap();
    assert_eq!(a.dropped(), 0);
    assert_eq!(ids(&mut a), [1, 2, 3, 4]);
    assert_eq!(ids(&mut mount(a.into_inner().card, &reads).unwrap()), [1, 2, 3, 4]);
}

#[test]
fn reads_that_fail_alternately_let_nothing_go() {
    let reads = Rc::<RefCell<Reads>>::default();
    let mut a = mount(card_of(7), &reads).unwrap();
    let writes = a.shape().sectors();
    for first in [false, true] {
        *reads.borrow_mut() =
            Reads { alternate: true, count: u32::from(first), ..Reads::default() };
        assert_eq!(append(&mut a, 8), Err(Error::Card(Fault::Failed)));
    }
    reads.borrow_mut().alternate = false;
    let card = a.into_inner().card;
    assert!(card.writes < writes, "only what archived the seven");
    let before = card.writes;
    let mut a = mount(card, &reads).unwrap();
    assert_eq!(ids(&mut a), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(a.into_inner().card.writes, before);
}

/// A workout archived, and its slot unreadable while it is kept again: not archived twice.
#[test]
fn a_workout_is_not_kept_twice_for_a_sector_that_fails_for_a_while() {
    for part in 0..3 {
        let reads = Rc::<RefCell<Reads>>::default();
        let mut a = mount(card_of(2), &reads).unwrap();
        reads.borrow_mut().bad = vec![slot(2) + part];
        assert_eq!(keep(&mut a, 2), Err(Error::Card(Fault::Unreadable(slot(2) + part))));
        reads.borrow_mut().bad.clear();
        assert_eq!(keep(&mut a, 2), Ok(2));
        assert_eq!(ids(&mut a), [1, 2]);
    }
}

/// The newest record's slot does not read while the archive is mounted, and does after: the
/// record is not asked after, and the next not begun, on what that mount made of it.
#[test]
fn the_newest_record_outlives_a_mount_its_slot_did_not_read_in() {
    for keeps in [false, true] {
        let reads = Rc::<RefCell<Reads>>::default();
        reads.borrow_mut().bad = (slot(3)..slot(3) + 4).collect();
        let mut a = mount(card_of(3), &reads).unwrap();
        assert_eq!(ids(&mut a), [1, 2]);
        let refused = if keeps { keep(&mut a, 3) } else { append(&mut a, 4) };
        assert_eq!(refused, Err(Error::Card(Fault::Unreadable(slot(3)))));
        assert_eq!(block_on(a.mark_exported(1)), Err(Error::Card(Fault::Unreadable(slot(3)))));
        reads.borrow_mut().bad.clear();
        assert_eq!(keep(&mut a, 3), Ok(3));
        assert_eq!(append(&mut a, 4), Ok(4));
        assert_eq!(ids(&mut a), [1, 2, 3, 4]);
    }
}

/// Another owner's boot sector in the area's first sector, a superblock left further in, and the
/// first sector unreadable for a while: nothing is written there, or anywhere.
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
    assert_eq!(block_on(a.repair()), Err(Error::Card(Fault::Unreadable(0))));
    reads.borrow_mut().bad.clear();
    assert_eq!(block_on(a.repair()), Err(Error::Unclaimed));
    assert_eq!(append(&mut a, 2), Err(Error::Unclaimed));
    assert_eq!(block_on(a.mark_exported(1)), Err(Error::Unclaimed));
    assert_eq!(holds(&mut a, 1), Ok(None));
    let card = a.into_inner().card;
    assert_eq!((card.sector(0), card.writes), (boot.0, writes));
}

/// What a sector dead for good refuses, of asking after workout 4, marking the oldest exported,
/// repairing, and appending: the sector is `part` of record `seq`'s slot, or a copy of the
/// superblock.
fn refused(seq: Option<u32>, part: u32) -> [bool; 4] {
    match (seq, part) {
        // A slot's fourth sector holds nothing.
        (Some(_), 3) => [false; 4],
        // What the mount read to find the newest record is read again before any write: a copy
        // of the superblock, the intents the search or the scan reads, here all of them, and
        // the commit past the newest.
        (None, _) | (Some(_), 0) | (Some(8), 1) => [true; 4],
        // The oldest, marked, and let go by the next: whether it was a record not exported.
        (Some(1), _) => [false, true, false, true],
        // The one asked after.
        (Some(4), _) => [true, false, false, false],
        _ => [false; 4],
    }
}

/// One sector dead for good, a copy of the superblock or any sector of the slot of the oldest
/// record, of one in the middle, of the newest, or of the slot past it: all that it is not the
/// intent or commit of is listed, read and shown as a drive, and only what would write may
/// fail, with the card's error for that sector.
#[test]
fn a_sector_dead_for_good_fails_only_what_would_write() {
    let slots = [1, 4, 7, 8].into_iter().flat_map(|seq| (0..4).map(move |part| (Some(seq), part)));
    for (seq, part) in [(None, 0), (None, 1)].into_iter().chain(slots) {
        let at = seq.map_or(part * 1024, |seq| slot(seq) + part);
        let what = format!("{at} dead");
        let mut card = card_of(7);
        card.kill(at);
        assert_eq!(block_on(look(&mut card, PLACE, shape().sectors())), Ok(Found::Archive(AREA)));
        let reads = Rc::<RefCell<Reads>>::default();
        let mut a = mount(card, &reads).unwrap();
        let listed: Vec<u32> = (1..=7).filter(|&id| Some(id) != seq || part > 1).collect();
        for _ in 0..2 {
            assert_eq!(ids(&mut a), listed, "{what}");
            for id in 1..=7 {
                block_on(a.record(id)).unwrap();
            }
            block_on(a.room()).unwrap();
            let mut table = [File::default(); 8];
            let volume = block_on(Volume::open(&mut a, &mut table, |_, _| "row")).unwrap();
            assert_eq!(volume.files(), listed.len(), "{what}");
            let mut out = [Sector::ZERO];
            for sector in 0..volume.sectors() {
                block_on(volume.read(&mut a, sector, &mut out)).unwrap();
            }

            let dead = |e| assert_eq!(e, Error::Card(Fault::Unreadable(at)), "{what}");
            let outcomes = [
                holds(&mut a, 4).map_err(|e| dead(Error::Card(e))).is_err(),
                block_on(a.mark_exported(1)).map_err(dead).is_err(),
                block_on(a.repair()).map_err(dead).is_err(),
                append(&mut a, 8).map_err(dead).is_err(),
            ];
            assert_eq!(outcomes, refused(seq, part), "{what}");
            if !outcomes[3] {
                assert_eq!(ids(&mut a).last(), Some(&8), "{what}");
                break;
            }
            a = mount(a.into_inner().card, &reads).unwrap();
        }
    }
}

/// A cut tears a record's intent so that it no longer reads: what is held is listed, and the
/// slot the next record would take is not written while what it holds cannot be read.
#[test]
fn an_intent_torn_dead_is_listed_around_and_not_written_over() {
    for n in [0, 3, 7] {
        let mut card = card_of(n);
        card.cut_after(0, Tear::Dead);
        let reads = Rc::<RefCell<Reads>>::default();
        let mut a = mount(card, &reads).unwrap();
        assert_eq!(append(&mut a, n + 1), Err(Error::Card(Fault::Off)));
        let mut card = a.into_inner().card;
        assert!(card.power_on());
        let (writes, at) = (card.writes, slot(n + 1));
        assert!(!card.reads_at(at));
        let mut a = mount(card, &reads).unwrap();
        let held: Vec<u32> = (1..=n).collect();
        for _ in 0..3 {
            assert_eq!(ids(&mut a), held);
            assert_eq!(keep(&mut a, n + 1), Err(Error::Card(Fault::Unreadable(at))));
            assert_eq!(append(&mut a, n + 1), Err(Error::Card(Fault::Unreadable(at))));
            a = mount(a.into_inner().card, &reads).unwrap();
        }
        assert_eq!(a.into_inner().card.writes, writes);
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
