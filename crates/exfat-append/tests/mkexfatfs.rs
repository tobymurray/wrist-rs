//! Volumes formatted by a second implementation, `mkexfatfs` (relan's exfat-utils), read
//! directly and after FatFs has written files into them; and FatFs's own images checked by its
//! `fsck.exfat` where it is installed.
//!
//! The formatted images are fixtures, so the tests run without the tool: only their nonzero
//! sectors are stored. `cargo test -p exfat-append --test mkexfatfs -- --ignored` makes them
//! again.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

mod common;

use common::*;
use exfat_append::Volume;
use fatfs_oracle::FatFs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SECTORS: usize = 16 * 1024;

/// The fixtures: the sectors per cluster `mkexfatfs -s` was given, and the file.
const FIXTURES: [(u32, &str); 3] =
    [(1, "mkexfatfs-512.sparse"), (8, "mkexfatfs-4k.sparse"), (64, "mkexfatfs-32k.sparse")];

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

/// The image's length in bytes, then each nonzero sector: its index and its 512 bytes, all
/// little-endian.
fn sparse(image: &[u8]) -> Vec<u8> {
    let mut out = (image.len() as u64).to_le_bytes().to_vec();
    for (i, s) in image.as_chunks::<512>().0.iter().enumerate() {
        if s.iter().any(|&b| b != 0) {
            out.extend_from_slice(&(i as u32).to_le_bytes());
            out.extend_from_slice(s);
        }
    }
    out
}

fn unsparse(file: &[u8]) -> Vec<u8> {
    let len = u64::from_le_bytes(file[..8].try_into().unwrap()) as usize;
    let mut image = vec![0; len];
    for rec in file[8..].as_chunks::<516>().0 {
        let at = u32::from_le_bytes(rec[..4].try_into().unwrap()) as usize * 512;
        image[at..at + 512].copy_from_slice(&rec[4..]);
    }
    image
}

fn fixture(name: &str) -> Vec<u8> {
    unsparse(&std::fs::read(fixture_path(name)).expect("the fixture"))
}

fn tool(name: &str) -> bool {
    Command::new(name).arg("-V").output().is_ok()
}

#[test]
#[ignore = "makes the fixtures again with mkexfatfs"]
fn regenerate_fixtures() {
    assert!(tool("mkexfatfs"), "mkexfatfs (exfat-utils) is not installed");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    for (spc, name) in FIXTURES {
        let path = dir.join(name).with_extension("img");
        std::fs::write(&path, vec![0u8; SECTORS * 512]).unwrap();
        let ok = Command::new("mkexfatfs")
            .args(["-s", &spc.to_string(), "-n", "MKEXFATFS", "-i", "2026C0DE"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
        std::fs::write(fixture_path(name), sparse(&std::fs::read(&path).unwrap())).unwrap();
    }
}

#[test]
fn the_sparse_form_round_trips() {
    let mut image = vec![0u8; 8 * 512];
    image[512 * 3 + 7] = 9;
    image[512 * 7] = 1;
    let s = sparse(&image);
    assert_eq!(s.len(), 8 + 2 * 516);
    assert_eq!(unsparse(&s), image);
}

#[test]
fn mkexfatfs_volumes_open_with_their_layout() {
    for (spc, name) in FIXTURES {
        let mut v = block_on(Volume::open(Mem::new(fixture(name)), 0))
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let g = *v.geometry();
        assert_eq!(g.cluster_size(), spc * 512, "{name}");
        assert_eq!(g.serial(), 0x2026_C0DE);
        assert_eq!(g.volume_length(), SECTORS as u64);
        assert_eq!(String::from_utf16(v.label()).unwrap(), "MKEXFATFS");
        assert_eq!(list_root(&mut v).unwrap(), [] as [exfat_append::Entry; 0]);
        // mkexfatfs writes the specification's up-case table, whose checksum is known.
        assert_eq!(v.upcase_table().2, 0xE619_D30D, "{name}");
        assert_eq!(v.upcase_table().1, 5836);
    }
}

#[test]
fn fatfs_writes_into_mkexfatfs_volumes_and_they_read_back() {
    for (_, name) in FIXTURES {
        let mut fs = FatFs::with_image(fixture(name));
        fs.partition(0);
        fs.mount().expect("FatFs mounts mkexfatfs's volume");
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir("wrist-rs/Activity").unwrap();
        for n in 0..20u8 {
            fs.write_file(
                &format!("wrist-rs/Activity/w{n:02}.fit"),
                &pattern(3000 + usize::from(n) * 700, n),
            )
            .unwrap();
        }
        fs.unmount().unwrap();
        let image = fs.image();
        drop(fs);
        let mut v = block_on(Volume::open(Mem::new(image), 0)).unwrap();
        let dir = find(&mut v, "wrist-rs/activity").dir().unwrap();
        let files = list(&mut v, dir).unwrap();
        assert_eq!(files.len(), 20, "{name}");
        for (n, f) in files.iter().enumerate() {
            assert_eq!(ascii(f), format!("w{n:02}.fit"));
            assert_eq!(
                read_all(&mut v, f, 1000).unwrap(),
                pattern(3000 + n * 700, n as u8),
                "{name} w{n:02}"
            );
        }
    }
}

/// Runs `fsck.exfat -n` on an image, if it is installed: `None` if it is not, else whether it
/// found nothing wrong and what it said.
///
/// FatFs never sets a file's last access time, and exfat-utils' checker reports the zero it
/// leaves as "bad date 1980-00-00", so that one complaint is not counted: the stock firmware's
/// own files carry it too.
fn fsck(image: &[u8], name: &str) -> Option<(bool, String)> {
    if !tool("fsck.exfat") {
        return None;
    }
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, image).unwrap();
    let out = Command::new("fsck.exfat").arg("-n").arg(&path).output().ok()?;
    let text =
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let errors = text
        .lines()
        .filter(|l| l.starts_with("ERROR"))
        .filter(|l| *l != "ERROR: bad date 1980-00-00.");
    Some((errors.count() == 0 && text.contains("File system checking finished"), text))
}

#[test]
fn fsck_exfat_passes_fatfs_images() {
    // A volume FatFs formatted without a partition table, with a chained file and folder, and
    // one FatFs filled after mkexfatfs formatted it.
    let own = formatted(16 * 1024, false, STOCK_AU, |fs| {
        fs.set_label("FATFS").unwrap();
        fs.mkdir("d").unwrap();
        for i in 0..60 {
            fs.write_file(&format!("d/n{i:02}"), &pattern(5000, i)).unwrap();
            fs.write_file(&format!("r{i:02}"), &pattern(5000, i)).unwrap();
        }
    });
    let mut fs = FatFs::with_image(fixture("mkexfatfs-4k.sparse"));
    fs.partition(0);
    fs.mount().unwrap();
    fs.write_file("a.txt", b"a").unwrap();
    fs.unmount().unwrap();
    let theirs = fs.image();
    drop(fs);
    for (image, name) in [(own, "fatfs-own.img"), (theirs, "fatfs-on-mkexfatfs.img")] {
        assert!(block_on(Volume::open(Mem::new(image.clone()), 0)).is_ok());
        match fsck(&image, name) {
            None => eprintln!("fsck.exfat is not installed: {name} not checked"),
            Some((clean, text)) => assert!(clean, "{name}:\n{text}"),
        }
    }
}
