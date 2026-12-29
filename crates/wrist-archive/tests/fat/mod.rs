//! A FAT32 reader of the tests' own, for the drive.

use std::collections::BTreeMap;

use embassy_futures::block_on;
use wrist_archive::fake::FakeCard;
use wrist_archive::{Archive, Sector, SECTOR};

use crate::common::Drive;

pub struct Reader<'a> {
    pub volume: Drive<'a, FakeCard>,
    pub archive: Archive<FakeCard>,
}

pub fn le(b: &[u8]) -> u32 {
    b.iter().rev().fold(0, |v, &b| v << 8 | u32::from(b))
}

impl Reader<'_> {
    pub fn sectors(&mut self, at: u32, n: usize) -> Vec<u8> {
        let mut out = vec![Sector([0xAA; SECTOR]); n];
        block_on(self.volume.read(&mut self.archive, at, &mut out)).unwrap();
        out.iter().flat_map(|s| s.0).collect()
    }

    /// The files of the volume by name, each read down its chain, and the clusters in use.
    pub fn files(&mut self) -> (BTreeMap<String, Vec<u8>>, u32) {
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
