//! The archive on a card that fails with the power on: sectors that do not read, or misread for
//! a while, writes that fail, and a card that is away and comes back.

#![allow(clippy::cast_possible_truncation)]

mod common;

use std::cell::{RefCell, RefMut};
use std::rc::Rc;

use common::{claim, Workout as _};
use embassy_futures::block_on;
use fit_encoder::VecSink;
use wrist_archive::fake::{Alone, FakeCard, Fault, Sick, Tear};
use wrist_archive::{
    keep, Archive, AreaId, Card, Error, Facts, File, Holds, New, NotKept, Raw, Record, Sector,
    Shape, SECTOR,
};
use wrist_flash::plan::crc32;
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{write_fit, Creator, FitOptions};
use wrist_workout::format::Channels;
use wrist_workout::{Header, Log, Nonce, Start, Summary};

const PLACE: u32 = 409_600;
const AREA: AreaId = AreaId([3; 16]);
const SLOTS: u32 = 8;
const UNITS: u32 = 21;
const INDEX: u32 = 2048;
const DATA: u32 = INDEX + 5 * SLOTS;

fn shape() -> Shape {
    common::shape(SLOTS, UNITS)
}

#[derive(Debug)]
struct Bench {
    card: FakeCard,
    sectors: u32,
    /// Each call since the last mount began: whether it wrote, where, and how many sectors.
    calls: Vec<(bool, u32, usize)>,
    /// The card goes away at this call, for so many.
    away: Option<(usize, u32)>,
}

/// A card the test keeps hold of while an archive is mounted on it.
#[derive(Clone, Debug)]
struct Rig(Rc<RefCell<Bench>>);

impl Rig {
    fn new(card: FakeCard) -> Self {
        Self::of(card, shape())
    }

    fn of(card: FakeCard, shape: Shape) -> Self {
        let sectors = shape.sectors();
        Self(Rc::new(RefCell::new(Bench { card, sectors, calls: Vec::new(), away: None })))
    }

    fn card(&self) -> RefMut<'_, FakeCard> {
        RefMut::map(self.0.borrow_mut(), |b| &mut b.card)
    }

    fn calls(&self) -> Vec<(bool, u32, usize)> {
        self.0.borrow().calls.clone()
    }

    fn forget_calls(&self) {
        self.0.borrow_mut().calls.clear();
    }

    /// The card is away for `calls` from the call after the next `after`.
    fn away_at(&self, after: usize, calls: u32) {
        let mut b = self.0.borrow_mut();
        b.calls.clear();
        b.away = Some((after, calls));
    }

    fn call(&self, wrote: bool, at: u32, n: usize) {
        let mut b = self.0.borrow_mut();
        if b.away.is_some_and(|(after, _)| after == b.calls.len()) {
            let (_, calls) = b.away.take().unwrap();
            b.card.vanish(calls);
        }
        b.calls.push((wrote, at, n));
    }
}

#[allow(clippy::unused_async_trait_impl, reason = "the simulated card never waits")]
impl Card for Rig {
    type Error = Fault;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Fault> {
        self.call(false, at, out.len());
        block_on(self.card().read(at, out))
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        self.call(true, at, data.len());
        block_on(self.card().write(at, data))
    }
}

type Fake = Archive<Rig>;

fn claimed() -> FakeCard {
    let mut card = FakeCard::new(shape().sectors());
    claim(&mut card, PLACE, shape(), AREA).unwrap();
    card
}

fn try_mount(rig: &Rig) -> Result<Fake, Error<Fault>> {
    rig.forget_calls();
    let sectors = rig.0.borrow().sectors;
    common::mount(rig.clone(), PLACE, sectors)
}

fn mount(rig: &Rig) -> Fake {
    try_mount(rig).unwrap()
}

/// An activity's FIT file and quad-words, all its own.
#[derive(Clone, Debug)]
struct Made {
    new: New,
    fit: Vec<u8>,
    raw: Vec<u8>,
}

fn made(id: u32, fit: usize, raw: usize) -> Made {
    let bytes = |n: usize, salt: u32| {
        (0..n)
            .map(|i| (i as u32 ^ id.wrapping_mul(0x9E37) ^ salt).to_le_bytes()[0] | 1)
            .collect::<Vec<u8>>()
    };
    let (fit, raw) = (bytes(fit, 0), bytes(raw, 0x55));
    let header = Header {
        nonce: Nonce::new(id).unwrap(),
        start_utc: 1_790_000_000 + id,
        zone_quarters: Some(-20),
        sport: 10,
        sub_sport: 26,
        channels: Channels::from_bits(1),
    };
    let facts = Facts { duration: id * 3, laps: 1, heart_rate: Some((100, 150)) };
    let new = New {
        header,
        facts,
        fit_len: fit.len() as u32,
        raw: Raw { len: raw.len() as u32, crc: crc32(&raw) },
    };
    Made { new, fit, raw }
}

fn append(a: &mut Fake, m: &Made) -> Result<u32, Error<Fault>> {
    common::append(a, m.new, &[&m.fit[..], &m.raw[..]].concat())
}

/// The records listed; none is said not to read.
fn held(a: &mut Fake) -> Vec<Record> {
    let (all, unread) = common::list(a);
    assert_eq!(unread, []);
    all
}

const SIZES: [(usize, usize); 4] = [(9000, 3000), (100, 16), (4097, 4096), (12_000, 160)];

/// Activities 1 to `n`, of sizes that wrap the data before the index.
fn activities(n: u32) -> Vec<Made> {
    (1..=n).map(|id| made(id, SIZES[id as usize % 4].0, SIZES[id as usize % 4].1)).collect()
}

/// A card holding the first `n` of `all`.
fn holding(all: &[Made], n: usize) -> FakeCard {
    let rig = Rig::new(claimed());
    let mut a = mount(&rig);
    for m in &all[..n] {
        append(&mut a, m).unwrap();
    }
    let card = rig.card().clone();
    card
}

fn try_bytes(a: &mut Fake, r: &Record, raw: bool) -> Result<Vec<u8>, Error<Fault>> {
    let len = if raw { r.raw().len } else { r.len } as usize;
    let mut out = vec![Sector::ZERO; len.div_ceil(SECTOR)];
    block_on(a.read(r, raw, 0, &mut out))?;
    let mut bytes: Vec<u8> = out.iter().flat_map(|s| s.0).collect();
    assert!(bytes[len..].iter().all(|&b| b == 0), "padded with zeros");
    bytes.truncate(len);
    Ok(bytes)
}

/// Every record held is one of `made`, whole, and in order.
fn check(a: &mut Fake, made: &[Made]) -> Vec<u32> {
    let all = common::list(a).0;
    for r in &all {
        let m = made
            .iter()
            .find(|m| m.new.header == r.header())
            .expect("an activity that was archived");
        assert_eq!(r.facts(), m.new.facts);
        assert!(try_bytes(a, r, false).unwrap() == m.fit, "record {} keeps its file", r.seq);
        assert!(try_bytes(a, r, true).unwrap() == m.raw, "record {} keeps its quad-words", r.seq);
    }
    assert!(all.windows(2).all(|w| w[0].seq < w[1].seq));
    all.iter().map(|r| r.header().nonce.get()).collect()
}

fn holds(a: &mut Fake, m: &Made) -> bool {
    let held = common::holds(a, m.new.header).unwrap();
    assert!(!matches!(held, Holds::Unread(_)));
    held != Holds::No
}

/// A sector of a record's data that does not read fails the reads that cross it, of the record
/// and of its file on the drive, and nothing else; it reads again once the data comes round.
#[test]
fn a_dead_data_sector_fails_its_own_records_reads_and_no_others() {
    let all = activities(12);
    let card = holding(&all, 5);
    let rig = Rig::new(card);
    let mut a = mount(&rig);
    let records = held(&mut a);
    // In the third record's file, past its first sector.
    let dead = DATA + 8 * 6 + 1;
    rig.card().kill(dead);
    let mut a = mount(&rig);
    assert_eq!(held(&mut a), records);
    for r in &records {
        let m = &all[r.header().nonce.get() as usize - 1];
        match try_bytes(&mut a, r, false) {
            Ok(fit) => assert!(r.seq != 3 && fit == m.fit),
            Err(e) => assert_eq!((r.seq, e), (3, Error::Card(Fault::Unreadable(dead)))),
        }
        assert!(try_bytes(&mut a, r, true).unwrap() == m.raw);
    }
    let mut first = [Sector::ZERO];
    block_on(a.read(&records[2], false, 0, &mut first)).unwrap();
    assert_eq!(first[0].0[..], all[2].fit[..SECTOR]);

    let mut table = [File::default(); 8];
    let volume = common::volume(&mut a, &mut table).unwrap();
    assert_eq!(volume.files(), 5);
    let (mut failed, mut out) = (Vec::new(), [Sector::ZERO]);
    for at in 0..volume.sectors() {
        if block_on(volume.read(&mut a, at, &mut out)).is_err() {
            failed.push(at);
        }
    }
    assert_eq!(failed.len(), 1, "{failed:?}");
    drop(volume);

    for m in &all[5..] {
        append(&mut a, m).unwrap();
    }
    assert!(rig.card().reads_at(dead));
    assert_eq!(check(&mut mount(&rig), &all).last(), Some(&12));
}

/// An exported mark or a repair torn so that its sector no longer reads hides nothing, and is made
/// again.
#[test]
fn a_mark_or_a_repair_torn_dead_hides_nothing_and_is_made_again() {
    let all = activities(5);
    let rig = Rig::new(holding(&all, 5));
    rig.card().cut_after(0, Tear::Dead);
    let mut a = mount(&rig);
    assert_eq!(common::export(&mut a, 2), Err(Error::Card(Fault::Off)));
    assert!(rig.card().power_on());
    let mut a = mount(&rig);
    assert_eq!(check(&mut a, &all), [1, 2, 3, 4, 5]);
    assert!(held(&mut a).iter().all(|r| !r.exported));
    common::export(&mut a, 2).unwrap();
    assert!(block_on(a.record(2)).unwrap().unwrap().exported);

    rig.card().spoil(1024);
    rig.card().cut_after(0, Tear::Dead);
    let mut a = mount(&rig);
    assert_eq!(block_on(a.repair()), Err(Error::Card(Fault::Off)));
    assert!(rig.card().power_on());
    assert!(!rig.card().reads_at(1024));
    let mut a = mount(&rig);
    assert_eq!(block_on(a.repair()), Ok(true));
    assert!(rig.card().reads_at(1024));
    assert_eq!(check(&mut mount(&rig), &all), [1, 2, 3, 4, 5]);
}

/// The sectors the calls since the last mount began read, each once.
fn read(rig: &Rig) -> Vec<u32> {
    let mut all: Vec<u32> =
        rig.calls().iter().filter(|c| !c.0).flat_map(|&(_, at, n)| at..at + n as u32).collect();
    all.sort_unstable();
    all.dedup();
    all
}

type Held = (FakeCard, usize, Vec<u32>, Vec<u32>);

/// Cards to mount, holding so many, with one sector of the index dead as well if `dead`: how
/// many each holds, what it lists, and what it does once the next of `all` is appended.
fn cards(all: &[Made], dead: bool) -> Vec<Held> {
    let mut cards = Vec::new();
    for n in [0, 1, 5, 9, 17] {
        let kill = if dead && n == 9 { (INDEX..DATA).map(Some).collect() } else { vec![None] };
        for kill in kill {
            let mut card = holding(all, n);
            if let Some(at) = kill {
                card.kill(at);
            }
            let rig = Rig::new(card.clone());
            let mut a = mount(&rig);
            let before = check(&mut a, all);
            append(&mut a, &all[n]).unwrap();
            let after = check(&mut a, all);
            cards.push((card, n, before, after));
        }
    }
    cards
}

/// A card that is away for any while, from any read of a mount, is an error or is mounted as it
/// is: never as an emptier archive that the next record would be written over.
#[test]
fn a_card_away_for_a_while_is_mounted_as_it_is_or_not_at_all() {
    let all = activities(19);
    let (mut refused, mut mounted) = (0, 0);
    for (card, n, before, after) in cards(&all, true) {
        let rig = Rig::new(card.clone());
        mount(&rig);
        let calls = rig.calls().len();
        for from in 0..calls {
            for away in [1, 2, 3, 4, 9, 40, 100_000] {
                let rig = Rig::new(card.clone());
                rig.away_at(from, away);
                let a = try_mount(&rig);
                rig.card().vanish(0);
                let Ok(mut a) = a.map_err(|e| assert!(matches!(e, Error::Card(_)), "{e:?}")) else {
                    refused += 1;
                    continue;
                };
                mounted += 1;
                assert_eq!(check(&mut a, &all), before, "away for {away} from {from}");
                append(&mut a, &all[n]).unwrap();
                assert_eq!(check(&mut a, &all), after, "away for {away} from {from}");
            }
        }
    }
    assert!(refused > 1000 && mounted > 1000, "{refused} {mounted}");
}

/// One sector misread with no error at a mount, for as long as the mount reads it, moves neither
/// end of what is held: once it reads true, everything is listed, and the next record lets go
/// what it would have. While it misreads, only the record it is of is not listed.
#[test]
fn a_sector_misread_at_a_mount_moves_neither_end() {
    let all = activities(19);
    for (card, n, before, after) in cards(&all, false) {
        let rig = Rig::new(card.clone());
        mount(&rig);
        for at in read(&rig) {
            for times in [1, 2, 3, 1000] {
                let rig = Rig::new(card.clone());
                rig.card().sicken(at, times, Sick::Lies);
                let mut a = mount(&rig);
                let hidden = check(&mut a, &all);
                assert!(
                    before.len() - hidden.len() <= 1 && hidden.iter().all(|id| before.contains(id)),
                    "{at} for {times}: {hidden:?}"
                );
                rig.card().sicken(at, 0, Sick::Lies);
                assert_eq!(check(&mut a, &all), before, "{at} for {times}");
                block_on(a.repair()).unwrap();
                append(&mut a, &all[n]).unwrap();
                assert_eq!(check(&mut a, &all), after, "{at} for {times}");
                assert_eq!(check(&mut mount(&rig), &all), after, "{at} for {times}");
            }
        }
    }
}

/// A search of an index too long to read whole is not misled by one sector that misreads, or
/// fails for a while, or for good: once it reads, everything is listed, and the next record
/// lets go what it would have.
#[test]
fn a_search_of_a_long_index_is_not_misled_by_one_sector() {
    let shape = Shape::new(INDEX + 4 * 64 + 8 * 120, 64).unwrap();
    let all: Vec<Made> = (1..=102).map(|id| made(id, 40, 16)).collect();
    for n in [40, 101] {
        let mut card = FakeCard::new(shape.sectors());
        claim(&mut card, PLACE, shape, AREA).unwrap();
        let rig = Rig::of(card, shape);
        let mut a = mount(&rig);
        for m in &all[..n] {
            append(&mut a, m).unwrap();
        }
        let card = rig.card().clone();
        let mut a = mount(&rig);
        let sectors = read(&rig);
        let before = check(&mut a, &all);
        assert!(sectors.len() < 40, "the search, not every slot");
        append(&mut a, &all[n]).unwrap();
        let after = check(&mut a, &all);
        for at in sectors {
            for how in [Sick::Lies, Sick::Errors] {
                for times in [1, 2, 3, 1000] {
                    let rig = Rig::of(card.clone(), shape);
                    rig.card().sicken(at, times, how);
                    let mut a = mount(&rig);
                    rig.card().sicken(at, 0, how);
                    assert_eq!(check(&mut a, &all), before, "{at} {how:?} for {times}");
                    append(&mut a, &all[n]).unwrap();
                    assert_eq!(check(&mut a, &all), after, "{at} {how:?} for {times}");
                    assert_eq!(check(&mut mount(&rig), &all), after, "{at} {how:?} for {times}");
                }
            }
        }
    }
}

/// Each of `n` sectors of a write, ending as `tear` says of it.
fn each(n: usize, tear: impl Fn(usize) -> Tear) -> Vec<(i64, Tear)> {
    (0..).zip(0..n).map(|(place, i)| (place, tear(i))).collect()
}

/// One read of an append that errs once, or misreads once with no error, fails the append or
/// costs nothing; a failed one can be made again.
#[test]
fn a_read_that_fails_or_misreads_in_an_append_costs_nothing_more() {
    for n in [1, 5, 9, 17] {
        let all = activities(n as u32 + 1);
        let card = holding(&all, n);
        let (new, id) = (&all[n], all[n].new.header.nonce.get());
        let rig = Rig::new(card.clone());
        let mut a = mount(&rig);
        let before = check(&mut a, &all);
        rig.forget_calls();
        append(&mut a, new).unwrap();
        let sectors = read(&rig);
        let after = check(&mut a, &all);
        let mut refused = 0;
        for at in sectors {
            for how in [Sick::Errors, Sick::Lies] {
                let rig = Rig::new(card.clone());
                let mut a = mount(&rig);
                rig.card().sicken(at, 1, how);
                let kept = append(&mut a, new);
                rig.card().sicken(at, 0, how);
                let mut a = mount(&rig);
                let ids = check(&mut a, &all);
                if kept.is_ok() {
                    assert_eq!(ids, after, "{at} {how:?}");
                    continue;
                }
                refused += 1;
                assert!(
                    matches!(kept, Err(Error::ReadBack | Error::Card(Fault::Unreadable(_)))),
                    "{kept:?}"
                );
                assert!(before.ends_with(ids.strip_suffix(&[id]).unwrap_or(&ids)), "{at}: {ids:?}");
                if !holds(&mut a, new) {
                    append(&mut a, new).unwrap();
                }
                assert_eq!(check(&mut a, &all).last(), Some(&id));
            }
        }
        assert!(refused > 0, "{n}");
    }
}

const FIT: FitOptions<'static> = FitOptions::new(Creator::una_watch(Some(70)));

fn workout(log: &mut Log<FakeFlash>, seconds: u32) -> (Summary, Vec<u8>) {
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
    log.stop(seconds + 5).unwrap();
    let VecSink(fit) = write_fit(log.flash(), id, &FIT, VecSink::default()).unwrap();
    (log.find(id).unwrap(), fit)
}

/// Something done to a card.
type Harm = Box<dyn Fn(&Rig)>;

fn put(a: &mut Fake, log: &mut Log<FakeFlash>, s: &Summary) -> Result<u32, NotKept<Fault>> {
    block_on(keep(&Alone::new(a), log.flash(), s, &FIT, &mut [Sector::ZERO; 8], async || {}))
        .map(|kept| kept.seq)
}

/// A workout being kept as the card goes away for a while, or fails a write it has made: each
/// pass fails with the card's error or keeps it, and with the card back it is held once, whole,
/// with the archive mounted again or not.
#[test]
fn a_workout_is_kept_once_whatever_fails_while_it_is_kept() {
    let mut log = Log::mount(FakeFlash::new(6, 1)).unwrap().0;
    let (first, first_fit) = workout(&mut log, 300);
    let (second, second_fit) = workout(&mut log, 2500);
    let rig = Rig::new(claimed());
    put(&mut mount(&rig), &mut log, &first).unwrap();
    let card = rig.card().clone();
    let mut a = mount(&rig);
    rig.forget_calls();
    put(&mut a, &mut log, &second).unwrap();
    let calls = rig.calls();
    let writes = calls.iter().filter(|c| c.0).count();
    let mut faults: Vec<Harm> = Vec::new();
    for from in 0..calls.len() {
        for away in [1, 2, 3, 7] {
            faults.push(Box::new(move |rig: &Rig| rig.away_at(from, away)));
        }
    }
    for (call, &(_, _, n)) in calls.iter().filter(|c| c.0).enumerate() {
        for tear in [Tear::Old, Tear::New, Tear::Dead] {
            let ends = each(n, |_| tear);
            faults.push(Box::new(move |rig: &Rig| rig.card().fail_call(call as u32, ends.clone())));
        }
    }
    assert!(writes > 3 && faults.len() > 50);
    let mut failed = 0;
    for (fault, again) in faults.iter().flat_map(|f| [(f, false), (f, true)]) {
        let rig = Rig::new(card.clone());
        let mut a = mount(&rig);
        fault(&rig);
        if let Err(e) = put(&mut a, &mut log, &second) {
            failed += 1;
            assert!(matches!(e, NotKept::Failed(_) | NotKept::Archive(Error::Card(_))), "{e:?}");
            rig.card().vanish(0);
            if again {
                a = mount(&rig);
            }
            put(&mut a, &mut log, &second).unwrap();
        }
        let mut a = mount(&rig);
        let all = held(&mut a);
        assert_eq!(all.len(), 2);
        assert!(try_bytes(&mut a, &all[0], false).unwrap() == first_fit);
        assert!(try_bytes(&mut a, &all[1], false).unwrap() == second_fit);
        assert_eq!(put(&mut a, &mut log, &second), Ok(all[1].seq));
    }
    assert!(failed > 100, "{failed}");
}
