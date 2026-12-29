//! A card holding what the archive never writes, under CRCs that hold.

mod common;

use common::{claim, list, Workout as _};
use embassy_futures::block_on;
use wrist_archive::fake::{FakeCard, Fault};
use wrist_archive::{
    look, Archive, AreaId, Card, Error, Facts, File, Found, New, Raw, Sector, SECTOR,
};
use wrist_flash::plan::crc32;
use wrist_workout::format::Channels;
use wrist_workout::{Header, Nonce};

const PLACE: u32 = 409_600;
const AREA: [u8; 16] = [3; 16];
const SLOTS: u32 = 8;
const UNITS: u32 = 21;
const SECTORS: u32 = 2048 + 5 * SLOTS + 8 * UNITS + 1024 + 16 + 8;
const MAX: u32 = u32::MAX;

/// A card that fails once more is read from it than anything here needs.
#[derive(Clone)]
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
    claim(&mut card, PLACE, common::shape(SLOTS, UNITS), AreaId(AREA)).unwrap();
    card
}

fn mount(card: FakeCard) -> Archive<Counted> {
    common::mount(Counted { card, left: 10_000 }, PLACE, SECTORS).unwrap()
}

fn put(card: &mut FakeCard, at: u32, s: &Sector) {
    block_on(card.write(at, core::slice::from_ref(s))).unwrap();
}

fn slot(seq: u32) -> u32 {
    2048 + 4 * (seq % SLOTS)
}

/// Both copies of record `seq`'s intent.
fn begun(card: &mut FakeCard, seq: u32, intent: &Sector) {
    for at in common::intents(SLOTS, seq) {
        put(card, at, intent);
    }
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
    begun(card, seq, &intent);
    put(
        card,
        slot(seq) + 1,
        &common::commit(area, seq, &intent, run, tail, (fit * 4096, raw * 4096)),
    );
}

fn new(id: u32) -> (New, Vec<u8>) {
    let bytes = vec![id.to_le_bytes()[0] | 1; 5000 + 32];
    let header = Header {
        nonce: Nonce::new(id).unwrap(),
        start_utc: 1_798_057_805,
        zone_quarters: None,
        sport: 15,
        sub_sport: 14,
        channels: Channels::from_bits(1),
    };
    let raw = Raw { len: 32, crc: crc32(&bytes[5000..]) };
    (New { header, facts: Facts::default(), fit_len: 5000, raw }, bytes)
}

fn append<C: Card>(a: &mut Archive<C>, id: u32) -> Result<u32, Error<C::Error>> {
    let (new, bytes) = new(id);
    common::append(a, new, &bytes)
}

/// The activities held, in turn.
fn held<C: Card<Error = Fault>>(a: &mut Archive<C>) -> Vec<u32> {
    let (all, unread) = list(a);
    assert_eq!(unread, []);
    all.iter().map(|r| r.header().nonce.get()).collect()
}

#[test]
fn a_record_numbered_at_the_limit_is_listed_once() {
    let mut card = claimed();
    record(&mut card, AREA, MAX, 0, (1, 1), MAX);
    let mut a = mount(card);
    assert_eq!(held(&mut a), [MAX - 1]);
    let mut table = [File::default(); 4];
    let volume = common::volume(&mut a, &mut table).unwrap();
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
        assert_eq!(held(&mut a), [MAX - 1]);
        assert_eq!(a.into_inner().card.writes, writes);
    }
}

/// Each put where record 3 goes, in an archive of none and in one of two, as its own oldest.
#[test]
fn what_cannot_be_a_record_is_not_listed_and_the_next_append_is() {
    type Case = (&'static str, fn(&mut FakeCard));
    let cases: [Case; 9] = [
        ("a run past the data's end", |c| record(c, AREA, 3, UNITS - 1, (1, 1), 3)),
        ("a run that starts past any unit", |c| record(c, AREA, 3, MAX, (1, 1), 3)),
        ("a run of no units", |c| record(c, AREA, 3, 4, (0, 0), 3)),
        ("a tail after the record", |c| record(c, AREA, 3, 4, (1, 1), 4)),
        ("a tail a lap before it", |c| record(c, AREA, 3 + SLOTS, 4, (1, 1), 3)),
        ("another area's", |c| record(c, [4; 16], 3, 4, (1, 1), 3)),
        ("a commit that is another area's", |c| {
            let intent = common::intent(AREA, 3, (4, 2), 1);
            begun(c, 3, &intent);
            put(c, slot(3) + 1, &common::commit([4; 16], 3, &intent, (4, 2), 1, (4096, 4096)));
        }),
        ("lengths that are not the run's", |c| {
            let intent = common::intent(AREA, 3, (4, 2), 1);
            begun(c, 3, &intent);
            put(c, slot(3) + 1, &common::commit(AREA, 3, &intent, (4, 2), 1, (MAX, MAX)));
        }),
        ("a commit of another intent", |c| {
            let intent = common::intent(AREA, 3, (4, 2), 1);
            begun(c, 3, &intent);
            let other = common::intent(AREA, 3, (4, 2), 2);
            put(c, slot(3) + 1, &common::commit(AREA, 3, &other, (4, 2), 1, (4096, 4096)));
        }),
    ];
    for (what, spoil) in cases {
        for before in [vec![], vec![1, 2]] {
            let mut a = mount(claimed());
            for &id in &before {
                append(&mut a, id).unwrap();
            }
            let mut card = a.into_inner().card;
            spoil(&mut card);
            let writes = card.writes;
            let mut a = mount(card);
            assert_eq!(held(&mut a), before, "{what}");
            common::room(&mut a).unwrap();
            let mut table = [File::default(); 4];
            let volume = common::volume(&mut a, &mut table).unwrap();
            assert_eq!(volume.files(), before.len(), "{what}");
            let card = a.into_inner().card;
            assert_eq!(card.writes, writes, "{what}");
            let mut a = mount(card);
            append(&mut a, 9).unwrap();
            let after = [&before[..], &[9]].concat();
            assert_eq!(held(&mut a), after, "{what}");
            assert_eq!(held(&mut mount(a.into_inner().card)), after, "{what}");
        }
    }
}

#[test]
fn a_superblock_of_no_shape_the_area_has_is_not_an_archive() {
    let most = (SECTORS - 2048) / 4;
    for (place, sectors, slots) in [
        (PLACE, SECTORS, 0),
        (PLACE, SECTORS, 1),
        (PLACE, SECTORS, most),
        (PLACE, SECTORS, MAX),
        (PLACE, SECTORS + 1, SLOTS),
        (PLACE, MAX, SLOTS),
        (PLACE + 1, SECTORS, SLOTS),
    ] {
        let mut card = FakeCard::new(SECTORS);
        for at in [0, 1024] {
            put(&mut card, at, &common::superblock(AREA, place, sectors, slots));
        }
        assert_eq!(block_on(look(&mut card, PLACE, SECTORS)), Ok(Found::Other));
        let mounted = common::mount(&mut card, PLACE, SECTORS);
        assert_eq!(mounted.err(), Some(Error::Unclaimed), "{slots} slots in {sectors} at {place}");
    }
}

/// A record that says the oldest left is number 0, which none has, is none, though what would be in
/// that one's slot does not read.
#[test]
fn a_record_that_leaves_number_0_is_none() {
    let mut card = claimed();
    begun(&mut card, 2, &common::intent(AREA, 2, (0, 2), 0));
    for at in [slot(0), slot(0) + 1, common::intents(SLOTS, 0)[1]] {
        card.spoil(at);
    }
    let mut a = mount(card);
    assert_eq!(block_on(a.record(0)), Ok(None));
    assert_eq!(append(&mut a, 1), Ok(1));
}

/// A record of no units, whole otherwise, is none.
#[test]
fn a_record_of_no_units_is_none() {
    let mut card = claimed();
    record(&mut card, AREA, 1, 0, (0, 0), 1);
    let mut a = mount(card);
    assert_eq!(held(&mut a), []);
    assert_eq!(append(&mut a, 1), Ok(1));
}

/// Records that each say they have all the data, none whole, and a next one of which neither intent
/// reads: what is read to tell which it wrote over is no more than the data once.
#[test]
fn runs_that_share_units_are_not_all_read() {
    let mut card = claimed();
    for seq in 1..SLOTS {
        record(&mut card, AREA, seq, 0, (UNITS - 1, 1), 1);
    }
    for at in common::intents(SLOTS, SLOTS) {
        card.spoil(at);
    }
    let before = card.reads;
    let mut a = mount(card);
    append(&mut a, 1).unwrap();
    let read = a.into_inner().card.reads - before;
    assert!(read < 3 * 8 * UNITS, "{read}");
}

/// Record 1 was never finished and says it has all the data. The next to come, which does not read,
/// wrote over the first two: the second is gone all the same.
#[test]
fn an_unfinished_record_of_all_the_data_hides_nothing_written_over() {
    let mut a = common::mount(claimed(), PLACE, SECTORS).unwrap();
    for id in 1..SLOTS {
        append(&mut a, id).unwrap();
    }
    let mut card = a.into_inner();
    begun(&mut card, 1, &common::intent(AREA, 1, (0, UNITS), 1));
    put(&mut card, slot(1) + 1, &Sector::ZERO);
    // The next one, over the first two.
    for at in common::intents(SLOTS, SLOTS).into_iter().chain([slot(SLOTS) + 1]) {
        card.kill(at);
    }
    for at in 0..8 * 6 {
        put(&mut card, common::data(SLOTS) + at, &Sector([9; SECTOR]));
    }
    let (all, unread) = list(&mut mount(card));
    assert_eq!(all.iter().map(|r| r.seq).collect::<Vec<_>>(), [3, 4, 5, 6, 7]);
    assert_eq!(unread, [SLOTS]);
}
