//! A second, independent reader: `exfat-slim` reads the files the crate appended, and lists
//! them beside the ones FatFs wrote.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

mod common;

use aligned::{Aligned, A4};
use common::*;
use exfat_append::Timestamp;
use exfat_slim::blocking::file_system::FileSystem;
use exfat_slim::blocking::BlockDevice;

const FOLDER: &str = "wrist-rs/Activity";

/// The volume of an image, from its first sector, as exfat-slim reads one: it has no MBR.
struct Slim(Vec<u8>);

impl BlockDevice<512> for Slim {
    type Error = ();
    type Align = A4;

    fn read(&mut self, lba: u32, data: &mut [Aligned<A4, [u8; 512]>]) -> Result<(), ()> {
        for (i, block) in data.iter_mut().enumerate() {
            let at = (lba as usize + i) * 512;
            block.copy_from_slice(self.0.get(at..at + 512).ok_or(())?);
        }
        Ok(())
    }

    fn write(&mut self, _: u32, _: &[Aligned<A4, [u8; 512]>]) -> Result<(), ()> {
        panic!("exfat-slim only reads here");
    }

    fn size(&mut self) -> Result<u64, ()> {
        Ok(self.0.len() as u64)
    }
}

#[test]
fn exfat_slim_reads_appended_files() {
    let mut image = stock(16 * 2048, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        // Sets of three: four, a gap where one is deleted, and one across the sectors.
        for i in 0..4u8 {
            fs.write_file(&format!("{FOLDER}/f{i}"), &[i]).unwrap();
        }
        fs.write_file(&format!("{FOLDER}/gone"), b"x").unwrap();
        fs.write_file(&format!("{FOLDER}/f4"), &[4]).unwrap();
        fs.unlink(&format!("{FOLDER}/gone")).unwrap();
    });
    let t = Timestamp::new(2026, 12, 13, 9, 0, 0).unwrap().with_utc_offset(-300).unwrap();
    // The first fills the deleted gap, the last pads the second sector's end.
    let names = [
        ("g", 100usize),
        ("2026-12-13-09-00-00.fit", 22_000),
        ("h", 4096),
        ("i", 1),
        ("j", 2),
        ("k", 9_999),
    ];
    let files: Vec<(String, Vec<u8>)> = names
        .iter()
        .enumerate()
        .map(|(i, &(n, len))| (n.to_owned(), pattern(len, i as u8)))
        .collect();
    let mut padded = 0;
    for (name, data) in &files {
        let mut v = open_ok(image);
        let dir = find(&mut v, FOLDER).dir().unwrap();
        let p =
            block_on(v.plan_append(dir, name, data.len() as u64, t, t, &mut &data[..])).unwrap();
        padded += usize::from(p.padding().is_some());
        if name == "g" {
            assert_eq!(p.slot(), (12, 3));
        }
        block_on(v.append(&p, &mut &data[..], &mut ())).unwrap();
        image = v.into_device().data;
    }
    assert_eq!(padded, 1);
    let start = open_ok(image.clone()).geometry().start() as usize;
    let mut fs: FileSystem<Slim, 512, 4> = FileSystem::new(Slim(image[start * 512..].to_vec()));
    fs.mount().unwrap();
    for (name, data) in &files {
        assert_eq!(&fs.read(&format!("/{FOLDER}/{name}")).unwrap(), data, "{name}");
    }
    for i in 0..5u8 {
        assert_eq!(fs.read(&format!("/{FOLDER}/f{i}")).unwrap(), [i]);
    }
    assert!(!fs.exists(&format!("/{FOLDER}/gone")).unwrap());
}
