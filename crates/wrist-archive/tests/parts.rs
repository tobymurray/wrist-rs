//! An archive's two parts: whatever is done to the captures', no workout goes for it, and the
//! workouts' lets go what it would have with no captures there.

#![allow(clippy::cast_possible_truncation)]

mod common;
mod fat;

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use common::{claim, list, mount_part};
use embassy_futures::block_on;
use fat::Reader;
use proptest::prelude::*;
use wrist_archive::fake::{turns, Alone, FakeCard, Fault, Tear};
use wrist_archive::{
    look, Archive, AreaId, Capture, Card, Error, Facts, File, Found, Growing, New, Part, Pin, Raw,
    Reader as Who, Record, Sector, Shape, Turns, Unit, Volume, What, UNIT_BYTES,
};
use wrist_flash::plan::crc32;
use wrist_workout::format::Channels;
use wrist_workout::{Header, Nonce};

const PLACE: u32 = 409_600;
const AREA: AreaId = AreaId([3; 16]);
const SLOTS: u32 = 6;
const UNITS: u32 = 30;
const UNIT: usize = 4096;
const EMPTY: [Unit; 2] = [[Sector::ZERO; 8]; 2];
const PARTS: [Part; 2] = [Part::Workouts, Part::Captures];

/// One card under both parts.
#[derive(Clone, Debug)]
struct Lent(Rc<RefCell<FakeCard>>);

#[allow(clippy::await_holding_refcell_ref, reason = "one that never waits")]
impl Card for Lent {
    type Error = Fault;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Fault> {
        self.0.borrow_mut().read(at, out).await
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        self.0.borrow_mut().write(at, data).await
    }
}

fn sectors() -> u32 {
    common::halves(SLOTS, UNITS).sectors()
}

fn claimed() -> Lent {
    let mut card = FakeCard::new(sectors());
    claim(&mut card, PLACE, common::halves(SLOTS, UNITS), AREA).unwrap();
    Lent(Rc::new(RefCell::new(card)))
}

fn mount<C: Card<Error = Fault>>(card: C, part: Part) -> Archive<C> {
    mount_part(card, PLACE, sectors(), part, turns()).unwrap()
}

/// What record `id` holds: the first of its endless bytes.
fn bytes(id: u32, len: usize) -> Vec<u8> {
    (0..len as u32).map(|i| (i.wrapping_mul(id * 2 + 1) ^ (i >> 8)).to_le_bytes()[0] | 1).collect()
}

/// Workout `id`, a unit more than its file's.
fn workout<C: Card>(a: &mut Archive<C>, id: u32, len: usize) -> Result<u32, Error<C::Error>> {
    let header = Header {
        nonce: Nonce::new(id).unwrap(),
        start_utc: 1_798_057_805,
        zone_quarters: Some(-20),
        sport: 10,
        sub_sport: 0,
        channels: Channels::from_bits(0),
    };
    let raw = [1; 16];
    let raw_of = Raw { len: 16, crc: crc32(&raw) };
    let new = New { header, facts: Facts::default(), fit_len: len as u32, raw: raw_of };
    common::append(a, new, &[&bytes(id, len)[..], &raw].concat())
}

fn open<C: Card>(a: &mut Archive<C>, id: u32) -> Result<Growing<'static>, Error<C::Error>> {
    let capture =
        Capture { recording: id, part: 0, kind: 7, start_utc: 1_798_057_805, zone_quarters: None };
    let units = Box::leak(Box::new(EMPTY));
    block_on(async {
        let turn = a.turns().turn().await;
        a.open(turn, units, capture).await
    })
}

/// Capture `id` of `len` in as many parts as it takes, each a start of its bytes; the last's number.
fn capture<C: Card>(a: &mut Archive<C>, id: u32, len: usize) -> Result<u32, Error<C::Error>> {
    let mut left = len;
    loop {
        let mut g = open(a, id)?;
        for piece in bytes(id, left).chunks(UNIT) {
            match block_on(a.grow(&mut g, piece))? {
                0 => break,
                n => left -= n,
            }
        }
        let seq = block_on(a.close(&mut g, 60))?;
        if left == 0 {
            return Ok(seq);
        }
    }
}

fn id(r: &Record) -> u32 {
    match r.what {
        What::Workout { header, .. } => header.nonce.get(),
        What::Capture { capture, .. } => capture.recording,
    }
}

/// The records held, each found to be a start of what it was given, and those that do not read.
fn held<C: Card<Error = Fault>>(a: &mut Archive<C>) -> (Vec<Record>, Vec<u32>) {
    let (all, unread) = list(a);
    for r in &all {
        let mut got = vec![0; r.len as usize];
        block_on(a.read_at(r, 0, &mut got)).unwrap();
        assert!(got == bytes(id(r), got.len()), "{r:?}");
    }
    (all, unread)
}

#[derive(Clone, Debug)]
enum Op {
    Workout(usize),
    Open,
    Grow(usize),
    Close,
    Abandon,
    /// The power goes in the sector write after this many.
    Cut(u32, Tear),
    Pin(bool, Who, u32),
    Unpin(bool, Who),
    Export(bool, u32),
    Mount,
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let who = prop_oneof![Just(Who::Drive), Just(Who::Phone)];
    let op = prop_oneof![
        5 => (0..9 * UNIT).prop_map(Op::Workout),
        4 => Just(Op::Open),
        8 => (1..6 * UNIT).prop_map(Op::Grow),
        2 => Just(Op::Close),
        1 => Just(Op::Abandon),
        3 => (0..60u32, prop::sample::select(&Tear::ALL[..])).prop_map(|(n, t)| Op::Cut(n, t)),
        1 => (any::<bool>(), who.clone(), any::<u32>()).prop_map(|(c, w, n)| Op::Pin(c, w, n)),
        2 => (any::<bool>(), who).prop_map(|(c, w)| Op::Unpin(c, w)),
        1 => (any::<bool>(), any::<u32>()).prop_map(|(c, n)| Op::Export(c, n)),
        1 => Just(Op::Mount),
    ];
    prop::collection::vec(op, 1..60)
}

/// A record of the workouts' part as the rule has it, which knows of no capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Kept {
    seq: u32,
    start: u32,
    /// Whether it is listed: one that a cut kept from being finished takes its place all the same.
    listed: bool,
    unread: bool,
}

/// The workouts' part by the rule: the oldest go, and only for the space or the slot of the next.
#[derive(Clone, Debug, Default)]
struct Rule {
    kept: VecDeque<Kept>,
    seq: u32,
    end: u32,
}

impl Rule {
    /// With one more record of `units`.
    fn next(&self, units: u32) -> Self {
        let fits = self.end + units <= UNITS;
        let start = if fits { self.end } else { 0 };
        let reach = if fits { units } else { UNITS - self.end + units };
        let seq = self.seq + 1;
        let mut kept = self.kept.clone();
        while kept.front().is_some_and(|k| {
            let ahead = if k.start >= self.end { 0 } else { UNITS } + k.start - self.end;
            ahead < reach || seq - k.seq >= SLOTS
        }) {
            kept.pop_front();
        }
        kept.push_back(Kept { seq, start, listed: true, unread: false });
        Self { kept, seq, end: start + units }
    }

    fn seqs(&self, which: impl Fn(&Kept) -> bool) -> Vec<u32> {
        self.kept.iter().filter(|k| which(k)).map(|k| k.seq).collect()
    }
}

struct Both {
    card: Lent,
    turns: [&'static Turns; 2],
    parts: [Archive<Lent>; 2],
    pins: BTreeMap<(bool, bool), (Pin, u32)>,
    growing: Option<(u32, Growing<'static>, usize)>,
    rule: Rule,
    ids: u32,
}

impl Both {
    fn new() -> Self {
        let (card, turns) = (claimed(), [turns(), turns()]);
        let parts = Self::mounted(&card, turns);
        let (pins, rule) = (BTreeMap::new(), Rule::default());
        Self { card, turns, parts, pins, growing: None, rule, ids: 0 }
    }

    fn mounted(card: &Lent, turns: [&'static Turns; 2]) -> [Archive<Lent>; 2] {
        [0, 1].map(|n| mount_part(card.clone(), PLACE, sectors(), PARTS[n], turns[n]).unwrap())
    }

    fn held(&mut self) -> [(Vec<Record>, Vec<u32>); 2] {
        self.parts.each_mut().map(held)
    }

    /// The power back, if it went.
    fn power(&mut self) -> bool {
        if !self.card.0.borrow_mut().power_on() {
            return false;
        }
        self.growing = None;
        self.pins.clear();
        self.parts = Self::mounted(&self.card, self.turns);
        true
    }

    /// Does `op`, and finds that it cost the part it is not of nothing, and wrote nothing there.
    fn step(&mut self, op: &Op) {
        if let Op::Cut(n, tear) = op {
            return self.card.0.borrow_mut().cut_after(*n, *tear);
        }
        let before = self.held();
        let live = self.growing.as_ref().map(|(_, g, _)| g.seq());
        self.card.0.borrow_mut().log.clear();
        let of_captures = match *op {
            Op::Workout(_) | Op::Mount | Op::Cut(..) => false,
            Op::Open | Op::Grow(_) | Op::Close | Op::Abandon => true,
            Op::Pin(c, ..) | Op::Unpin(c, _) | Op::Export(c, _) => c,
        };
        match *op {
            Op::Workout(len) => self.workout(len, &before[0]),
            _ => self.other(op, &before),
        }
        let end = common::end(SLOTS, UNITS);
        for &(at, n) in &self.card.0.borrow().log {
            let own = if of_captures { end + 1024..sectors() } else { 2048..end };
            assert!(own.contains(&at) && at + n <= own.end, "{op:?} wrote {n} at {at}");
        }
        let after = self.held();
        let (this, other) = if of_captures { (1, 0) } else { (0, 1) };
        let ended = |all: &[Record]| all.iter().map(|r| r.seq).collect::<Vec<_>>();
        // A capture being recorded is listed once it is no longer, as unread if its marks are.
        let but_live = |(all, unread): &(Vec<Record>, Vec<u32>)| {
            let not = |seq: u32| other == 0 || Some(seq) != live;
            let all: Vec<_> = all.iter().filter(|r| not(r.seq)).copied().collect();
            (all, unread.iter().copied().filter(|&seq| not(seq)).collect::<Vec<_>>())
        };
        assert_eq!(but_live(&after[other]), before[other], "{op:?} cost the other part");
        if this == 1 {
            // What went is the oldest, whatever came.
            let was = ended(&before[1].0);
            let left: Vec<u32> =
                ended(&after[1].0).into_iter().filter(|seq| was.contains(seq)).collect();
            assert!(was.ends_with(&left), "{op:?}: {was:?}, then {left:?}");
        }
        assert_eq!(
            after[0].0.iter().map(|r| r.seq).collect::<Vec<_>>(),
            self.rule.seqs(|k| k.listed)
        );
        assert_eq!(after[0].1, self.rule.seqs(|k| k.unread));
    }

    fn workout(&mut self, len: usize, before: &(Vec<Record>, Vec<u32>)) {
        self.ids += 1;
        let next = self.rule.next(len.div_ceil(UNIT) as u32 + 1);
        let first = next.kept[0].seq;
        let pin = self.pins.iter().filter(|((c, _), _)| !c).map(|(_, (_, seq))| *seq).min();
        let pinned =
            pin.is_some_and(|pin| self.rule.kept.iter().any(|k| (pin..first).contains(&k.seq)));
        match workout(&mut self.parts[0], self.ids, len) {
            Ok(seq) => {
                assert!(!pinned);
                assert_eq!(seq, next.seq);
                self.rule = next;
            }
            Err(Error::Pinned) => assert!(pinned),
            Err(e) => {
                assert_eq!(e, Error::Card(Fault::Off));
                assert!(self.power());
                let (all, unread) = held(&mut self.parts[0]);
                if self.parts[0].numbers().is_some_and(|all| *all.end() == next.seq) {
                    self.rule = next;
                    let new = self.rule.kept.back_mut().unwrap();
                    new.listed = all.last().is_some_and(|r| r.seq == new.seq);
                    new.unread = unread.last() == Some(&new.seq);
                } else {
                    assert_eq!((&all, &unread), (&before.0, &before.1));
                }
            }
        }
    }

    fn other(&mut self, op: &Op, before: &[(Vec<Record>, Vec<u32>); 2]) {
        let a = &mut self.parts[1];
        let done = match *op {
            Op::Open if self.growing.is_none() => {
                self.ids += 1;
                open(a, self.ids).map(|g| self.growing = Some((self.ids, g, 0)))
            }
            Op::Grow(n) => match &mut self.growing {
                Some((id, g, given)) => {
                    let all = bytes(*id, *given + n);
                    let mut done = Ok(());
                    while *given < all.len() {
                        match block_on(a.grow(g, &all[*given..])) {
                            Ok(0) => break,
                            Ok(n) => *given += n,
                            Err(e) => {
                                done = Err(e);
                                break;
                            }
                        }
                    }
                    done
                }
                None => Ok(()),
            },
            Op::Close => match self.growing.take() {
                Some((id, mut g, given)) if given > 0 => {
                    let closed = block_on(a.close(&mut g, 60));
                    if let Ok(seq) = closed {
                        let r = block_on(a.record(seq)).unwrap().unwrap();
                        assert_eq!((crate::id(&r), r.len as usize), (id, given));
                    }
                    closed.map(drop)
                }
                _ => Ok(()),
            },
            Op::Abandon => {
                if let Some((_, g, _)) = self.growing.take() {
                    let (seq, kept) = (g.seq(), g.kept());
                    drop(g);
                    match block_on(a.record(seq)) {
                        // With nothing marked, where its first mark goes may not read.
                        Err(Error::Unread) => assert_eq!(kept, 0),
                        r => assert!(kept == 0 || r.unwrap().is_some_and(|r| r.len >= kept)),
                    }
                }
                Ok(())
            }
            Op::Pin(c, who, n) => {
                let all = &before[usize::from(c)].0;
                let key = (c, who == Who::Phone);
                if let (false, false) = (all.is_empty(), self.pins.contains_key(&key)) {
                    let seq = all[n as usize % all.len()].seq;
                    let pin = self.parts[usize::from(c)].pin(who, seq).unwrap();
                    self.pins.insert(key, (pin, seq));
                }
                Ok(())
            }
            Op::Unpin(c, who) => {
                self.pins.remove(&(c, who == Who::Phone));
                Ok(())
            }
            Op::Export(c, n) => {
                let all = &before[usize::from(c)].0;
                match all.get(n as usize % all.len().max(1)) {
                    Some(r) => block_on(self.parts[usize::from(c)].mark_exported(r)),
                    None => Ok(()),
                }
            }
            Op::Mount => {
                self.growing = None;
                self.parts = Self::mounted(&self.card, self.turns);
                Ok(())
            }
            _ => Ok(()),
        };
        match done {
            Ok(()) | Err(Error::Pinned) => {}
            Err(e) => {
                assert_eq!(e, Error::Card(Fault::Off), "{op:?}");
                assert!(self.power());
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, ..ProptestConfig::default() })]

    #[test]
    fn no_workout_goes_for_a_capture(ops in ops()) {
        let mut both = Both::new();
        for op in &ops {
            both.step(op);
        }
    }
}

/// Captures that go round their part many times over, and more of them than it has slots, one cut at
/// each write: a full part of workouts, the oldest first to go, stays as it is.
#[test]
fn captures_round_and_round_leave_every_workout() {
    let card = claimed();
    let mut workouts = mount(card.clone(), Part::Workouts);
    for n in 1..SLOTS {
        workout(&mut workouts, n, 5 * UNIT).unwrap();
    }
    let before = held(&mut workouts);
    assert_eq!(before.0.len() as u32, UNITS / 6);
    let mut captures = mount(card.clone(), Part::Captures);
    for n in 0..4 * SLOTS {
        capture(&mut captures, 100 + n, (n as usize % 3 * 7 + 1) * UNIT).unwrap();
        assert_eq!(held(&mut workouts), before);
    }
    assert!(captures.dropped() > SLOTS);
    let full = card.0.borrow().clone();
    for cut in 0.. {
        let mut card = full.clone();
        card.cut_after(cut, Tear::Noise);
        let mut captures = mount(card, Part::Captures);
        let gave = capture(&mut captures, 200, 9 * UNIT);
        let mut card = captures.into_inner();
        let was_cut = card.power_on();
        assert_eq!(held(&mut mount(card, Part::Workouts)), before, "{cut}");
        if !was_cut {
            gave.unwrap();
            break;
        }
    }
}

#[test]
fn a_part_takes_only_its_own_kind() {
    let card = claimed();
    let writes = card.0.borrow().writes;
    let mut workouts = mount(card.clone(), Part::Workouts);
    let mut captures = mount(card.clone(), Part::Captures);
    assert_eq!(open(&mut workouts, 1).map(drop), Err(Error::WrongPart));
    assert_eq!(workout(&mut captures, 1, 100), Err(Error::WrongPart));
    assert_eq!(card.0.borrow().writes, writes);
    // The turns are given back.
    assert_eq!((workout(&mut workouts, 1, 100), capture(&mut captures, 2, 100)), (Ok(1), Ok(1)));
}

/// A reader of one part holds up nothing in the other.
/// Both parts have a record 1: neither takes the other's.
#[test]
fn a_record_is_its_own_parts() {
    let card = claimed();
    let mut workouts = mount(card.clone(), Part::Workouts);
    let mut captures = mount(card.clone(), Part::Captures);
    let file = bytes(1, 9000);
    let mut unit = EMPTY[0];
    let new = New {
        header: Header {
            nonce: Nonce::new(1).unwrap(),
            start_utc: 1_798_057_805,
            zone_quarters: None,
            sport: 10,
            sub_sport: 0,
            channels: Channels::from_bits(0),
        },
        facts: Facts::default(),
        fit_len: 9000,
        raw: Raw { len: 0, crc: crc32(&[]) },
    };
    let turn = block_on(workouts.turns().turn());
    let mut d = block_on(workouts.draft(turn, &mut unit, new)).unwrap();
    let mut g = open(&mut captures, 2).unwrap();
    card.0.borrow_mut().log.clear();
    assert_eq!(block_on(captures.write(&mut d, &file)), Err(Error::Lost));
    assert_eq!(block_on(workouts.grow(&mut g, &file)), Err(Error::Lost));
    assert_eq!(block_on(workouts.close(&mut g, 60)), Err(Error::Lost));
    block_on(workouts.write(&mut d, &file)).unwrap();
    assert_eq!(block_on(captures.verify(&mut d)), Err(Error::Lost));
    while !block_on(workouts.verify(&mut d)).unwrap() {}
    assert_eq!(block_on(captures.commit(d)), Err(Error::Lost));
    assert_eq!(block_on(captures.grow(&mut g, &bytes(2, 100))), Ok(100));
    assert_eq!(block_on(captures.close(&mut g, 60)), Ok(1));

    let seq = workout(&mut workouts, 3, 9000).unwrap();
    capture(&mut captures, 4, 9000).unwrap();
    let [w, c] = [&mut workouts, &mut captures]
        .map(|a| block_on(a.record(seq)).unwrap().expect("each has a record of the number"));
    let mut out = [Sector::ZERO];
    assert_eq!(block_on(captures.read(&w, false, 0, &mut out)), Err(Error::NoSuchRecord));
    assert_eq!(block_on(captures.mark_exported(&w)), Err(Error::NoSuchRecord));
    assert_eq!(block_on(workouts.mark_exported(&c)), Err(Error::NoSuchRecord));
    assert_eq!(held(&mut captures).0.last(), Some(&c));
    assert_eq!(held(&mut workouts).0.last(), Some(&w));
}

#[test]
fn a_turn_is_its_own_parts() {
    let card = claimed();
    let mut workouts = mount(card.clone(), Part::Workouts);
    let mut captures = mount(card.clone(), Part::Captures);
    let seq = workout(&mut workouts, 1, 100).unwrap();
    let (of_workouts, of_captures) = (workouts.turns(), captures.turns());
    let new = New {
        header: match block_on(workouts.record(seq)).unwrap().unwrap().what {
            What::Workout { header, .. } => header,
            What::Capture { .. } => unreachable!(),
        },
        facts: Facts::default(),
        fit_len: 100,
        raw: Raw { len: 16, crc: crc32(&[1; 16]) },
    };
    let capture =
        Capture { recording: 1, part: 0, kind: 7, start_utc: 1_798_057_805, zone_quarters: None };
    card.0.borrow_mut().log.clear();
    let [mut unit, _] = EMPTY;
    let mut units = EMPTY;
    let turn = |turns: &'static Turns| turns.try_turn().expect("the last was given back");
    let done = block_on(workouts.draft(turn(of_captures), &mut unit, new));
    assert_eq!(done.map(drop), Err(Error::WrongPart));
    let done = block_on(workouts.confirm(turn(of_captures), &mut unit, seq, new));
    assert_eq!(done.map(drop), Err(Error::WrongPart));
    let done = block_on(captures.open(turn(of_workouts), &mut units, capture));
    assert_eq!(done.map(drop), Err(Error::WrongPart));
    let done = block_on(captures.give_up_unread(turn(of_workouts)));
    assert_eq!(done, Err(Error::WrongPart));
    assert_eq!(card.0.borrow().log, []);
    assert_eq!(block_on(workouts.give_up_unread(turn(of_workouts))), Ok(0));
}

#[test]
fn a_turn_is_refused_while_a_part_is_recorded() {
    let mut captures = mount(claimed(), Part::Captures);
    let turns = captures.turns();
    let g = open(&mut captures, 1).unwrap();
    assert!(turns.try_turn().is_none());
    assert!(turns.try_turn().is_none(), "one refused was given back");
    drop(g);
    assert!(turns.try_turn().is_some());
    assert!(turns.try_turn().is_some());
}

/// With the watch's shape: a recording goes a part at a time, and not all of it but its last bytes.
#[test]
fn a_recording_longer_than_the_ring_keeps_most_of_it() {
    let shape = Shape::new(204_800, 4096, 128, 11_264).unwrap();
    let mut card = FakeCard::new(shape.sectors());
    claim(&mut card, PLACE, shape, AREA).unwrap();
    let mut a = mount_part(card, PLACE, shape.sectors(), Part::Captures, turns()).unwrap();
    // Eight units of nine hold bytes.
    let all = 11_264 / 9 * 8 * u64::from(UNIT_BYTES);
    let page = [0xCC; UNIT];
    let mut given = 0;
    while given < 2 * all {
        let mut g = open(&mut a, 1).unwrap();
        for n in 0.. {
            if block_on(a.grow(&mut g, &page)).unwrap() == 0 {
                break;
            }
            given += u64::from(UNIT_BYTES);
            // Its first chunk is on the card, and what that reached is gone.
            if n == 1 {
                let kept: u64 = list(&mut a).0.iter().map(|r| u64::from(r.len)).sum();
                assert!(
                    kept * 100 >= (given - 2 * page.len() as u64).min(all) * 85,
                    "{kept} of {given}"
                );
            }
        }
        block_on(a.close(&mut g, 60)).unwrap();
        if given == g.kept().into() {
            // An eighth of the ring, its marks aside.
            assert_eq!(given, 1251 * u64::from(UNIT_BYTES));
        }
    }
}

#[test]
fn a_pin_is_its_own_parts() {
    let card = claimed();
    let mut workouts = mount(card.clone(), Part::Workouts);
    let mut captures = mount(card, Part::Captures);
    workout(&mut workouts, 1, 20 * UNIT).unwrap();
    capture(&mut captures, 2, 16 * UNIT).unwrap();
    let pin = workouts.pin(Who::Phone, 1).unwrap();
    assert_eq!(workout(&mut workouts, 3, 20 * UNIT), Err(Error::Pinned));
    let newest = capture(&mut captures, 4, 16 * UNIT).unwrap();
    drop(pin);
    let _pin = captures.pin(Who::Drive, newest).unwrap();
    assert_eq!(capture(&mut captures, 5, 28 * UNIT), Err(Error::Pinned));
    assert_eq!(workout(&mut workouts, 6, 20 * UNIT), Ok(2));
}

/// The drive has the files of both parts, though their numbers are the same, and none of a record
/// let go; with a table too short, it is the oldest workouts that are left out.
#[test]
fn the_drive_has_the_files_of_both_parts() {
    let card = claimed();
    let mut workouts = mount(card.clone(), Part::Workouts);
    let mut captures = mount(card.clone(), Part::Captures);
    for n in 1..=8 {
        workout(&mut workouts, n, n as usize * 1000).unwrap();
        capture(&mut captures, 100 + n, n as usize * 5000).unwrap();
    }
    let all: Vec<Record> =
        [&mut workouts, &mut captures].into_iter().flat_map(|a| held(a).0).collect();
    let of_captures = held(&mut captures).0.len();
    for short in [0, 2] {
        let mut table = vec![File::EMPTY; all.len() - short];
        let mut a = mount(card.0.borrow().clone(), Part::Workouts);
        let volume = common::volume(&mut a, &mut table).unwrap();
        let (files, _) = Reader { volume, archive: a }.files();
        let mut want: Vec<_> = all[short..].iter().map(|r| bytes(id(r), r.len as usize)).collect();
        let mut got: Vec<_> = files.values().cloned().collect();
        want.sort();
        got.sort();
        assert!(got == want, "{short}");
        let bins = files.keys().filter(|name| name.contains("capture")).count();
        assert_eq!(bins, of_captures);
    }
}

#[test]
fn a_drive_keeps_the_captures_it_shows() {
    let card = claimed();
    let mut workouts = mount(card.clone(), Part::Workouts);
    let mut captures = mount(card, Part::Captures);
    capture(&mut captures, 1, 16 * UNIT).unwrap();
    let newest = capture(&mut captures, 2, 16 * UNIT).unwrap();
    let mut table = [File::EMPTY; 1];
    let volume =
        block_on(Volume::open(&Alone::new(&mut workouts), &Alone::new(&mut captures), &mut table));
    assert_eq!(volume.as_ref().unwrap().files(), 1);
    assert_eq!(capture(&mut captures, 3, 28 * UNIT), Err(Error::Pinned));
    drop(volume);
    assert!(capture(&mut captures, 3, 28 * UNIT).unwrap() > newest);
}

/// An archive of one ring is told as such, and nothing of it is read or written.
#[test]
fn an_archive_of_one_ring_is_another_version() {
    let card = claimed();
    workout(&mut mount(card.clone(), Part::Workouts), 1, 100).unwrap();
    let mut old = common::superblock(AREA.0, PLACE, sectors(), SLOTS);
    old.0[5] = 2;
    let crc = crc32(&old.0[..508]);
    old.0[508..].copy_from_slice(&crc.to_le_bytes());
    for at in [0, 1024] {
        let mut card = card.0.borrow().clone();
        card.plant(at, &[old]).unwrap();
        assert_eq!(block_on(look(&mut card, PLACE, sectors())), Ok(Found::Version(2)));
        for part in PARTS {
            let mounted = mount_part(&mut card, PLACE, sectors(), part, turns());
            assert_eq!(mounted.err(), Some(Error::Version(2)));
        }
    }
}

/// A claim leaves nothing of either part before it.
#[test]
fn a_claim_empties_both_parts() {
    let card = claimed();
    workout(&mut mount(card.clone(), Part::Workouts), 1, 100).unwrap();
    capture(&mut mount(card.clone(), Part::Captures), 1, 100).unwrap();
    let mut card = card.0.borrow().clone();
    claim(&mut card, PLACE, common::halves(SLOTS, UNITS), AREA).unwrap();
    for part in PARTS {
        assert_eq!(held(&mut mount(&mut card, part)), (vec![], vec![]), "{part:?}");
    }
}

/// Each part found the same copy of the superblock spoiled: once one has mended it, the other leaves
/// it alone, for it may be the only one left.
#[test]
fn a_superblock_one_part_mended_is_not_written_by_the_other() {
    let card = claimed();
    card.0.borrow_mut().spoil(0);
    let mut workouts = mount(card.clone(), Part::Workouts);
    let [mut captures, mut again] = [(); 2].map(|()| mount(card.clone(), Part::Captures));
    workout(&mut workouts, 1, 100).unwrap();
    assert_eq!(block_on(again.repair()), Ok(false));
    card.0.borrow_mut().spoil(1024);
    card.0.borrow_mut().cut_after(0, Tear::Noise);
    assert_eq!(capture(&mut captures, 2, 100), Err(Error::Card(Fault::Off)));
    let mut card = card.0.borrow().clone();
    card.power_on();
    assert_eq!(held(&mut mount(card, Part::Workouts)).0.len(), 1);
}

#[test]
fn a_spoiled_superblock_is_mended_though_neither_copy_reads() {
    let card = claimed();
    card.0.borrow_mut().spoil(1024);
    let mut workouts = mount(card.clone(), Part::Workouts);
    for at in [0, 1024] {
        card.0.borrow_mut().kill(at);
    }
    assert_eq!(block_on(workouts.repair()), Ok(true));
    assert_eq!(block_on(look(&mut card.clone(), PLACE, sectors())), Ok(Found::Archive(AREA)));
}

/// It would have a first cluster and no last.
#[test]
fn a_record_without_a_file_is_not_on_the_drive() {
    let card = claimed();
    let mut workouts = mount(card.clone(), Part::Workouts);
    let mut captures = mount(card, Part::Captures);
    workout(&mut workouts, 1, 100).unwrap();
    workout(&mut workouts, 2, 0).unwrap();
    let mut table = [File::EMPTY; 3];
    let volume =
        block_on(Volume::open(&Alone::new(&mut workouts), &Alone::new(&mut captures), &mut table));
    assert_eq!(volume.unwrap().files(), 1);
}
