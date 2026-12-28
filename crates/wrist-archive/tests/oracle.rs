//! The simulated card's own account of the records on it catches an archive that writes over one
//! it goes on to list, or replaces a record's commit with another's.

mod common;

use common::{claim, list};
use embassy_futures::block_on;
use wrist_archive::fake::{self, FakeCard};
use wrist_archive::{AreaId, Card, Facts, New, Raw, Sector};
use wrist_flash::plan::crc32;
use wrist_workout::format::Channels;
use wrist_workout::{Header, Nonce};

const PLACE: u32 = 409_600;
const AREA: [u8; 16] = [3; 16];
const SLOTS: u32 = 8;
const DATA: u32 = 2048 + 5 * SLOTS;

/// A card with workouts 1 to 3, of two units each.
fn held() -> FakeCard {
    let shape = common::shape(SLOTS, 21);
    let mut card = FakeCard::new(shape.sectors());
    claim(&mut card, PLACE, shape, AreaId(AREA)).unwrap();
    let mut a = common::mount(card, PLACE, shape.sectors()).unwrap();
    for id in 1..=3 {
        let header = Header {
            nonce: Nonce::new(id).unwrap(),
            start_utc: 1_790_000_000,
            zone_quarters: None,
            sport: 10,
            sub_sport: 26,
            channels: Channels::from_bits(1),
        };
        let (fit, raw) = (vec![u8::try_from(id).unwrap(); 4000], vec![7; 16]);
        let raw_of = Raw { len: 16, crc: crc32(&raw) };
        let new = New { header, facts: Facts::default(), fit_len: 4000, raw: raw_of };
        assert_eq!(common::append(&mut a, new, &[fit, raw].concat()), Ok(id));
    }
    a.into_inner()
}

fn listed(card: FakeCard) -> Vec<u32> {
    let sectors = common::shape(SLOTS, 21).sectors();
    list(&mut common::mount(card, PLACE, sectors).unwrap()).0.iter().map(|r| r.seq).collect()
}

#[test]
fn records_as_the_archive_wrote_them_are_listed() {
    assert_eq!(listed(held()), [1, 2, 3]);
}

#[test]
#[should_panic(expected = "record 2 is listed, and the archive wrote over it")]
fn a_record_the_archive_wrote_over_is_not_to_be_listed() {
    let mut card = held();
    block_on(card.write(DATA + 8 * 2 + 3, &[Sector([0x55; 512])])).unwrap();
    listed(card);
}

#[test]
fn a_write_that_changes_nothing_is_not_one_over_a_record() {
    let mut card = held();
    let at = DATA + 8 * 2 + 3;
    let same = Sector(card.sector(at));
    block_on(card.write(at, &[same])).unwrap();
    assert_eq!(listed(card), [1, 2, 3]);
}

#[test]
fn what_another_owner_or_a_test_writes_is_not_the_archives_doing() {
    let mut card = held();
    card.plant(DATA + 8 * 2 + 3, &[Sector([0x55; 512])]).unwrap();
    assert_eq!(listed(card), [1, 2, 3]);
}

#[test]
fn a_commit_replaced_by_one_that_says_other_data_is_told() {
    let mut card = held();
    let [slot, _] = common::intents(SLOTS, 2);
    let intent = Sector(card.sector(slot));
    let other = common::commit(AREA, 2, &intent, (2, 2), 1, (3999, 16));
    block_on(card.write(slot + 1, &[other])).unwrap();
    let broken = fake::broken();
    assert!(broken.iter().any(|b| b.starts_with("the commit of record 2 ")), "{broken:?}");

    let mut card = held();
    card.plant(slot + 1, &[other]).unwrap();
    assert_eq!(fake::broken(), [] as [String; 0]);
}
