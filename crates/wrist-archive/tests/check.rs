//! Every record read and its CRCs compared.

#![allow(clippy::cast_possible_truncation)]

mod common;

use common::claim;
use embassy_futures::block_on;
use wrist_archive::fake::{Alone, FakeCard, Fault, Sick};
use wrist_archive::{
    check, Archive, AreaId, Capture, Checked, Error, Facts, New, Raw, Record, Sector, State, Unit,
};
use wrist_flash::plan::crc32;
use wrist_workout::format::Channels;
use wrist_workout::{Header, Nonce};

const PLACE: u32 = 409_600;
const SLOTS: u32 = 16;
const UNITS: u32 = 60;
const DATA: u32 = 2048 + 5 * SLOTS;
const NO_UNIT: Unit = [Sector::ZERO; 8];

const FIT: usize = 9_000;
const RAW: usize = 6_000;
const WHOLE: Checked = Checked { file: State::Whole, raw: Some(State::Whole) };

fn mount(card: FakeCard) -> Archive<FakeCard> {
    common::mount(card, PLACE, common::shape(SLOTS, UNITS).sectors()).unwrap()
}

fn archive() -> Archive<FakeCard> {
    let shape = common::shape(SLOTS, UNITS);
    let mut card = FakeCard::new(shape.sectors());
    claim(&mut card, PLACE, shape, AreaId([5; 16])).unwrap();
    mount(card)
}

fn bytes(len: usize) -> Vec<u8> {
    (0..len as u32).map(|i| ((i * 7) ^ (i >> 8)).to_le_bytes()[0] | 1).collect()
}

/// Its FIT file takes the data's first three units, and its quad-words the next two.
fn workout(a: &mut Archive<FakeCard>, id: u32) -> Record {
    let header = Header {
        nonce: Nonce::new(id).unwrap(),
        start_utc: 1_798_057_805,
        zone_quarters: None,
        sport: 10,
        sub_sport: 0,
        channels: Channels::from_bits(0),
    };
    let all = bytes(FIT + RAW);
    let raw = Raw { len: RAW as u32, crc: crc32(&all[FIT..]) };
    let new = New { header, facts: Facts::default(), fit_len: FIT as u32, raw };
    let seq = common::append(a, new, &all).unwrap();
    block_on(a.record(seq)).unwrap().unwrap()
}

/// A part of `len` bytes, closed or cut after what it had marked.
fn capture(a: &mut Archive<FakeCard>, len: usize, close: bool) -> Record {
    let mut units = [NO_UNIT; 2];
    let capture =
        Capture { recording: 1, part: 0, kind: 7, start_utc: 1_798_057_805, zone_quarters: None };
    let seq = block_on(async {
        let turn = a.turns().stream().await;
        let mut g = a.open(turn, &mut units, capture).await.unwrap();
        for piece in bytes(len).chunks(512) {
            assert_eq!(a.grow(&mut g, piece).await, Ok(piece.len()));
        }
        if close {
            a.close(&mut g, 60).await.unwrap();
        }
        g.seq()
    });
    block_on(a.record(seq)).unwrap().unwrap()
}

fn checked(a: &mut Archive<FakeCard>, r: &Record) -> Result<Option<Checked>, Error<Fault>> {
    block_on(check(&Alone::new(a), r, &mut { NO_UNIT }))
}

/// `r`, with its card changed since it was written.
fn after(a: Archive<FakeCard>, r: &Record, change: impl FnOnce(&mut FakeCard)) -> Checked {
    let mut card = a.into_inner();
    change(&mut card);
    checked(&mut mount(card), r).unwrap().unwrap()
}

#[test]
fn each_part_of_a_workout_is_told_apart() {
    let kept = || {
        let mut a = archive();
        let r = workout(&mut a, 1);
        (a, r)
    };
    let (mut a, r) = kept();
    assert_eq!(checked(&mut a, &r), Ok(Some(WHOLE)));
    assert!(WHOLE.is_whole());
    let (file_end, raw_end) = ((FIT - 1) / 512, 3 * 8 + (RAW - 1) / 512);
    for (sector, is_raw) in [(0, false), (file_end, false), (3 * 8, true), (raw_end, true)] {
        let at = DATA + sector as u32;
        for (state, dead) in [(State::Differs, false), (State::Unread, true)] {
            let (a, r) = kept();
            let got = after(a, &r, |card| if dead { card.kill(at) } else { card.spoil(at) });
            let want = if is_raw {
                Checked { raw: Some(state), ..WHOLE }
            } else {
                Checked { file: state, ..WHOLE }
            };
            assert_eq!(got, want, "sector {sector}");
            assert!(!got.is_whole());
        }
    }
}

#[test]
fn a_capture_is_checked_as_far_as_it_goes_closed_or_cut() {
    let whole = Checked { file: State::Whole, raw: None };
    for (len, close) in [(30_000, true), (4096, true), (30_000, false)] {
        let mut a = archive();
        let r = capture(&mut a, len, close);
        assert_eq!(r.len as usize == len, close);
        assert_eq!(checked(&mut a, &r), Ok(Some(whole)), "{len} {close}");
        // Its first chunk, after its first unit of marks.
        let got = after(a, &r, |card| card.spoil(DATA + 8));
        assert_eq!(got, Checked { file: State::Differs, raw: None });
    }
}

#[test]
fn a_card_that_is_away_is_an_error_and_not_a_bad_record() {
    let mut a = archive();
    let r = workout(&mut a, 1);
    let mut card = a.into_inner();
    card.sicken(DATA + 1, 1, Sick::Errors);
    let mut a = mount(card);
    assert_eq!(checked(&mut a, &r), Ok(Some(Checked { file: State::Unread, ..WHOLE })));
    assert_eq!(checked(&mut a, &r), Ok(Some(WHOLE)));
    let mut card = a.into_inner();
    card.vanish_after(1000, u32::MAX);
    let mut a = mount(card);
    let came = (0..100).map(|_| checked(&mut a, &r)).find(|c| *c != Ok(Some(WHOLE)));
    assert!(matches!(came, Some(Err(Error::Card(_)))), "{came:?}");
}

#[test]
fn a_record_let_go_meanwhile_is_not_a_bad_one() {
    let mut a = archive();
    let r = workout(&mut a, 1);
    for id in 2..=UNITS / 5 + 1 {
        workout(&mut a, id);
    }
    assert_eq!(checked(&mut a, &r), Ok(None));
}
