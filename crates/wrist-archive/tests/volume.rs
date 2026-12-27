//! The drive, read back by a FAT32 reader of this test's own.

#![allow(clippy::cast_possible_truncation)]

mod common;

use std::collections::BTreeMap;

use common::claim;
use embassy_futures::block_on;
use wrist_archive::fake::FakeCard;
use wrist_archive::{
    Archive, AreaId, Card, Error, Facts, File, Identity, New, Sector, Volume, SECTOR,
};
use wrist_flash::plan::crc32;

const PLACE: u32 = 409_600;

fn file(id: u32, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i as u32).wrapping_mul(id * 2 + 1).to_le_bytes()[1]).collect()
}

fn sport(sport: u8, _: u8) -> &'static str {
    if sport == 1 {
        "volleyball"
    } else {
        "row"
    }
}

/// Activity `id`, a file of `len`.
fn append(a: &mut Archive<FakeCard>, id: u32, len: usize) {
    let (fit, raw) = (file(id, len), [id.to_le_bytes()[0]; 32]);
    let identity = Identity {
        id,
        start_utc: 1_798_057_805 + id * 60,
        zone_quarters: Some(-20),
        sport: (id % 2) as u8,
        sub_sport: 0,
        channels: 1,
    };
    let new = New {
        identity,
        facts: Facts::default(),
        fit_len: len as u32,
        raw_len: 32,
        raw_crc: crc32(&raw),
    };
    let mut unit = [Sector::ZERO; 8];
    block_on(async {
        let mut w = a.begin(&mut unit, new).await?;
        w.write(&fit).await?;
        w.write(&raw).await?;
        w.finish().await
    })
    .unwrap();
}

/// An archive of `lens` in turn, in an area of `units`.
fn archive(units: u32, slots: u32, lens: &[usize]) -> Archive<FakeCard> {
    let shape = common::shape(slots, units);
    let mut card = FakeCard::new(shape.sectors());
    claim(&mut card, PLACE, shape, AreaId([5; 16])).unwrap();
    let mut a = block_on(Archive::mount(card, PLACE, shape.sectors())).unwrap();
    for (id, &len) in (1..).zip(lens) {
        append(&mut a, id, len);
    }
    a
}

struct Reader<'a> {
    volume: Volume<'a>,
    archive: Archive<FakeCard>,
}

fn le(b: &[u8]) -> u32 {
    b.iter().rev().fold(0, |v, &b| v << 8 | u32::from(b))
}

impl Reader<'_> {
    fn sectors(&mut self, at: u32, n: usize) -> Vec<u8> {
        let mut out = vec![Sector([0xAA; SECTOR]); n];
        block_on(self.volume.read(&mut self.archive, at, &mut out)).unwrap();
        out.iter().flat_map(|s| s.0).collect()
    }

    /// The files of the volume by name, each read down its chain, and the clusters in use.
    fn files(&mut self) -> (BTreeMap<String, Vec<u8>>, u32) {
        let boot = self.sectors(0, 1);
        assert_eq!(boot, self.sectors(6, 1), "the copy");
        assert_eq!((le(&boot[11..13]), boot[13], boot[16]), (512, 8, 2));
        let (reserved, table) = (le(&boot[14..16]), le(&boot[36..40]));
        assert_eq!(le(&boot[32..36]), self.volume.sectors());
        let data = reserved + 2 * table;
        let clusters = (self.volume.sectors() - data) / 8;
        assert!(clusters >= 65_525, "a FAT32");
        assert!((clusters + 2) * 4 <= table * 512);
        let fat = self.sectors(reserved, table as usize);
        assert!(fat == self.sectors(reserved + table, table as usize), "the copy");
        let next = |c: u32| le(&fat[c as usize * 4..][..4]);
        let mut seen = vec![false; clusters as usize + 2];
        let mut chain = |this: &mut Self, mut c: u32| {
            let mut bytes = Vec::new();
            loop {
                assert!(
                    !std::mem::replace(&mut seen[c as usize], true),
                    "cluster {c} is in two chains"
                );
                bytes.extend(this.sectors(data + (c - 2) * 8, 8));
                match next(c) {
                    0x0FFF_FFFF => return bytes,
                    n => c = n,
                }
            }
        };
        let root = chain(self, le(&boot[44..48]));
        assert_eq!((&root[..11], root[11]), (&b"WRIST-RS   "[..], 8));
        assert_eq!((&root[32..43], root[43]), (&b"ACTIVITY   "[..], 16));
        assert!(root[64..].iter().all(|&b| b == 0));
        let start = |e: &[u8]| le(&e[20..22]) << 16 | le(&e[26..28]);
        let folder = chain(self, start(&root[32..]));
        assert_eq!((folder[0], &folder[32..34]), (b'.', &b".."[..]));
        assert_eq!(start(&folder), start(&root[32..]));
        let (mut files, mut name, mut check) = (BTreeMap::new(), Vec::new(), 0);
        for e in folder.chunks(32).skip(2).take_while(|e| e[0] != 0).filter(|e| e[0] != 0xE5) {
            if e[11] == 0x0F {
                if e[0] & 0x40 != 0 {
                    name.clear();
                }
                let piece: Vec<u16> = [&e[1..11], &e[14..26], &e[28..32]]
                    .concat()
                    .chunks(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                name.splice(..0, piece);
                check = e[13];
                continue;
            }
            assert_eq!(check, e[..11].iter().fold(0u8, |s, &b| s.rotate_right(1).wrapping_add(b)));
            assert_eq!(e[11], 1, "read-only");
            let text = String::from_utf16(name.split(|&c| c == 0).next().unwrap()).unwrap();
            let len = le(&e[28..32]) as usize;
            let mut bytes = chain(self, start(e));
            assert_eq!(bytes.len(), len.next_multiple_of(4096));
            assert!(bytes[len..].iter().all(|&b| b == 0));
            bytes.truncate(len);
            assert!(files.insert(text, bytes).is_none(), "one name each");
        }
        for (c, seen) in seen.iter().enumerate().skip(2) {
            assert_eq!(next(c as u32) != 0, *seen, "cluster {c}");
        }
        let used = seen.iter().filter(|&&s| s).count() as u32;
        let info = self.sectors(1, 1);
        assert_eq!(le(&info[488..492]), clusters - used, "free clusters");
        (files, used)
    }
}

#[test]
fn every_file_reads_back_under_its_name() {
    let lens = [1, 4096, 4097, 300_000, 12_288];
    let archive = archive(70_000, 16, &lens);
    let mut table = [File::default(); 40];
    let mut archive = archive;
    let volume = block_on(Volume::open(&mut archive, &mut table, sport)).unwrap();
    let mut r = Reader { volume, archive };
    let (files, _) = r.files();
    let want: BTreeMap<String, Vec<u8>> = [
        ("2026-12-23-1531-volleyball-1.fit", 1),
        ("2026-12-23-1532-row-2.fit", 2),
        ("2026-12-23-1533-volleyball-3.fit", 3),
        ("2026-12-23-1534-row-4.fit", 4),
        ("2026-12-23-1535-volleyball-5.fit", 5),
    ]
    .into_iter()
    .map(|(name, id)| (name.into(), file(id, lens[id as usize - 1])))
    .collect();
    assert!(files == want, "{:?}", files.keys());
}

#[test]
fn an_empty_archive_is_an_empty_folder() {
    let mut archive = archive(100, 4, &[]);
    let mut table = [File::default(); 5];
    let volume = block_on(Volume::open(&mut archive, &mut table, sport)).unwrap();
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
        let volume = block_on(Volume::open(&mut archive, &mut table, sport)).unwrap();
        let mut r = Reader { volume, archive };
        let (files, _) = r.files();
        archive = r.archive;
        let mut got: Vec<u32> =
            files.keys().map(|n| n.rsplit(['-', '.']).nth(1).unwrap().parse().unwrap()).collect();
        got.sort_unstable();
        assert_eq!(got, held[held.len().saturating_sub(capacity)..]);
        for (name, bytes) in &files {
            let id: u32 = name.rsplit(['-', '.']).nth(1).unwrap().parse().unwrap();
            assert!(*bytes == file(id, lens[id as usize - 1]), "{name}");
        }
    }
}

/// A read across the volume's parts is what single reads give, and one past its end is refused.
#[test]
fn reads_of_any_length_agree() {
    let mut archive = archive(300, 8, &[9000, 5, 100_000]);
    let mut table = [File::default(); 8];
    let volume = block_on(Volume::open(&mut archive, &mut table, sport)).unwrap();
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
    let volume = block_on(Volume::open(&mut archive, &mut [], sport)).unwrap();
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
        block_on(card.write(2048 + 4 * seq, &[intent, commit])).unwrap();
    }
    let mut archive = block_on(Archive::mount(card, PLACE, sectors)).unwrap();
    let mut table = [File::default(); 8];
    let volume = block_on(Volume::open(&mut archive, &mut table, sport)).unwrap();
    let end = volume.sectors();
    let mut r = Reader { volume, archive };
    let (files, _) = r.files();
    assert_eq!(files.len(), 2);
    for at in (0..end).step_by(64) {
        r.sectors(at, 64.min(end - at) as usize);
    }
}

/// A record let go and written over since it was listed, or since the drive was opened, does not
/// read: not as the bytes of the one now there.
#[test]
fn a_record_let_go_since_does_not_read() {
    let mut a = archive(6, 4, &[5000, 5000]);
    let mut table = [File::default(); 4];
    let volume = block_on(Volume::open(&mut a, &mut table, sport)).unwrap();
    let r = block_on(a.record(1)).unwrap().unwrap();
    let mut out = [Sector::ZERO];
    let at = (0..volume.sectors())
        .find(|&at| {
            block_on(volume.read(&mut a, at, &mut out)).unwrap();
            out[0].0 == file(1, 5000)[..512]
        })
        .unwrap();
    append(&mut a, 3, 5000);
    assert_eq!(block_on(a.record(1)), Ok(None));
    assert_eq!(block_on(a.read(&r, false, 0, &mut out)), Err(Error::NoSuchRecord));
    assert_eq!(block_on(volume.read(&mut a, at, &mut out)), Err(Error::NoSuchRecord));
}
