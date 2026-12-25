//! The archive on a card whose power is cut at every write, and over many laps.

#![allow(clippy::cast_possible_truncation)]

use embassy_futures::block_on;
use proptest::prelude::*;
use wrist_archive::fake::{FakeCard, Fault, Tear};
use wrist_archive::{
    blank, claim, look, Archive, AreaId, Card, Error, Facts, Found, Identity, New, Record, Sector,
    Shape, Unit, SECTOR,
};
use wrist_flash::plan::crc32;

const PLACE: u32 = 409_600;
const AREA: AreaId = AreaId([3; 16]);
const SLOTS: u32 = 8;
const UNITS: u32 = 21;

fn shape() -> Shape {
    let s = Shape::new(2048 + 4 * SLOTS + 8 * UNITS, SLOTS).unwrap();
    assert_eq!(s.units(), UNITS);
    s
}

type Fake = Archive<FakeCard>;

fn claimed() -> FakeCard {
    let mut card = FakeCard::new(shape().sectors());
    block_on(claim(&mut card, PLACE, shape(), AREA)).unwrap();
    card
}

fn mount(card: FakeCard) -> Fake {
    block_on(Archive::mount(card, PLACE, shape().sectors())).unwrap()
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
    let identity = Identity {
        id,
        start_utc: 1_790_000_000 + id,
        zone_quarters: Some(-20),
        sport: 10,
        sub_sport: 26,
        channels: 1,
    };
    let facts = Facts { duration: id * 3, laps: 1, heart_rate: Some((100, 150)) };
    let new = New {
        identity,
        facts,
        fit_len: fit.len() as u32,
        raw_len: raw.len() as u32,
        raw_crc: crc32(&raw),
    };
    Made { new, fit, raw }
}

fn append(a: &mut Fake, m: &Made) -> Result<u32, Error<Fault>> {
    let mut unit: Unit = [Sector::ZERO; 8];
    block_on(async {
        let mut w = a.begin(&mut unit, m.new).await?;
        // As the renderer writes, in pieces that fall across sectors and the part's end.
        for piece in [&m.fit[..], &m.raw[..]].concat().chunks(300) {
            w.write(piece).await?;
        }
        w.finish().await
    })
}

fn bytes(a: &mut Fake, r: &Record, raw: bool) -> Vec<u8> {
    let len = if raw { r.commit.raw_len } else { r.commit.fit_len } as usize;
    let mut out = vec![Sector::ZERO; len.div_ceil(SECTOR)];
    block_on(a.read(r, raw, 0, &mut out)).unwrap();
    let mut bytes: Vec<u8> = out.iter().flat_map(|s| s.0).collect();
    assert!(bytes[len..].iter().all(|&b| b == 0), "padded with zeros");
    bytes.truncate(len);
    bytes
}

fn held(a: &mut Fake) -> Vec<Record> {
    let mut all = Vec::new();
    while let Some(r) = block_on(a.next(all.last().map_or(0, |r: &Record| r.seq))).unwrap() {
        all.push(r);
    }
    all
}

/// Every record held is one of `made`, whole, and in order.
fn check(a: &mut Fake, made: &[Made]) -> Vec<u32> {
    let all = held(a);
    for r in &all {
        let m = made
            .iter()
            .find(|m| m.new.identity == r.identity)
            .expect("an activity that was archived");
        assert_eq!(r.commit.facts, m.new.facts);
        assert!(bytes(a, r, false) == m.fit, "record {} keeps its file", r.seq);
        assert!(bytes(a, r, true) == m.raw, "record {} keeps its quad-words", r.seq);
    }
    assert!(all.windows(2).all(|w| w[0].seq < w[1].seq));
    all.iter().map(|r| r.identity.id).collect()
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
    let found = block_on(a.holds(&all[1].new.identity, 4096, all[1].new.raw_crc)).unwrap().unwrap();
    assert_eq!((found.seq, found.exported), (2, false));
    assert_eq!(block_on(a.holds(&all[1].new.identity, 4096, 1)).unwrap(), None);
    assert_eq!(block_on(a.holds(&all[1].new.identity, 4080, all[1].new.raw_crc)).unwrap(), None);
    assert_eq!(block_on(a.holds(&made(6, 1, 16).new.identity, 16, 0)).unwrap(), None);
}

#[test]
fn an_area_is_an_archive_only_once_claimed() {
    let sectors = shape().sectors();
    let mut card = FakeCard::new(sectors);
    assert_eq!(block_on(look(&mut card, PLACE, sectors)), Ok(Found::Other));
    assert_eq!(
        block_on(Archive::mount(card.clone(), PLACE, sectors)).unwrap_err(),
        Error::Unclaimed
    );
    assert_eq!(card.writes, 0);
    block_on(claim(&mut card, PLACE, shape(), AREA)).unwrap();
    assert_eq!(card.writes, 2);
    assert_eq!(block_on(look(&mut card, PLACE, sectors)), Ok(Found::Archive(AREA)));
    // The same sectors somewhere else on a card are not this area's.
    assert_eq!(block_on(look(&mut card, PLACE + 8, sectors)), Ok(Found::Other));
}

#[test]
fn a_claim_leaves_nothing_of_the_archive_before() {
    let mut a = mount(claimed());
    append(&mut a, &made(1, 100, 16)).unwrap();
    let mut card = a.into_inner();
    block_on(claim(&mut card, PLACE, shape(), AreaId([4; 16]))).unwrap();
    let mut a = mount(card);
    assert_eq!(held(&mut a), []);
    assert_eq!(append(&mut a, &made(2, 100, 16)), Ok(1));
    assert_eq!(check(&mut a, &[made(2, 100, 16)]), [2]);
}

/// A claim cut at either write leaves the area as it was or claimed, and is finished by another
/// or by a repair.
#[test]
fn a_claim_cut_at_each_write_can_be_finished() {
    for before in [FakeCard::new(shape().sectors()), claimed()] {
        for cut in 0..2 {
            for tear in Tear::ALL {
                let mut card = before.clone();
                card.cut_after(cut, tear);
                let new = AreaId([9; 16]);
                assert!(block_on(claim(&mut card, PLACE, shape(), new)).is_err());
                assert!(card.power_on());
                match block_on(Archive::mount(card.clone(), PLACE, shape().sectors())) {
                    Ok(mut a) => {
                        assert!(a.area() == new || (cut == 0 && a.area() == AREA));
                        if tear == Tear::Dead {
                            // A copy that does not read is written by a claim, not a repair.
                            let at = [0, 1024][cut as usize];
                            let repaired = block_on(a.repair());
                            assert_eq!(repaired, Err(Error::Card(Fault::Unreadable(at))));
                        } else {
                            let one_differs = block_on(a.repair()).unwrap();
                            assert!(one_differs || tear == Tear::Old || tear == Tear::New);
                            let area = a.area();
                            let mut card = a.into_inner();
                            card.spoil(0);
                            assert_eq!(mount(card).area(), area, "the other copy serves");
                        }
                    }
                    Err(e) => assert_eq!((e, cut), (Error::Unclaimed, 0)),
                }
                block_on(claim(&mut card, PLACE, shape(), new)).unwrap();
                assert_eq!(mount(card).area(), new);
            }
        }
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
                    ids.iter().copied().filter(|&id| id != new.new.identity.id).collect();
                assert!(
                    kept == before
                        || after.ends_with(&[&kept[..], &[new.new.identity.id]].concat()),
                    "cut {cut} {tear:?}: {before:?} became {ids:?}"
                );
                let there = block_on(a.holds(&new.new.identity, new.new.raw_len, new.new.raw_crc));
                if tear == Tear::Dead && (cut == 0 || cut == total - 1) {
                    // The intent the next would take, or the commit of the one asked after, does
                    // not read: what is held is listed, and nothing is written on a guess.
                    assert!(matches!(there, Err(Fault::Unreadable(_))), "cut {cut}: {there:?}");
                    if cut == 0 {
                        let refused = append(&mut a, new);
                        assert!(matches!(refused, Err(Error::Card(Fault::Unreadable(_)))));
                    }
                    assert_eq!(check(&mut mount(a.into_inner()), &all), ids);
                    continue;
                }
                let there = there.unwrap();
                assert_eq!(there.is_some(), ids.len() > kept.len());
                assert_eq!(there.is_some(), cut == total - 1 && tear == Tear::New);
                if there.is_none() {
                    append(&mut a, new).unwrap();
                }
                assert_eq!(check(&mut a, &all).last(), Some(&new.new.identity.id));
                let mut a = mount(a.into_inner());
                assert_eq!(check(&mut a, &all).last(), Some(&new.new.identity.id));
            }
        }
    }
}

#[test]
fn a_misprint_is_never_committed() {
    let m = made(2, 5000, 5000);
    let mut whole = mount(claimed());
    append(&mut whole, &m).unwrap();
    let total = whole.into_inner().writes - 2;
    for at in 0..total {
        let mut a = mount(claimed());
        append(&mut a, &made(1, 50, 16)).unwrap();
        let mut card = a.into_inner();
        card.misprint = Some(at);
        let mut a = mount(card);
        assert_eq!(append(&mut a, &m), Err(Error::ReadBack), "write {at}");
        let mut a = mount(a.into_inner());
        assert_eq!(check(&mut a, &[made(1, 50, 16)]), [1]);
    }
}

#[test]
fn a_record_is_what_it_was_begun_as() {
    let mut a = mount(claimed());
    let m = made(1, 5000, 160);
    let mut unit = [Sector::ZERO; 8];
    let mut write = |new: New, bytes: &[u8]| {
        block_on(async {
            let mut w = a.begin(&mut unit, new).await?;
            w.write(bytes).await?;
            w.finish().await
        })
    };
    let all = [&m.fit[..], &m.raw[..]].concat();
    assert_eq!(write(m.new, &all[..all.len() - 1]), Err(Error::Length));
    assert_eq!(write(m.new, &[&all[..], &[0]].concat()), Err(Error::Length));
    assert_eq!(
        write(New { raw_crc: 1, ..m.new }, &all),
        Err(Error::Changed),
        "the log's page was taken"
    );
    assert_eq!(write(New { fit_len: UNITS * 4096, ..m.new }, &all), Err(Error::TooLarge));
    assert_eq!(write(New { fit_len: 0, raw_len: 0, ..m.new }, &[]), Err(Error::TooLarge));
    assert_eq!(write(m.new, &all), Ok(4), "each attempt took a number");
    assert_eq!(check(&mut a, &[m]), [1]);
}

#[test]
fn exported_records_go_without_being_counted() {
    let mut a = mount(claimed());
    let all: Vec<Made> = (1..=9).map(|id| made(id, 8000, 100)).collect();
    assert_eq!(block_on(a.room()).unwrap().units, UNITS);
    for m in &all[..7] {
        append(&mut a, m).unwrap();
    }
    assert_eq!(block_on(a.room()).unwrap().units, 0);
    block_on(a.mark_exported(1)).unwrap();
    block_on(a.mark_exported(1)).unwrap();
    assert!(held(&mut a)[0].exported);
    let room = block_on(a.room()).unwrap();
    assert_eq!((room.units, room.records), (3, 2));
    append(&mut a, &all[7]).unwrap();
    assert_eq!(a.dropped(), 0);
    append(&mut a, &all[8]).unwrap();
    assert_eq!(a.dropped(), 1, "the second had not been exported");
    assert_eq!(block_on(a.mark_exported(1)), Err(Error::NoSuchRecord));
    assert_eq!(block_on(a.mark_exported(99)), Err(Error::NoSuchRecord));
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
                assert!(matches!(block_on(a.mark_exported(id)), Ok(()) | Err(Error::NoSuchRecord)));
            }
            let (room, dropped) = (block_on(a.room()).unwrap(), a.dropped());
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
    let shape = Shape::new(2048 + 4 * 4096 + 8 * 9000, 4096).unwrap();
    let mut card = FakeCard::new(shape.sectors());
    block_on(claim(&mut card, PLACE, shape, AREA)).unwrap();
    let mut a = block_on(Archive::mount(card, PLACE, shape.sectors())).unwrap();
    for id in 1..=5000 {
        append(&mut a, &made(id, 40, 16)).unwrap();
        if [1, 2, 700, 4095, 4096, 4097, 5000].contains(&id) {
            let mut card = a.into_inner();
            let before = card.reads;
            card.cut_after(0, Tear::Old);
            a = block_on(Archive::mount(card, PLACE, shape.sectors())).unwrap();
            assert_eq!(append(&mut a, &made(id, 40, 16)), Err(Error::Card(Fault::Off)));
            let mut card = a.into_inner();
            assert!(card.reads - before < 60, "{} reads at {id}", card.reads - before);
            card.power_on();
            a = block_on(Archive::mount(card, PLACE, shape.sectors())).unwrap();
        }
    }
    assert_eq!(held(&mut a).len(), 4096);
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
        let mut finished = true;
        for (n, (fit, raw, what, at, tear, remount)) in steps.into_iter().enumerate() {
            let m = made(n as u32 + 1, fit + 1, raw / 16 * 16 + 16);
            let before = check(&mut a, &all);
            all.push(m.clone());
            // An intent the card loses is made up for by its commit alone.
            let spoil = what == 1 && finished;
            if what == 0 || spoil {
                let mut card = a.into_inner();
                if spoil {
                    card.spoil(2048 + at % (4 * SLOTS));
                } else {
                    card.cut_after(at, Tear::ALL[tear]);
                }
                a = mount_through(card);
            }
            let result = append(&mut a, &m);
            let mut card = a.into_inner();
            let cut = card.power_on();
            if let Err(Error::Card(Fault::Unreadable(_))) = result {
                // A cut left a sector dead that the append must read: nothing is written.
                prop_assert!(!cut);
                let after = check(&mut mount(card), &all);
                if spoil {
                    prop_assert!(after.iter().all(|id| before.contains(id)));
                } else {
                    prop_assert_eq!(after, before);
                }
                break;
            }
            prop_assert_eq!(result.is_ok(), !cut);
            a = if remount || cut { mount(card) } else { mount_through(card) };
            let after = check(&mut a, &all);
            let old: Vec<u32> = after.iter().copied().filter(|&id| id != m.new.identity.id).collect();
            // The last write may have been made before the power went.
            finished = old.len() < after.len();
            prop_assert!(finished || result.is_err());
            if spoil {
                // The one spoiled may go from anywhere.
                prop_assert!(old.iter().all(|id| before.contains(id)));
            } else {
                prop_assert!(before.ends_with(&old), "{:?} then {:?}", before, after);
            }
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
    block_on(card.write(0, &[table])).unwrap();
    assert_eq!(block_on(look(&mut card, PLACE, shape().sectors())).unwrap(), Found::Other);
    let mounted = block_on(Archive::mount(&mut card, PLACE, shape().sectors())).map(|_| ());
    assert_eq!(mounted, Err(Error::Unclaimed));
    assert_eq!(card.sector(0), table.0);
}

#[test]
fn an_area_is_blank_only_if_every_sector_is() {
    let sectors = 8 * 5 + 3;
    let holding = |other: Option<u32>| {
        let mut card = FakeCard::new(sectors);
        for at in 0..sectors {
            let s = if at % 2 == 0 { Sector::ZERO } else { Sector([0xFF; SECTOR]) };
            block_on(card.write(at, &[s])).unwrap();
        }
        if let Some(at) = other {
            let mut s = Sector::ZERO;
            s.0[SECTOR - 1] = 1;
            block_on(card.write(at, &[s])).unwrap();
        }
        block_on(blank(&mut card, sectors, &mut [Sector::ZERO; 8])).unwrap()
    };
    assert!(holding(None));
    for at in 0..sectors {
        assert!(!holding(Some(at)), "{at}");
    }
}
