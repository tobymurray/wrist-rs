//! The drive, read back by a FAT32 reader of the tests' own.

#![allow(clippy::cast_possible_truncation)]

mod common;
mod fat;

use std::collections::BTreeMap;

use common::{claim, Workout as _};
use embassy_futures::block_on;
use fat::{le, Reader};
use wrist_archive::fake::{FakeCard, Fault};
use wrist_archive::{Archive, AreaId, Error, Facts, File, New, Raw, Sector};
use wrist_flash::plan::crc32;
use wrist_workout::format::Channels;
use wrist_workout::{Header, Nonce};

const PLACE: u32 = 409_600;

fn file(id: u32, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i as u32).wrapping_mul(id * 2 + 1).to_le_bytes()[1]).collect()
}

/// Activity `id`, a file of `len`.
fn append(a: &mut Archive<FakeCard>, id: u32, len: usize) -> Result<u32, Error<Fault>> {
    let (fit, raw) = (file(id, len), [id.to_le_bytes()[0]; 32]);
    let header = Header {
        nonce: Nonce::new(id).unwrap(),
        start_utc: 1_798_057_805 + id * 60,
        zone_quarters: Some(-20),
        sport: if id % 2 == 1 { 75 } else { 15 },
        sub_sport: if id % 2 == 1 { 0 } else { 14 },
        channels: Channels::from_bits(1),
    };
    let new = New {
        header,
        facts: Facts::default(),
        fit_len: len as u32,
        raw: Raw { len: 32, crc: crc32(&raw) },
    };
    common::append(a, new, &[&fit[..], &raw[..]].concat())
}

/// An archive of `lens` in turn, in an area of `units`.
fn archive(units: u32, slots: u32, lens: &[usize]) -> Archive<FakeCard> {
    let shape = common::shape(slots, units);
    let mut card = FakeCard::new(shape.sectors());
    claim(&mut card, PLACE, shape, AreaId([5; 16])).unwrap();
    let mut a = common::mount(card, PLACE, shape.sectors()).unwrap();
    for (id, &len) in (1..).zip(lens) {
        append(&mut a, id, len).unwrap();
    }
    a
}

#[test]
fn every_file_reads_back_under_its_name() {
    let lens = [1, 4096, 4097, 300_000, 12_288];
    let archive = archive(70_000, 16, &lens);
    let mut table = [File::default(); 40];
    let mut archive = archive;
    let volume = common::volume(&mut archive, &mut table).unwrap();
    let mut r = Reader { volume, archive };
    let (files, _) = r.files();
    let want: BTreeMap<String, Vec<u8>> = [
        ("2026-12-23-1531-volleyball-00000001.fit", 1),
        ("2026-12-23-1532-rowing-00000002.fit", 2),
        ("2026-12-23-1533-volleyball-00000003.fit", 3),
        ("2026-12-23-1534-rowing-00000004.fit", 4),
        ("2026-12-23-1535-volleyball-00000005.fit", 5),
    ]
    .into_iter()
    .map(|(name, id)| (name.into(), file(id, lens[id as usize - 1])))
    .collect();
    assert!(files == want, "{:?}", files.keys());
}

#[test]
fn a_nonce_of_two_starts_is_two_files() {
    let mut archive = archive(100, 16, &[5000]);
    let first = block_on(archive.record(1)).unwrap().unwrap();
    let header = Header { start_utc: first.header().start_utc + 60, ..first.header() };
    let bytes = [file(1, 5000), vec![1; 32]].concat();
    let new = New { header, facts: first.facts(), fit_len: 5000, raw: first.raw() };
    common::append(&mut archive, new, &bytes).unwrap();
    let mut table = [File::default(); 8];
    assert_eq!(common::volume(&mut archive, &mut table).unwrap().files(), 2);
}

/// A workout kept again, as one whose first record does not read for a while is.
#[test]
fn a_workout_in_two_records_is_one_file_the_newer() {
    let mut archive = archive(100, 16, &[5000, 9000]);
    let first = block_on(archive.record(1)).unwrap().unwrap();
    assert_eq!(append(&mut archive, 1, 6000), Ok(3));
    let again = block_on(archive.record(3)).unwrap().unwrap();
    assert_eq!(again.header(), first.header());
    let mut table = [File::default(); 8];
    let volume = common::volume(&mut archive, &mut table).unwrap();
    let mut r = Reader { volume, archive };
    let (files, _) = r.files();
    let want: BTreeMap<String, Vec<u8>> = [
        ("2026-12-23-1531-volleyball-00000001.fit".into(), file(1, 6000)),
        ("2026-12-23-1532-rowing-00000002.fit".into(), file(2, 9000)),
    ]
    .into();
    assert!(files == want, "{:?}", files.keys());
}

#[test]
fn an_empty_archive_is_an_empty_folder() {
    let mut archive = archive(100, 4, &[]);
    let mut table = [File::default(); 5];
    let volume = common::volume(&mut archive, &mut table).unwrap();
    assert_eq!(volume.files(), 0);
    let mut r = Reader { volume, archive };
    assert_eq!(r.files(), (BTreeMap::new(), 2));
}

/// The rings round many times, and more files than the table holds or than the folder's first
/// cluster does.
#[test]
fn a_wrapped_archive_shows_the_newest_the_table_holds() {
    let lens: Vec<usize> = (0..130).map(|n| 1 + n * 977 % 30_000).collect();
    let mut archive = archive(260, 60, &lens);
    let held: Vec<u32> = common::list(&mut archive).0.iter().map(|r| r.seq).collect();
    assert!(held.len() > 33 && held[0] > 1);
    for capacity in [200, held.len(), 33, 32, 31, 7, 1] {
        let mut table = vec![File::default(); capacity];
        let volume = common::volume(&mut archive, &mut table).unwrap();
        let mut r = Reader { volume, archive };
        let (files, _) = r.files();
        archive = r.archive;
        let id =
            |name: &str| u32::from_str_radix(name.rsplit(['-', '.']).nth(1).unwrap(), 16).unwrap();
        let mut got: Vec<u32> = files.keys().map(|n| id(n)).collect();
        got.sort_unstable();
        assert_eq!(got, held[held.len().saturating_sub(capacity)..]);
        for (name, bytes) in &files {
            let id = id(name);
            assert!(*bytes == file(id, lens[id as usize - 1]), "{name}");
        }
    }
}

/// A read across the volume's parts is what single reads give, and one past its end is refused.
#[test]
fn reads_of_any_length_agree() {
    let mut archive = archive(300, 8, &[9000, 5, 100_000]);
    let mut table = [File::default(); 8];
    let volume = common::volume(&mut archive, &mut table).unwrap();
    let end = volume.sectors();
    let mut r = Reader { volume, archive };
    let boot = r.sectors(0, 1);
    let data = 32 + 2 * le(&boot[36..40]);
    let one: Vec<u8> = (data - 3..data + 400).flat_map(|at| r.sectors(at, 1)).collect();
    for n in [2, 7, 8, 64, 403] {
        let many: Vec<u8> = (0..403)
            .step_by(n)
            .flat_map(|at| r.sectors(data - 3 + at as u32, n.min(403 - at)))
            .collect();
        assert!(many == one, "{n} at a time");
    }
    assert!(block_on(r.volume.read(&mut r.archive, end - 1, &mut [Sector::ZERO])).is_ok());
    assert!(block_on(r.volume.read(&mut r.archive, end - 1, &mut [Sector::ZERO; 2])).is_err());
    assert!(block_on(r.volume.read(&mut r.archive, u32::MAX, &mut [Sector::ZERO])).is_err());
}

#[test]
fn a_table_of_no_files_is_an_empty_folder() {
    let mut archive = archive(100, 4, &[5000, 9000]);
    let volume = common::volume(&mut archive, &mut []).unwrap();
    assert_eq!(volume.files(), 0);
    let mut r = Reader { volume, archive };
    assert_eq!(r.files(), (BTreeMap::new(), 2));
}

/// Only a card made on purpose holds records whose runs share units.
#[test]
fn records_that_share_units_do_not_share_clusters() {
    const AREA: [u8; 16] = [5; 16];
    let archive = archive(100, 8, &[]);
    let sectors = archive.shape().sectors();
    let mut card = archive.into_inner();
    for (seq, run) in [(1, (0, 2)), (2, (1, 5)), (3, (3, 4))] {
        let intent = common::intent(AREA, seq, run, 1);
        let lens = ((run.1 - 1) * 4096, 4096);
        let commit = common::commit(AREA, seq, &intent, run, 1, lens);
        card.plant(2048 + 4 * seq, &[intent, commit]).unwrap();
    }
    let mut archive = common::mount(card, PLACE, sectors).unwrap();
    let mut table = [File::default(); 8];
    let volume = common::volume(&mut archive, &mut table).unwrap();
    let end = volume.sectors();
    let mut r = Reader { volume, archive };
    let (files, _) = r.files();
    assert_eq!(files.len(), 2);
    for at in (0..end).step_by(64) {
        r.sectors(at, 64.min(end - at) as usize);
    }
}

/// A record let go and written over since it was listed does not read, not as the bytes of the one
/// now there; nor does the drive over an archive another took the place of.
#[test]
fn a_record_let_go_since_does_not_read() {
    let mut a = archive(6, 4, &[5000, 5000]);
    let mut table = [File::default(); 4];
    let r = block_on(a.record(1)).unwrap().unwrap();
    let volume = common::volume(&mut a, &mut table).unwrap();
    let mut out = [Sector::ZERO];
    let at = (0..volume.sectors())
        .find(|&at| {
            block_on(volume.read(&mut a, at, &mut out)).unwrap();
            out[0].0 == file(1, 5000)[..512]
        })
        .unwrap();
    assert_eq!(append(&mut a, 3, 5000), Err(Error::Pinned));
    assert_eq!(block_on(volume.read(&mut a, at, &mut out)), Ok(()));
    let shape = a.shape();
    let mut card = a.into_inner();
    let kept = card.clone();
    claim(&mut card, PLACE, shape, AreaId([6; 16])).unwrap();
    let mut a = common::mount(card, PLACE, shape.sectors()).unwrap();
    append(&mut a, 1, 5000).unwrap();
    assert_eq!(block_on(volume.read(&mut a, at, &mut out)), Err(Error::NoSuchRecord));
    drop(volume);
    let mut a = common::mount(kept, PLACE, shape.sectors()).unwrap();
    append(&mut a, 3, 5000).unwrap();
    assert_eq!(block_on(a.record(1)), Ok(None));
    assert_eq!(block_on(a.read(&r, false, 0, &mut out)), Err(Error::NoSuchRecord));
    append(&mut a, 4, 5000).unwrap();
    assert_eq!(block_on(a.read(&r, false, 0, &mut out)), Err(Error::NoSuchRecord));
}
