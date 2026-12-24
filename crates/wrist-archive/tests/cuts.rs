//! Power cuts a card may make worse: a write whose sectors land in any order, a second cut while
//! the first is being recovered from, sectors spoiled beside the one written, and a cache that
//! loses what it reported done.

#![allow(clippy::cast_possible_truncation)]

use embassy_futures::block_on;
use wrist_archive::fake::{FakeCard, Fault, Tear};
use wrist_archive::{
    claim, Archive, AreaId, Error, Facts, Identity, New, Record, Sector, Shape, Unit, SECTOR,
};
use wrist_flash::plan::crc32;

const PLACE: u32 = 409_600;
const AREA: AreaId = AreaId([3; 16]);
const SLOTS: u32 = 8;
const UNITS: u32 = 21;
const INDEX: u32 = 2048;
const DATA: u32 = INDEX + 4 * SLOTS;

fn shape() -> Shape {
    let s = Shape::new(DATA + 8 * UNITS, SLOTS).unwrap();
    assert_eq!(s.units(), UNITS);
    s
}

type Fake = Archive<FakeCard>;

fn claimed() -> FakeCard {
    let mut card = FakeCard::new(shape().sectors());
    block_on(claim(&mut card, PLACE, shape(), AREA)).unwrap();
    card
}

fn try_mount(card: FakeCard) -> Result<Fake, Error<Fault>> {
    block_on(Archive::mount(card, PLACE, shape().sectors()))
}

fn mount(card: FakeCard) -> Fake {
    try_mount(card).unwrap()
}

#[derive(Clone, Debug)]
struct Made {
    new: New,
    fit: Vec<u8>,
    raw: Vec<u8>,
}

fn made(id: u32) -> Made {
    const SIZES: [(usize, usize); 4] = [(9000, 3000), (100, 16), (4097, 4096), (12_000, 160)];
    let (fit, raw) = SIZES[id as usize % 4];
    let bytes = |n: usize, salt: u32| {
        (0..n)
            .map(|i| (i as u32 ^ id.wrapping_mul(0x9E37) ^ salt).to_le_bytes()[0] | 1)
            .collect::<Vec<u8>>()
    };
    let (fit, raw) = (bytes(fit, 0), bytes(raw, 0x55));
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

fn append(a: &mut Fake, m: &Made) -> Result<u32, Error<Fault>> {
    let mut unit: Unit = [Sector::ZERO; 8];
    block_on(async {
        let mut w = a.begin(&mut unit, m.new).await?;
        w.write(&m.fit).await?;
        w.write(&m.raw).await?;
        w.finish().await
    })
}

fn held(a: &mut Fake) -> Vec<Record> {
    let mut all = Vec::new();
    while let Some(r) = block_on(a.next(all.last().map_or(0, |r: &Record| r.seq))).unwrap() {
        all.push(r);
    }
    all
}

fn part(a: &mut Fake, r: &Record, raw: bool) -> Vec<u8> {
    let len = if raw { r.commit.raw_len } else { r.commit.fit_len } as usize;
    let mut out = vec![Sector::ZERO; len.div_ceil(SECTOR)];
    block_on(a.read(r, raw, 0, &mut out)).unwrap();
    out.iter().flat_map(|s| s.0).take(len).collect()
}

fn whole(a: &mut Fake, r: &Record) -> bool {
    let m = made(r.identity.id);
    r.identity == m.new.identity && part(a, r, false) == m.fit && part(a, r, true) == m.raw
}

/// The activities held, each whole and in order.
fn check(a: &mut Fake) -> Vec<u32> {
    let all = held(a);
    for r in &all {
        assert!(whole(a, r), "record {} is workout {}'s", r.seq, r.identity.id);
    }
    assert!(all.windows(2).all(|w| w[0].seq < w[1].seq));
    all.iter().map(|r| r.identity.id).collect()
}

/// An archive of workouts 1 to `n`, and the workouts it then holds.
fn archive_of(n: u32) -> (FakeCard, Vec<u32>) {
    let mut a = mount(claimed());
    for id in 1..=n {
        append(&mut a, &made(id)).unwrap();
    }
    let before = check(&mut a);
    (a.into_inner(), before)
}

/// Where each call to write of appending `m` to `card` writes, and how many sectors.
fn calls_of(card: &FakeCard, m: &Made) -> Vec<(u32, u32)> {
    let mut a = mount(card.clone());
    append(&mut a, m).unwrap();
    a.into_inner().log.split_off(card.log.len())
}

/// After a cut in appending `id`, what is held is whole, none but the oldest has gone, and the
/// workout is there only if `may_hold`; then it is appended, and held. `None` if a sector the cut
/// left dead keeps the archive from saying whether it holds the workout: nothing is then written.
fn check_cut(
    torn: FakeCard,
    before: &[u32],
    id: u32,
    may_hold: bool,
    what: &str,
) -> Option<FakeCard> {
    let mut a = mount(torn);
    let ids = check(&mut a);
    let kept: Vec<u32> = ids.iter().copied().filter(|&held| held != id).collect();
    assert!(before.ends_with(&kept), "{what}: {before:?} became {ids:?}");
    let new = made(id).new;
    let there = match block_on(a.holds(&new.identity, new.raw_len, new.raw_crc)) {
        Err(Fault::Unreadable(at)) => {
            assert!(!a.into_inner().reads_at(at), "{what}");
            return None;
        }
        there => there.unwrap().is_some(),
    };
    assert_eq!(there, ids.len() > kept.len(), "{what}");
    assert!(may_hold || !there, "{what}: held before its commit was written");
    Some(a.into_inner())
}

/// Every call of an append cut with each subset of its sectors landed, and with the landed ones
/// torn each way.
#[test]
fn a_write_whose_sectors_land_in_any_subset_loses_only_what_the_append_let_go() {
    for appended in [0, 5, 9, 17] {
        let (card, before) = archive_of(appended);
        let id = appended + 1;
        let calls = calls_of(&card, &made(id));
        assert!(calls.len() > 3 && calls.iter().any(|c| c.1 == 8), "{calls:?}");
        for (call, &(_, len)) in calls.iter().enumerate() {
            let last = call + 1 == calls.len();
            for landed in 0..1u32 << len {
                for torn in [None, Some(Tear::Half), Some(Tear::Noise)] {
                    if torn.is_some() && (landed == 0 || landed % 7 != 1) {
                        continue;
                    }
                    let ends: Vec<(i64, Tear)> = (0..len)
                        .filter(|n| landed >> n & 1 == 1)
                        .map(|n| (i64::from(n), torn.filter(|_| n % 2 == 0).unwrap_or(Tear::New)))
                        .collect();
                    let what = format!("{appended} held, call {call}, {ends:?}");
                    let mut c = card.clone();
                    c.cut_in_call(call as u32, ends);
                    let mut a = mount(c);
                    assert_eq!(append(&mut a, &made(id)), Err(Error::Card(Fault::Off)), "{what}");
                    let mut c = a.into_inner();
                    assert!(c.power_on());
                    let may_hold = last && landed == 1 && torn.is_none();
                    let mut a = mount(check_cut(c, &before, id, may_hold, &what).unwrap());
                    let there = held(&mut a).iter().any(|r| r.identity.id == id);
                    assert_eq!(there, may_hold, "{what}");
                    if !there {
                        append(&mut a, &made(id)).unwrap();
                    }
                    let mut a = mount(a.into_inner());
                    assert_eq!(check(&mut a).last(), Some(&id), "{what}");
                }
            }
        }
    }
}

/// An append cut, tried again and cut again at every write, then tried a third time.
#[test]
fn a_second_cut_while_trying_again_loses_only_the_oldest_and_the_third_try_holds() {
    for appended in [0, 5, 9, 17] {
        let (card, before) = archive_of(appended);
        let id = appended + 1;
        let total: u32 = calls_of(&card, &made(id)).iter().map(|c| c.1).sum();
        for first in (0..total).step_by(7).chain([total - 2, total - 1]) {
            for tear in Tear::ALL {
                let mut c = card.clone();
                c.cut_after(first, tear);
                let mut a = mount(c);
                assert!(append(&mut a, &made(id)).is_err());
                let mut c = a.into_inner();
                assert!(c.power_on());
                // Torn dead, the intent the next would take or the commit asked after.
                let dead = |tear, cut, last| tear == Tear::Dead && (cut == 0 || cut == last);
                let once = check_cut(c, &before, id, first == total - 1, "the first cut");
                assert_eq!(once.is_none(), dead(tear, first, total - 1), "{first} {tear:?}");
                let Some(once) = once else { continue };
                if held(&mut mount(once.clone())).iter().any(|r| r.identity.id == id) {
                    continue;
                }
                let again: u32 = calls_of(&once, &made(id)).iter().map(|c| c.1).sum();
                for second in 0..again {
                    for tear2 in Tear::ALL {
                        let what = format!(
                            "{appended} held, cut {first} {tear:?}, then {second} {tear2:?}"
                        );
                        let mut c = once.clone();
                        c.cut_after(second, tear2);
                        let mut a = mount(c);
                        assert!(append(&mut a, &made(id)).is_err(), "{what}");
                        let mut c = a.into_inner();
                        assert!(c.power_on());
                        let cut = check_cut(c, &before, id, second == again - 1, &what);
                        assert_eq!(cut.is_none(), dead(tear2, second, again - 1), "{what}");
                        let Some(cut) = cut else { continue };
                        let mut a = mount(cut);
                        if !held(&mut a).iter().any(|r| r.identity.id == id) {
                            append(&mut a, &made(id)).unwrap();
                        }
                        let mut a = mount(a.into_inner());
                        let ids = check(&mut a);
                        assert_eq!(ids.last(), Some(&id), "{what}");
                        assert_eq!(ids.iter().filter(|&&held| held == id).count(), 1, "{what}");
                    }
                }
            }
        }
    }
}

/// A claim cut, then claimed again and cut again, or repaired and cut: the area is the old
/// archive, the new one, or not one, never a mix, and a claim then finishes it.
#[test]
fn a_claim_or_a_repair_cut_twice_leaves_one_archive_or_none() {
    let (old, held_before) = archive_of(3);
    let new = AreaId([9; 16]);
    for cut in 0..2 {
        for tear in Tear::ALL {
            let mut once = old.clone();
            once.cut_after(cut, tear);
            assert!(block_on(claim(&mut once, PLACE, shape(), new)).is_err());
            assert!(once.power_on());
            for cut2 in 0..2 {
                for tear2 in Tear::ALL {
                    let what = format!("{cut} {tear:?}, then {cut2} {tear2:?}");
                    let mut twice = once.clone();
                    twice.cut_after(cut2, tear2);
                    assert!(block_on(claim(&mut twice, PLACE, shape(), new)).is_err());
                    assert!(twice.power_on());
                    check_claimed(twice, new, &held_before, &what);

                    let Ok(mut a) = try_mount(once.clone()) else { continue };
                    let mut c = a.into_inner();
                    c.cut_after(0, tear2);
                    a = mount(c);
                    let repaired = block_on(a.repair());
                    let mut c = a.into_inner();
                    if tear == Tear::Dead {
                        // The copy the claim left dead is not written by a repair.
                        assert!(matches!(repaired, Err(Error::Card(Fault::Unreadable(_)))));
                        assert!(!c.power_on(), "{what}");
                    } else {
                        assert_eq!(repaired.is_err(), c.power_on(), "{what}");
                    }
                    check_claimed(c, new, &held_before, &what);
                }
            }
        }
    }
}

fn check_claimed(mut card: FakeCard, new: AreaId, held_before: &[u32], what: &str) {
    match try_mount(card.clone()) {
        Ok(mut a) if a.area() == AREA => assert_eq!(check(&mut a), held_before, "{what}"),
        Ok(mut a) => {
            assert_eq!(a.area(), new, "{what}");
            assert_eq!(held(&mut a), [], "{what}");
        }
        // With neither copy reading it is the card's error, until the claim is made again.
        Err(Error::Card(Fault::Unreadable(_))) => {
            assert!(!card.reads_at(0) && !card.reads_at(1024), "{what}");
        }
        Err(e) => assert_eq!(e, Error::Unclaimed, "{what}"),
    }
    block_on(claim(&mut card, PLACE, shape(), new)).unwrap();
    let mut a = mount(card);
    assert_eq!((a.area(), held(&mut a)), (new, vec![]), "{what}");
    assert!(!block_on(a.repair()).unwrap(), "{what}");
}

/// The sectors of the group of `group` that `at` is in.
fn group_of(at: u32, group: u32) -> std::ops::Range<u32> {
    let first = at / group * group;
    first..first + group
}

/// Where workouts 1 to `n`, archived in turn, have their slots and their data.
fn places(n: u32) -> Vec<(u32, std::ops::Range<u32>, std::ops::Range<u32>)> {
    let mut end = 0;
    (1..=n)
        .map(|id| {
            let m = made(id);
            let units = m.new.fit_len.div_ceil(4096) + m.new.raw_len.div_ceil(4096);
            let start = if end + units <= UNITS { end } else { 0 };
            end = start + units;
            let slot = INDEX + id % SLOTS * 4;
            (id, slot..slot + 4, DATA + start * 8..DATA + end * 8)
        })
        .collect()
}

/// A cut that spoils the written sectors' neighbours, in groups as a card's pages may be. A record
/// is missing only if its slot is in a group written to. One reads wrong only if its data is, or if
/// a newer record's slot is: the archive then knows only an older record as its newest, and lists
/// again what the newer ones let go and wrote over.
#[test]
fn a_cut_that_spoils_neighbours_harms_only_the_records_in_the_groups_written() {
    let mut harmed = [0u32; 3];
    for appended in [5, 6, 9, 10, 17] {
        let (card, before) = archive_of(appended);
        let id = appended + 1;
        for group in [8, 16, 32] {
            for (call, &(at, len)) in calls_of(&card, &made(id)).iter().enumerate() {
                let near: Vec<u32> = group_of(at, group)
                    .chain(group_of(at + len - 1, group))
                    .filter(|&n| n < shape().sectors() && !(at..at + len).contains(&n))
                    .collect();
                let hit = |sectors: &std::ops::Range<u32>| near.iter().any(|n| sectors.contains(n));
                let places = places(appended + 1);
                let slot_near = |id: u32| places.iter().any(|(p, slot, _)| *p == id && hit(slot));
                let data_near = |id: u32| places.iter().any(|(p, _, data)| *p == id && hit(data));
                for pick in 0..4usize {
                    let spoiled: Vec<(i64, Tear)> = near
                        .iter()
                        .enumerate()
                        .filter(|(n, _)| pick == 0 || (n + pick) % 3 == 0)
                        .map(|(_, &n)| (i64::from(n) - i64::from(at), Tear::Noise))
                        .collect();
                    let what =
                        format!("{appended} held, group {group}, call {call} at {at}, {pick}");
                    let mut c = card.clone();
                    c.cut_in_call(call as u32, spoiled);
                    let mut a = mount(c);
                    assert!(append(&mut a, &made(id)).is_err(), "{what}");
                    let mut c = a.into_inner();
                    assert!(c.power_on());
                    let mut a = mount(c);
                    let after = held(&mut a);
                    for r in &after {
                        let is_whole = whole(&mut a, r);
                        let id = r.identity.id;
                        let stale = (id + 1..=appended + 1).any(&slot_near);
                        assert!(
                            is_whole || data_near(id) || stale,
                            "{what}: {} reads wrong",
                            r.seq
                        );
                        harmed[1] += u32::from(!is_whole && data_near(id));
                        harmed[2] += u32::from(!is_whole && !data_near(id));
                    }
                    let ids: Vec<u32> = after.iter().map(|r| r.identity.id).collect();
                    // One let go comes back only if a newer record's slot was in a group written.
                    for back in ids.iter().filter(|id| !before.contains(id)) {
                        assert!((back + 1..=appended + 1).any(&slot_near), "{what}: {ids:?}");
                    }
                    let far = |ids: &[u32]| -> Vec<u32> {
                        ids.iter()
                            .copied()
                            .filter(|&id| before.contains(&id) && !slot_near(id))
                            .collect()
                    };
                    assert!(
                        far(&before).ends_with(&far(&ids)),
                        "{what}: {before:?} became {ids:?}"
                    );
                    let oldest = ids.first().copied().unwrap_or(u32::MAX);
                    harmed[0] +=
                        before.iter().filter(|&&b| b > oldest && !ids.contains(&b)).count() as u32;
                    append(&mut a, &made(id)).unwrap();
                    let mut a = mount(a.into_inner());
                    assert_eq!(held(&mut a).last().map(|r| r.identity.id), Some(id), "{what}");
                }
            }
        }
    }
    assert!(harmed.iter().all(|&n| n > 0), "the cuts reach records: {harmed:?}");
}

/// A card whose cache is on, against what the archive relies on, and loses any of the writes it
/// reported done. Only the records begun, or let go, while the cache held their writes are
/// missing or read wrong; the rest are as they were, and the archive goes on.
#[test]
fn a_cache_that_forgets_harms_only_records_begun_or_let_go_while_it_held_them() {
    let mut harmed = [0u32; 2];
    for appended in [3, 9, 17] {
        let (mut card, before) = archive_of(appended);
        card.cache = 10_000;
        let mut a = mount(card);
        let new = [appended + 1, appended + 2];
        for id in new {
            append(&mut a, &made(id)).unwrap();
        }
        let after = check(&mut a);
        let card = a.into_inner();
        let in_doubt = |id: u32| new.contains(&id) || !after.contains(&id);
        for pick in 0..200u32 {
            let what = format!("{appended} held, pick {pick}");
            let mut c = card.clone();
            c.cut_now();
            let mut x = u64::from(pick) | 1 << 40;
            assert!(c.power_on_losing(|n, at| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                match pick {
                    0 => true,
                    1 => at < DATA,
                    2 => at >= DATA,
                    3 => n % 2 == 0,
                    4 => at < DATA && n < 20,
                    _ => x % u64::from(pick % 7 + 2) == 0,
                }
            }));
            let mut a = mount(c);
            let listed = held(&mut a);
            for r in &listed {
                let is_whole = whole(&mut a, r);
                assert!(is_whole || in_doubt(r.identity.id), "{what}: {} reads wrong", r.seq);
                harmed[1] += u32::from(!is_whole);
            }
            let ids: Vec<u32> = listed.iter().map(|r| r.identity.id).collect();
            for id in before.iter().filter(|&&id| !in_doubt(id)) {
                assert!(ids.contains(id), "{what}: {id} went from {before:?}, leaving {ids:?}");
            }
            harmed[0] += new.iter().filter(|id| !ids.contains(id)).count() as u32;
            let next = appended + 3;
            append(&mut a, &made(next)).unwrap();
            let mut a = mount(a.into_inner());
            assert_eq!(held(&mut a).last().map(|r| r.identity.id), Some(next), "{what}");
        }
    }
    assert!(harmed[0] > 0 && harmed[1] > 0, "the cache loses records: {harmed:?}");
}
