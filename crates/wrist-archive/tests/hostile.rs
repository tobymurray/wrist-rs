//! A card holding what the archive never writes, under CRCs that hold.

mod common;

use embassy_futures::block_on;
use wrist_archive::fake::{FakeCard, Fault};
use wrist_archive::{
    claim, Archive, AreaId, Card, Error, Facts, File, Identity, New, Sector, Shape, Volume,
};
use wrist_flash::plan::crc32;

const PLACE: u32 = 409_600;
const AREA: [u8; 16] = [3; 16];
const SLOTS: u32 = 8;
const UNITS: u32 = 21;
const SECTORS: u32 = 2048 + 4 * SLOTS + 8 * UNITS;
const MAX: u32 = u32::MAX;

/// A card that fails once more is read from it than anything here needs.
#[derive(Debug)]
struct Counted {
    card: FakeCard,
    left: u32,
}

impl Card for Counted {
    type Error = Fault;

    async fn read(&mut self, at: u32, out: &mut [Sector]) -> Result<(), Fault> {
        self.left = self.left.checked_sub(1).ok_or(Fault::Off)?;
        self.card.read(at, out).await
    }

    async fn write(&mut self, at: u32, data: &[Sector]) -> Result<(), Fault> {
        self.card.write(at, data).await
    }
}

fn claimed() -> FakeCard {
    let mut card = FakeCard::new(SECTORS);
    block_on(claim(&mut card, PLACE, Shape::new(SECTORS, SLOTS).unwrap(), AreaId(AREA))).unwrap();
    card
}

fn mount(card: FakeCard) -> Archive<Counted> {
    block_on(Archive::mount(Counted { card, left: 10_000 }, PLACE, SECTORS)).unwrap()
}

fn put(card: &mut FakeCard, at: u32, s: &Sector) {
    block_on(card.write(at, core::slice::from_ref(s))).unwrap();
}

fn slot(seq: u32) -> u32 {
    2048 + 4 * (seq % SLOTS)
}

/// Record `seq` as the archive would have committed it, of a file of `fit` units and as many
/// quad-words as fill `raw`.
fn record(
    card: &mut FakeCard,
    area: [u8; 16],
    seq: u32,
    start: u32,
    (fit, raw): (u32, u32),
    tail: u32,
) {
    let run = (start, fit + raw);
    let intent = common::intent(area, seq, run, tail);
    put(card, slot(seq), &intent);
    put(
        card,
        slot(seq) + 1,
        &common::commit(area, seq, &intent, run, tail, (fit * 4096, raw * 4096)),
    );
}

fn new(id: u32) -> (New, Vec<u8>) {
    let bytes = vec![id.to_le_bytes()[0] | 1; 5000 + 32];
    let identity = Identity {
        id,
        start_utc: 1_798_057_805,
        zone_quarters: None,
        sport: 15,
        sub_sport: 14,
        channels: 1,
    };
    let raw_crc = crc32(&bytes[5000..]);
    (New { identity, facts: Facts::default(), fit_len: 5000, raw_len: 32, raw_crc }, bytes)
}

fn append<C: Card>(a: &mut Archive<C>, id: u32) -> Result<u32, Error<C::Error>> {
    let (new, bytes) = new(id);
    let mut unit = [Sector::ZERO; 8];
    block_on(async {
        let mut w = a.begin(&mut unit, new).await?;
        w.write(&bytes).await?;
        w.finish().await
    })
}

/// The activities held, in turn.
fn held<C: Card<Error = Fault>>(a: &mut Archive<C>) -> Vec<u32> {
    let mut all = Vec::new();
    let mut last = 0;
    while let Some(r) = block_on(a.next(last)).unwrap() {
        assert!(r.seq > last, "record {} is listed twice", r.seq);
        last = r.seq;
        all.push(r.identity.id);
    }
    all
}

fn sport(_: u8, _: u8) -> &'static str {
    "row"
}

#[test]
fn a_record_numbered_at_the_limit_is_listed_once() {
    let mut card = claimed();
    record(&mut card, AREA, MAX, 0, (1, 1), MAX);
    let mut a = mount(card);
    assert_eq!(held(&mut a), [MAX]);
    let mut table = [File::default(); 4];
    let volume = block_on(Volume::open(&mut a, &mut table, sport)).unwrap();
    assert_eq!(volume.files(), 1);
}

#[test]
fn nothing_is_begun_once_the_numbers_are_spent() {
    for fit in [1, UNITS - 1] {
        let mut card = claimed();
        record(&mut card, AREA, MAX, 0, (fit, 1), MAX);
        let writes = card.writes;
        let mut a = mount(card);
        assert_eq!(append(&mut a, 7), Err(Error::Spent));
        assert_eq!(held(&mut a), [MAX]);
        assert_eq!(a.into_inner().card.writes, writes);
    }
}
