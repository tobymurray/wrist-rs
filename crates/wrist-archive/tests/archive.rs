//! The archive on a card whose power is cut at every write, and over many laps.

#![allow(clippy::cast_possible_truncation)]

mod common;

use core::cell::Cell;

use common::{claim, keep, list, Workout as _};
use embassy_futures::block_on;
use proptest::prelude::*;
use wrist_archive::fake::{FakeCard, Fault, Tear};
use wrist_archive::{
    blank, look, Archive, AreaId, Blank, Error, Facts, Found, Holds, New, Raw, Record, Sector,
    Shape, SECTOR,
};
use wrist_flash::plan::crc32;
use wrist_workout::format::Channels;
use wrist_workout::{Header, Nonce};

const PLACE: u32 = 409_600;
const AREA: AreaId = AreaId([3; 16]);
const SLOTS: u32 = 8;
const UNITS: u32 = 21;

fn shape() -> Shape {
    common::shape(SLOTS, UNITS)
}

type Fake = Archive<FakeCard>;

fn claimed() -> FakeCard {
    let mut card = FakeCard::new(shape().sectors());
    claim(&mut card, PLACE, shape(), AREA).unwrap();
    card
}

fn mount(card: FakeCard) -> Fake {
    common::mount(card, PLACE, shape().sectors()).unwrap()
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

impl Made {
    fn bytes(&self) -> Vec<u8> {
        [&self.fit[..], &self.raw[..]].concat()
    }
}

fn append(a: &mut Fake, m: &Made) -> Result<u32, Error<Fault>> {
    common::append(a, m.new, &m.bytes())
}

fn holds(a: &mut Fake, new: &New) -> Holds {
    common::holds(a, new.header).unwrap()
}

fn bytes(a: &mut Fake, r: &Record, raw: bool) -> Vec<u8> {
    let len = if raw { r.raw().len } else { r.len } as usize;
    let mut out = vec![Sector::ZERO; len.div_ceil(SECTOR)];
    block_on(a.read(r, raw, 0, &mut out)).unwrap();
    let mut bytes: Vec<u8> = out.iter().flat_map(|s| s.0).collect();
    assert!(bytes[len..].iter().all(|&b| b == 0), "padded with zeros");
    bytes.truncate(len);
    bytes
}

fn held(a: &mut Fake) -> Vec<Record> {
    list(a).0
}

/// Every record held is one of `made`, whole, and in order.
fn check(a: &mut Fake, made: &[Made]) -> Vec<u32> {
    let all = held(a);
    for r in &all {
        let m = made
            .iter()
            .find(|m| m.new.header == r.header())
            .expect("an activity that was archived");
        assert_eq!(r.facts(), m.new.facts);
        assert!(bytes(a, r, false) == m.fit, "record {} keeps its file", r.seq);
        assert!(bytes(a, r, true) == m.raw, "record {} keeps its quad-words", r.seq);
    }
    assert!(all.windows(2).all(|w| w[0].seq < w[1].seq));
    all.iter().map(|r| r.header().nonce.get()).collect()
}

#[test]
fn what_is_archived_reads_back_after_a_mount() {
    let mut a = mount(claimed());
    assert_eq!(held(&mut a), []);
    let all = [made(4, 5000, 160), made(5, 4096, 4096), made(9, 1, 16)];
    for m in &all {
        append(&mut a, m).unwrap();
    }
    assert_eq!(check(&mut a, &all), [4, 5, 9]);
    let mut a = mount(a.into_inner());
    assert_eq!(check(&mut a, &all), [4, 5, 9]);
    let Holds::Record(found) = holds(&mut a, &all[1].new) else { panic!("held") };
    assert_eq!((found.seq, found.exported), (2, false));
    assert_eq!(holds(&mut a, &made(6, 1, 16).new), Holds::No);
}

#[test]
fn an_area_is_an_archive_only_once_claimed() {
    let sectors = shape().sectors();
    let mut card = FakeCard::new(sectors);
    assert_eq!(block_on(look(&mut card, PLACE, sectors)), Ok(Found::Other));
    assert_eq!((common::mount(card.clone(), PLACE, sectors)).unwrap_err(), Error::Unclaimed);
    assert_eq!(card.writes, 0);
    claim(&mut card, PLACE, shape(), AREA).unwrap();
    let blank = Sector::ZERO.0;
    assert!((2048..common::data(SLOTS)).all(|at| card.sector(at) == blank));
    assert_ne!(card.sector(common::data(SLOTS)), blank, "only the index is blanked");
    assert_eq!(block_on(look(&mut card, PLACE, sectors)), Ok(Found::Archive(AREA)));
    // Over blanks only the superblock is written.
    for at in [0, 1024] {
        card.plant(at, &[Sector::ZERO]).unwrap();
    }
    assert_eq!(block_on(look(&mut card, PLACE, sectors)), Ok(Found::Blank));
    let writes = card.writes;
    claim(&mut card, PLACE, shape(), AREA).unwrap();
    assert_eq!(card.writes, writes + 2);
    // The same sectors somewhere else on a card are not this area's.
    assert_eq!(block_on(look(&mut card, PLACE + 8, sectors)), Ok(Found::Other));
}

#[test]
fn a_claim_leaves_nothing_of_the_archive_before() {
    let mut a = mount(claimed());
    append(&mut a, &made(1, 100, 16)).unwrap();
    let mut card = a.into_inner();
    claim(&mut card, PLACE, shape(), AreaId([4; 16])).unwrap();
    let mut a = mount(card);
    assert_eq!(held(&mut a), []);
    assert_eq!(append(&mut a, &made(2, 100, 16)), Ok(1));
    assert_eq!(check(&mut a, &[made(2, 100, 16)]), [2]);
}

/// A claim cut at each write, over noise, an archive, one of an earlier version, and another
/// owner's: the area is what it was, the new archive, empty, or claimed by no one, and can be claimed
/// whenever it does not mount.
#[test]
fn a_claim_cut_at_each_write_can_be_finished() {
    let mut kept = mount(claimed());
    let all: Vec<Made> = (1..=10).map(|id| made(id, 5000, 160)).collect();
    for m in &all {
        append(&mut kept, m).unwrap();
    }
    let before = check(&mut kept, &all);
    let old = kept.into_inner();
    let (mut earlier, mut foreign) = (old.clone(), old.clone());
    for at in [0, 1024] {
        let mut s = Sector(earlier.sector(at));
        s.0[5] = 1;
        let crc = crc32(&s.0[..SECTOR - 4]);
        s.0[SECTOR - 4..].copy_from_slice(&crc.to_le_bytes());
        earlier.plant(at, &[s]).unwrap();
    }
    let mut boot = Sector([0x11; SECTOR]);
    boot.0[510..].copy_from_slice(&[0x55, 0xAA]);
    foreign.plant(0, &[boot]).unwrap();
    let new = AreaId([9; 16]);
    let sectors = shape().sectors();
    for (what, card) in [
        ("noise", FakeCard::new(sectors)),
        ("an archive", old),
        ("an earlier version's", earlier),
        ("another owner's", foreign),
    ] {
        let mut whole = card.clone();
        claim(&mut whole, PLACE, shape(), new).unwrap();
        for cut in 0..whole.writes - card.writes {
            for tear in Tear::ALL {
                let what = format!("{what}, cut {cut} {tear:?}");
                let mut card = card.clone();
                card.cut_after(cut, tear);
                assert!(claim(&mut card, PLACE, shape(), new).is_err(), "{what}");
                assert!(card.power_on());
                let found = block_on(look(&mut card, PLACE, sectors)).unwrap();
                match common::mount(card.clone(), PLACE, sectors) {
                    Ok(mut a) => {
                        assert_eq!(found, Found::Archive(a.area()), "{what}");
                        if a.area() == new {
                            assert_eq!(list(&mut a), (vec![], vec![]), "{what}");
                            append(&mut a, &all[0]).unwrap();
                        } else {
                            assert!(what.starts_with("an archive"), "{what}");
                            assert_eq!(check(&mut a, &all), before, "{what}");
                        }
                        block_on(a.repair()).unwrap();
                        assert!(!block_on(a.repair()).unwrap(), "{what}");
                        let area = a.area();
                        let mut card = a.into_inner();
                        if card.reads_at(0) {
                            card.spoil(0);
                            assert_eq!(mount(card).area(), area, "{what}: the other copy serves");
                        }
                    }
                    Err(e) => {
                        assert!(!matches!(found, Found::Archive(_)), "{what}: {found:?}, {e:?}");
                    }
                }
                claim(&mut card, PLACE, shape(), new).unwrap();
                assert_eq!(list(&mut mount(card)), (vec![], vec![]), "{what}");
            }
        }
    }
}

/// Copies of the superblock of two versions, which an update may leave: what looks and what mounts
/// agree, and the area can be claimed.
#[test]
fn copies_of_two_versions_are_no_archive_and_can_be_claimed() {
    for at in [0, 1024] {
        let mut card = claimed();
        let mut s = Sector(card.sector(at));
        s.0[5] = 9;
        let crc = crc32(&s.0[..SECTOR - 4]);
        s.0[SECTOR - 4..].copy_from_slice(&crc.to_le_bytes());
        card.plant(at, &[s]).unwrap();
        let sectors = shape().sectors();
        assert_eq!(block_on(look(&mut card, PLACE, sectors)), Ok(Found::Version(9)));
        let mounted = common::mount(&mut card, PLACE, sectors).map(|_| ());
        assert_eq!(mounted, Err(Error::Version(9)));
        claim(&mut card, PLACE, shape(), AREA).unwrap();
        mount(card);
    }
}

/// Appending to an archive that wraps, cut at every sector it writes and each way that can end:
/// what is held is whole, what was not let go is held, and trying again archives it.
#[test]
fn an_append_cut_at_each_write_loses_only_what_it_let_go() {
    for appended in [0, 1, 5, 9, 17] {
        let sizes = [(9000, 3000), (100, 16), (4097, 4096), (12_000, 160)];
        let all: Vec<Made> = (1..=appended + 1)
            .map(|id| made(id, sizes[id as usize % 4].0, sizes[id as usize % 4].1))
            .collect();
        let mut a = mount(claimed());
        for m in &all[..appended as usize] {
            append(&mut a, m).unwrap();
        }
        let before = check(&mut a, &all);
        let new = all.last().unwrap();
        let card = a.into_inner();
        let mut whole = mount(card.clone());
        let writes = whole.shape().units();
        append(&mut whole, new).unwrap();
        let after = check(&mut whole, &all);
        let total = whole.into_inner().writes - card.writes;
        assert!(total > 2 && total < writes * 8);
        for cut in 0..total {
            for tear in Tear::ALL {
                let mut a = mount(card.clone());
                let mut torn = {
                    a = mount({
                        let mut c = a.into_inner();
                        c.cut_after(cut, tear);
                        c
                    });
                    assert_eq!(append(&mut a, new), Err(Error::Card(Fault::Off)));
                    a.into_inner()
                };
                assert!(torn.power_on());
                let mut a = mount(torn);
                let ids = check(&mut a, &all);
                let kept: Vec<u32> =
                    ids.iter().copied().filter(|&id| id != new.new.header.nonce.get()).collect();
                assert!(
                    kept == before
                        || after.ends_with(&[&kept[..], &[new.new.header.nonce.get()]].concat()),
                    "cut {cut} {tear:?}: {before:?} became {ids:?}"
                );
                let there = holds(&mut a, &new.new);
                let whole = cut == total - 1 && tear == Tear::New;
                assert_eq!(
                    matches!(there, Holds::Record(_)),
                    whole,
                    "cut {cut} {tear:?}: {there:?}"
                );
                assert_eq!(whole, ids.len() > kept.len());
                // A commit that does not say is made again where it was, its data being whole.
                let unread = cut == total - 1 && !matches!(tear, Tear::New | Tear::Old);
                assert_eq!(
                    matches!(there, Holds::Unread(_)),
                    unread,
                    "cut {cut} {tear:?}: {there:?}"
                );
                let seq = keep(&mut a, new.new, &new.bytes()).unwrap();
                if let Holds::Unread(begun) = there {
                    assert_eq!(seq, begun);
                }
                assert_eq!(check(&mut a, &all).last(), Some(&new.new.header.nonce.get()));
                let mut a = mount(a.into_inner());
                assert_eq!(check(&mut a, &all).last(), Some(&new.new.header.nonce.get()));
            }
        }
    }
}

#[test]
fn a_misprint_is_never_committed() {
    let m = made(2, 5000, 5000);
    let mut whole = mount(claimed());
    append(&mut whole, &m).unwrap();
    let total = whole.into_inner().writes - claimed().writes;
    for at in 0..total {
        let mut a = mount(claimed());
        append(&mut a, &made(1, 50, 16)).unwrap();
        let mut card = a.into_inner();
        card.misprint = Some(at);
        let mut a = mount(card);
        // The first copy of its intent aside, for which the second serves.
        let kept = if at == 0 { Ok(2) } else { Err(Error::ReadBack) };
        assert_eq!(append(&mut a, &m), kept, "write {at}");
        let mut a = mount(a.into_inner());
        let held: &[u32] = if at == 0 { &[1, 2] } else { &[1] };
        assert_eq!(check(&mut a, &[made(1, 50, 16), made(2, 5000, 5000)]), held);
    }
}

#[test]
fn a_record_is_what_it_was_begun_as() {
    let mut a = mount(claimed());
    let m = made(1, 5000, 160);
    let mut unit = [Sector::ZERO; 8];
    let mut write = |new: New, bytes: &[u8]| {
        block_on(async {
            let turn = a.turns().workout().await;
            let mut d = a.draft(turn, &mut unit, new).await?;
            a.write(&mut d, bytes).await?;
            common::finish(&mut a, d, &[]).await
        })
    };
    let all = [&m.fit[..], &m.raw[..]].concat();
    assert_eq!(write(m.new, &all[..all.len() - 1]), Err(Error::Length));
    assert_eq!(write(m.new, &[&all[..], &[0]].concat()), Err(Error::Length));
    assert_eq!(
        write(New { raw: Raw { crc: 1, ..m.new.raw }, ..m.new }, &all),
        Err(Error::Changed),
        "the log's page was taken"
    );
    assert_eq!(write(New { fit_len: UNITS * 4096, ..m.new }, &all), Err(Error::TooLarge));
    assert_eq!(
        write(New { fit_len: 0, raw: Raw { len: 0, crc: 0 }, ..m.new }, &[]),
        Err(Error::TooLarge)
    );
    assert_eq!(write(m.new, &all), Ok(4), "each attempt took a number");
    assert_eq!(check(&mut a, &[m]), [1]);
}

#[test]
fn exported_records_go_without_being_counted() {
    let mut a = mount(claimed());
    let all: Vec<Made> = (1..=9).map(|id| made(id, 8000, 100)).collect();
    assert_eq!(common::room(&mut a).unwrap().units, UNITS);
    for m in &all[..7] {
        append(&mut a, m).unwrap();
    }
    assert_eq!(common::room(&mut a).unwrap().units, 0);
    common::export(&mut a, 1).unwrap();
    common::export(&mut a, 1).unwrap();
    assert!(held(&mut a)[0].exported);
    let room = common::room(&mut a).unwrap();
    assert_eq!((room.units, room.records), (3, 2));
    append(&mut a, &all[7]).unwrap();
    assert_eq!(a.dropped(), 0);
    append(&mut a, &all[8]).unwrap();
    assert_eq!(a.dropped(), 1, "the second had not been exported");
    assert_eq!(common::export(&mut a, 1), Err(Error::NoSuchRecord));
    assert_eq!(common::export(&mut a, 99), Err(Error::NoSuchRecord));
    assert_eq!(check(&mut a, &all), [3, 4, 5, 6, 7, 8, 9]);
}

/// At each fill of the area, with records marked exported up to each: a record of all the room
/// there is lets none go that was not exported, and one a unit larger does.
#[test]
fn a_record_of_all_the_room_there_is_costs_none_and_a_larger_one_does() {
    let mut wrapped = 0;
    for appended in 1..=12u32 {
        for exported in 0..appended {
            let mut a = mount(claimed());
            for id in 1..=appended {
                append(&mut a, &made(id, 4096 * (1 + id as usize * 5 % 7), 0)).unwrap();
            }
            for id in 1..=exported {
                assert!(matches!(common::export(&mut a, id), Ok(()) | Err(Error::NoSuchRecord)));
            }
            let (room, dropped) = (common::room(&mut a).unwrap(), a.dropped());
            let card = a.into_inner();
            let lost_with = |units: u32| {
                let mut a = mount(card.clone());
                append(&mut a, &made(99, 4096 * units as usize, 0)).unwrap();
                a.dropped()
            };
            let what = format!("{exported} of {appended} exported, {room:?}, {dropped} dropped");
            if room.records == 0 {
                assert!(lost_with(1) > 0, "{what}");
                continue;
            }
            if room.units > 0 {
                assert_eq!(lost_with(room.units), 0, "{what}");
            }
            if room.units < UNITS {
                assert!(lost_with(room.units + 1) > 0, "{what}");
                wrapped += 1;
            }
        }
    }
    assert!(wrapped > 20);
}

/// The index full before the data is.
#[test]
fn many_short_records_go_a_slot_at_a_time() {
    let mut a = mount(claimed());
    let all: Vec<Made> = (1..=30).map(|id| made(id, 40, 16)).collect();
    for (n, m) in all.iter().enumerate() {
        append(&mut a, m).unwrap();
        a = mount(a.into_inner());
        let held = check(&mut a, &all);
        assert_eq!(held.len(), (n + 1).min(SLOTS as usize), "{held:?}");
    }
}

#[test]
fn reads_stay_in_the_part_asked_for() {
    let mut a = mount(claimed());
    append(&mut a, &made(1, 5000, 160)).unwrap();
    let r = held(&mut a)[0];
    let mut out = [Sector::ZERO; 2];
    for (raw, from, ok) in [
        (false, 14, true),
        (false, 15, false),
        (true, 6, true),
        (true, 7, false),
        (false, u32::MAX, false),
    ] {
        assert_eq!(block_on(a.read(&r, raw, from, &mut out)).is_ok(), ok, "{raw} {from}");
    }
}

#[test]
fn a_mount_reads_little_of_a_large_index() {
    let shape = common::shape(4096, 9000);
    let mut card = FakeCard::new(shape.sectors());
    claim(&mut card, PLACE, shape, AREA).unwrap();
    let mut a = common::mount(card, PLACE, shape.sectors()).unwrap();
    for id in 1..=5000 {
        append(&mut a, &made(id, 40, 16)).unwrap();
        if [1, 2, 700, 4095, 4096, 4097, 5000].contains(&id) {
            let mut card = a.into_inner();
            let before = card.reads;
            card.cut_after(0, Tear::Old);
            a = common::mount(card, PLACE, shape.sectors()).unwrap();
            assert_eq!(append(&mut a, &made(id, 40, 16)), Err(Error::Card(Fault::Off)));
            let mut card = a.into_inner();
            assert!(card.reads - before < 80, "{} reads at {id}", card.reads - before);
            card.power_on();
            a = common::mount(card, PLACE, shape.sectors()).unwrap();
        }
    }
    assert_eq!(held(&mut a).len(), 4096);
}

/// Whether, if index sector `at` is a copy of an intent, the other copy is blank or whole.
fn other_copy_says(card: &FakeCard, at: u32) -> bool {
    let slot = (0..SLOTS).find(|&slot| common::intents(SLOTS, slot).contains(&at));
    slot.is_none_or(|slot| {
        common::intents(SLOTS, slot).into_iter().filter(|&other| other != at).all(|other| {
            let s = card.sector(other);
            let crc = crc32(&s[..SECTOR - 4]).to_le_bytes();
            card.reads_at(other) && (s == [0; SECTOR] || s[SECTOR - 4..] == crc)
        })
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// Whatever is archived, cut, spoiled and remounted, what is held is whole, in order and the
    /// newest, and nothing goes but the oldest.
    #[test]
    fn any_history_holds_the_newest_whole(
        steps in prop::collection::vec((0usize..30_000, 0usize..9_000, 0u8..6, 0u32..60, 0usize..5, any::<bool>()), 1..40),
    ) {
        let mut a = mount(claimed());
        let mut all: Vec<Made> = Vec::new();
        for (n, (fit, raw, what, at, tear, remount)) in steps.into_iter().enumerate() {
            let m = made(n as u32 + 1, fit + 1, raw / 16 * 16 + 16);
            let before = check(&mut a, &all);
            // A cut in a slot two of whose sectors were spoiled before leaves nothing that reads.
            let gone = common::give_up(&mut a).unwrap() as usize;
            all.push(m.clone());
            // One sector lost of the index costs at most the record whose commit it was.
            let spoiled = (what == 1).then_some(2048 + at % (5 * SLOTS));
            if what == 0 || spoiled.is_some() {
                let mut card = a.into_inner();
                if let Some(at) = spoiled {
                    // The head may have one copy only, after a cut.
                    let mut a = mount(card);
                    block_on(a.repair()).unwrap();
                    card = a.into_inner();
                    // Not the second of two copies: that is two faults.
                    if other_copy_says(&card, at) {
                        if tear == 0 {
                            card.kill(at);
                        } else {
                            card.spoil(at);
                        }
                    }
                } else {
                    card.cut_after(at, Tear::ALL[tear]);
                }
                a = mount_through(card);
            }
            let result = append(&mut a, &m);
            let mut card = a.into_inner();
            let cut = card.power_on();
            prop_assert_eq!(result.is_ok(), !cut);
            a = if remount || cut { mount(card) } else { mount_through(card) };
            let after = check(&mut a, &all);
            let old: Vec<u32> = after.iter().copied().filter(|&id| id != m.new.header.nonce.get()).collect();
            // The last write may have been made before the power went.
            prop_assert!(old.len() < after.len() || result.is_err());
            let commit = spoiled.is_some_and(|at| at < 2048 + 4 * SLOTS && at % 4 == 1);
            prop_assert!(old.iter().all(|id| before.contains(id)));
            let oldest = old.first().copied().unwrap_or(u32::MAX);
            let missing = before.iter().filter(|&&id| id > oldest && !old.contains(&id)).count();
            prop_assert!(missing <= gone + usize::from(commit), "{:?} then {:?}", before, after);
        }
    }
}

/// [`mount`], for a card whose power may be about to go: a mount writes nothing.
fn mount_through(card: FakeCard) -> Fake {
    let writes = card.writes;
    let a = mount(card);
    let card = a.into_inner();
    assert_eq!(card.writes, writes);
    mount(card)
}

/// A computer or the stock firmware formats the area, and does not reach the superblock's copy.
#[test]
fn an_area_someone_else_formatted_is_not_an_archive() {
    let mut a = mount(claimed());
    append(&mut a, &made(1, 600, 32)).unwrap();
    let mut card = a.into_inner();
    let mut table = Sector::ZERO;
    table.0[450] = 7;
    table.0[510..].copy_from_slice(&[0x55, 0xAA]);
    card.plant(0, &[table]).unwrap();
    assert_eq!(block_on(look(&mut card, PLACE, shape().sectors())).unwrap(), Found::Other);
    let mounted = common::mount(&mut card, PLACE, shape().sectors()).map(|_| ());
    assert_eq!(mounted, Err(Error::Unclaimed));
    assert_eq!(card.sector(0), table.0);
}

/// What a look over the area comes to, and how many pieces it found blank.
fn looked_over(card: &mut FakeCard, sectors: u32, known: Option<u32>) -> (Blank, u32) {
    let pieces = Cell::new(0);
    let found = block_on(blank(card, sectors, &mut [Sector::ZERO; 8], known, async || {
        pieces.set(pieces.get() + 1);
    }));
    (found.unwrap(), pieces.get())
}

fn blank_card(sectors: u32) -> FakeCard {
    let mut card = FakeCard::new(sectors);
    for at in 0..sectors {
        let s = if at % 2 == 0 { Sector::ZERO } else { Sector([0xFF; SECTOR]) };
        card.plant(at, &[s]).unwrap();
    }
    card
}

#[test]
fn an_area_is_blank_only_if_every_sector_reads_and_is() {
    // Past the superblocks, whose sectors tell whether the card answers.
    let sectors = 1024 + 8 * 2 + 3;
    assert_eq!(looked_over(&mut blank_card(sectors), sectors, None), (Blank::Yes, 131));
    for at in (0..20).chain(1015..sectors) {
        let mut card = blank_card(sectors);
        let mut s = Sector::ZERO;
        s.0[SECTOR - 1] = 1;
        card.plant(at, &[s]).unwrap();
        assert_eq!(looked_over(&mut card, sectors, None), (Blank::Not(at), at / 8));
        assert_eq!(looked_over(&mut card, sectors, Some(at)), (Blank::Not(at), 0), "at once");
        let mut card = blank_card(sectors);
        card.kill(at);
        assert_eq!(looked_over(&mut card, sectors, None), (Blank::Unread(at), at / 8));
        assert_eq!(looked_over(&mut card, sectors, Some(at)), (Blank::Unread(at), 0));
    }
    // What was in the way has gone, or was in no such area: all of it is read.
    for known in [0, 9, sectors - 1] {
        assert_eq!(looked_over(&mut blank_card(sectors), sectors, Some(known)), (Blank::Yes, 132));
    }
    assert_eq!(looked_over(&mut blank_card(sectors), sectors, Some(sectors)), (Blank::Yes, 131));
}

#[test]
fn an_area_whose_card_goes_away_is_not_said_to_be_blank_or_not() {
    let sectors = 1024 + 8;
    let mut card = blank_card(sectors);
    card.vanish(1000);
    let looked = block_on(blank(&mut card, sectors, &mut [Sector::ZERO; 8], None, async || {}));
    assert_eq!(looked, Err(Fault::Failed));
}
