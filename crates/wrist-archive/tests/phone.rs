//! The workouts as a phone sees them through the sync service.

#![allow(clippy::cast_possible_truncation)]

mod common;

use common::claim;
use embassy_futures::block_on;
use wrist_archive::fake::{Alone, FakeCard, Fault};
use wrist_archive::phone::{list, Phone};
use wrist_archive::{
    Archive, AreaId, Capture, Error, ErrorOf, Facts, New, Raw, Sector, Shape, Shared, Turns, Unit,
};
use wrist_flash::plan::crc32;
use wrist_sync_proto::{AckFile, ErrorCode, FileChunk, FileInfo, FileKind, ListFiles, ReadFile};
use wrist_workout::format::Channels;
use wrist_workout::Header;

const PLACE: u32 = 409_600;
const SLOTS: u32 = 16;
const UNITS: u32 = 31;
const START: u32 = 1_798_057_805;

type Fake = Archive<FakeCard>;

fn shape() -> Shape {
    common::shape(SLOTS, UNITS)
}

fn archive() -> Fake {
    let mut card = FakeCard::new(shape().sectors());
    claim(&mut card, PLACE, shape(), AreaId([3; 16])).unwrap();
    remount(card)
}

fn remount(card: FakeCard) -> Fake {
    common::mount(card, PLACE, shape().sectors()).unwrap()
}

fn bytes(id: u32, len: usize) -> Vec<u8> {
    (0..len as u32).map(|i| (i.wrapping_mul(id * 2 + 1) ^ (i >> 8)).to_le_bytes()[0]).collect()
}

fn workout(a: &mut Fake, id: u32, len: usize) -> u32 {
    let header = Header {
        id,
        start_utc: START + id,
        zone_quarters: Some(-20),
        sport: 10,
        sub_sport: 0,
        channels: Channels::from_bits(0),
    };
    let raw = [1; 16];
    let new = New {
        header,
        facts: Facts::default(),
        fit_len: len as u32,
        raw: Raw { len: 16, crc: crc32(&raw) },
    };
    common::append(a, new, &[&bytes(id, len)[..], &raw].concat()).unwrap()
}

fn capture(a: &mut Fake, id: u32) -> u32 {
    let mut units: [Unit; 2] = [[Sector::ZERO; 8]; 2];
    block_on(async {
        let turn = a.turns().stream().await;
        let capture =
            Capture { recording: id, part: 0, kind: 7, start_utc: START, zone_quarters: None };
        let mut g = a.open(turn, &mut units, capture).await.unwrap();
        a.grow(&mut g, &bytes(id, 100)).await.unwrap();
        a.close(&mut g, 60).await.unwrap()
    })
}

fn page(a: &mut Fake, after: u32) -> Vec<FileInfo> {
    block_on(list(&Alone::new(a), ListFiles { after })).unwrap().files.to_vec()
}

fn ids(a: &mut Fake, after: u32) -> Vec<u32> {
    page(a, after).iter().map(|f| f.id).collect()
}

fn read(p: &mut Phone, a: &mut Fake, id: u32, offset: u32) -> Result<FileChunk, ErrorCode> {
    read_at(p, a, id, offset, 0)
}

fn read_at(
    p: &mut Phone,
    a: &mut Fake,
    id: u32,
    offset: u32,
    now: u64,
) -> Result<FileChunk, ErrorCode> {
    block_on(p.read(&Alone::new(a), ReadFile { id, offset }, now))
}

fn ack(p: &mut Phone, a: &mut Fake, id: u32) -> Result<(), ErrorCode> {
    block_on(p.ack(&Alone::new(a), AckFile { id }, 0)).map(drop)
}

/// An archive whose every hold fails with `error`.
struct Failing(Error<Fault>);

impl Shared for Failing {
    type Card = FakeCard;

    #[allow(clippy::unused_async_trait_impl, reason = "nothing to wait for")]
    async fn hold(&self) -> Result<impl std::ops::DerefMut<Target = Fake>, ErrorOf<Self>> {
        Err::<Box<Fake>, _>(self.0)
    }

    fn turns(&self) -> &'static Turns {
        common::turns()
    }
}

#[test]
fn a_phone_is_listed_the_workouts_that_read() {
    let mut a = archive();
    let first = workout(&mut a, 1, 1000);
    let recording = capture(&mut a, 2);
    let unread = workout(&mut a, 3, 10);
    let last = workout(&mut a, 4, 5000);
    let mut card = a.into_inner();
    card.kill(2048 + 4 * (unread % SLOTS) + 1);
    let mut a = remount(card);

    let info = FileInfo {
        id: first,
        kind: FileKind::Activity,
        start: START + 1,
        size: 1000,
        crc32: crc32(&bytes(1, 1000)),
        synced: false,
    };
    assert_eq!(page(&mut a, 0), [info, page(&mut a, first)[0]]);
    assert_eq!(ids(&mut a, 0), [first, last]);
    assert_eq!(ids(&mut a, recording), [last]);
    assert_eq!(ids(&mut a, last), []);
}

#[test]
fn a_page_holds_eight() {
    let mut a = archive();
    let all: Vec<u32> = (1..=9).map(|id| workout(&mut a, id, 10)).collect();
    assert_eq!(ids(&mut a, 0), all[..8]);
    assert_eq!(ids(&mut a, all[7]), all[8..]);
}

#[test]
fn a_workout_reads_in_chunks_to_an_empty_one() {
    let mut a = archive();
    let seq = workout(&mut a, 1, 1000);
    let mut p = Phone::new();
    let mut copy = Vec::new();
    loop {
        let chunk = read(&mut p, &mut a, seq, copy.len() as u32).unwrap();
        assert_eq!(p.oldest(), Some(0));
        if chunk.data.is_empty() {
            break;
        }
        copy.extend_from_slice(&chunk.data);
    }
    assert_eq!(copy, bytes(1, 1000));
    assert_eq!(read(&mut p, &mut a, seq, 1001), Err(ErrorCode::Malformed));
    p.let_go_before(1);
    assert_eq!(p.oldest(), None);
}

#[test]
fn a_phone_reads_one_workout_at_a_time() {
    let mut a = archive();
    let (first, second) = (workout(&mut a, 1, 1000), workout(&mut a, 2, 700));
    let mut p = Phone::new();
    assert_eq!(read(&mut p, &mut a, first, 0).unwrap().data[..], bytes(1, 1000)[..448]);
    assert_eq!(read(&mut p, &mut a, second, 448).unwrap().data[..], bytes(2, 700)[448..]);
    assert_eq!(read(&mut p, &mut a, first, 896).unwrap().data[..], bytes(1, 1000)[896..]);
}

#[test]
fn an_acknowledged_workout_is_synced_and_let_go() {
    let mut a = archive();
    let seq = workout(&mut a, 1, 1000);
    let mut p = Phone::new();
    read(&mut p, &mut a, seq, 0).unwrap();
    assert_eq!(ack(&mut p, &mut a, seq), Ok(()));
    assert_eq!(p.oldest(), None);
    assert!(page(&mut a, 0)[0].synced);
    assert_eq!(ack(&mut p, &mut a, seq), Ok(()));
}

#[test]
fn a_capture_or_a_file_never_made_is_not_found() {
    let mut a = archive();
    let recording = capture(&mut a, 1);
    let mut p = Phone::new();
    for id in [0, recording, recording + 1] {
        assert_eq!(read(&mut p, &mut a, id, 0), Err(ErrorCode::NotFound), "{id}");
        assert_eq!(ack(&mut p, &mut a, id), Err(ErrorCode::NotFound), "{id}");
        assert_eq!(p.oldest(), None);
    }
}

#[test]
fn a_workout_that_does_not_read_is_busy() {
    let mut a = archive();
    let seq = workout(&mut a, 1, 10);
    let mut card = a.into_inner();
    card.kill(2048 + 4 * (seq % SLOTS) + 1);
    let mut a = remount(card);
    let mut p = Phone::new();
    assert_eq!(read(&mut p, &mut a, seq, 0), Err(ErrorCode::Busy));
    assert_eq!(ack(&mut p, &mut a, seq), Err(ErrorCode::Busy));
}

#[test]
fn no_archive_has_no_files_and_a_card_that_fails_is_busy() {
    for (error, code) in [
        (Error::Unclaimed, ErrorCode::NotFound),
        (Error::Version(9), ErrorCode::NotFound),
        (Error::Card(Fault::Failed), ErrorCode::Busy),
    ] {
        let archive = Failing(error);
        let listed = block_on(list(&archive, ListFiles { after: 0 }));
        assert_eq!(
            listed.map(|l| l.files.len()),
            if code == ErrorCode::Busy { Err(code) } else { Ok(0) }
        );
        let mut p = Phone::new();
        assert_eq!(block_on(p.read(&archive, ReadFile { id: 1, offset: 0 }, 0)), Err(code));
        assert_eq!(block_on(p.ack(&archive, AckFile { id: 1 }, 0)).map(drop), Err(code));
    }
}

fn try_workout(a: &mut Fake, id: u32) -> Result<u32, Error<Fault>> {
    let raw = [1; 16];
    let new = New {
        header: Header {
            id,
            start_utc: START,
            zone_quarters: None,
            sport: 10,
            sub_sport: 0,
            channels: Channels::from_bits(0),
        },
        facts: Facts::default(),
        fit_len: 5000,
        raw: Raw { len: 16, crc: crc32(&raw) },
    };
    common::append(a, new, &[&bytes(id, 5000)[..], &raw].concat())
}

/// Workouts until one would let go a workout kept; the first id not archived.
fn fill(a: &mut Fake, mut id: u32) -> u32 {
    loop {
        match try_workout(a, id) {
            Ok(_) if id < 100 => id += 1,
            Err(Error::Pinned) => return id,
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_workout_is_kept_while_another_is_read() {
    let mut a = archive();
    let (x, y) = (workout(&mut a, 1, 5000), workout(&mut a, 2, 700));
    let mut p = Phone::new();
    read_at(&mut p, &mut a, x, 0, 10).unwrap();
    read_at(&mut p, &mut a, y, 0, 20).unwrap();
    assert_eq!(read_at(&mut p, &mut a, 99, 0, 30), Err(ErrorCode::NotFound));
    let next = fill(&mut a, 3);
    assert_eq!(read_at(&mut p, &mut a, x, 448, 10).unwrap().data[..], bytes(1, 5000)[448..896]);
    assert_eq!(p.oldest(), Some(10));

    p.let_go_before(11);
    assert_eq!(p.oldest(), Some(20));
    assert!(try_workout(&mut a, next).is_ok(), "x let go");
    assert_eq!(read_at(&mut p, &mut a, x, 896, 40), Err(ErrorCode::NotFound));
    assert_eq!(read_at(&mut p, &mut a, y, 448, 40).unwrap().data[..], bytes(2, 700)[448..]);
}

#[test]
fn an_acknowledged_workout_no_longer_holds_up_the_archive() {
    let mut a = archive();
    let x = workout(&mut a, 1, 1000);
    let mut p = Phone::new();
    read(&mut p, &mut a, x, 0).unwrap();
    let next = fill(&mut a, 2);
    ack(&mut p, &mut a, x).unwrap();
    assert!(try_workout(&mut a, next).is_ok());
}

#[test]
fn the_workout_read_longest_ago_makes_room_for_another() {
    let mut a = archive();
    let ids: Vec<u32> = (1..=5).map(|id| workout(&mut a, id, 5000)).collect();
    let mut p = Phone::new();
    for (now, &id) in ids.iter().enumerate() {
        read_at(&mut p, &mut a, id, 0, now as u64).unwrap();
    }
    assert_eq!(p.oldest(), Some(1));
    fill(&mut a, 6);
    assert_eq!(read_at(&mut p, &mut a, ids[0], 0, 9), Err(ErrorCode::NotFound));
    assert_eq!(read_at(&mut p, &mut a, ids[1], 0, 9).unwrap().data[..], bytes(2, 5000)[..448]);
}

#[test]
fn a_failed_acknowledgement_keeps_the_workout() {
    let mut a = archive();
    let x = workout(&mut a, 1, 1000);
    let mut p = Phone::new();
    read(&mut p, &mut a, x, 0).unwrap();
    let failing = Failing(Error::Card(Fault::Failed));
    assert_eq!(block_on(p.ack(&failing, AckFile { id: x }, 5)).map(drop), Err(ErrorCode::Busy));
    assert_eq!(p.oldest(), Some(5));
}

#[test]
fn a_workout_is_kept_through_a_read_that_fails() {
    let mut a = archive();
    let seq = workout(&mut a, 1, 1000);
    let mut p = Phone::new();
    read(&mut p, &mut a, seq, 0).unwrap();
    let mut card = a.into_inner();
    card.kill(common::data(SLOTS) + 1);
    let mut a = remount(card);
    assert_eq!(read(&mut p, &mut a, seq, 512), Err(ErrorCode::Busy));
    assert_eq!(p.oldest(), Some(0));
}
