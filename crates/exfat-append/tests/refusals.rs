//! Every check trips on an image FatFs made and a test spoiled, with its own refusal.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

mod common;

use common::*;
use exfat_append::{BlockDevice, Error, Refusal, Volume, SECTOR_SIZE};
use fatfs_oracle::{CREATE_ALWAYS, WRITE};
use std::sync::OnceLock;

const MIB: usize = 2048;
const EOF: u32 = 0xFFFF_FFFF;

/// A labelled volume with a folder holding a file, a contiguous file and a chained one in the
/// root, and a chained folder.
fn base() -> Vec<u8> {
    static IMAGE: OnceLock<Vec<u8>> = OnceLock::new();
    IMAGE
        .get_or_init(|| {
            stock(16 * MIB, |fs| {
                fs.set_label("UNA WATCH").unwrap();
                fs.mkdir("d").unwrap();
                fs.write_file("d/x.fit", &pattern(9000, 1)).unwrap();
                fs.write_file("f.txt", &pattern(5000, 2)).unwrap();
                fs.open(0, "c.bin", CREATE_ALWAYS | WRITE).unwrap();
                fs.open(1, "c2.bin", CREATE_ALWAYS | WRITE).unwrap();
                for _ in 0..3 {
                    fs.write(0, &pattern(4096, 3)).unwrap();
                    fs.write(1, &pattern(4096, 4)).unwrap();
                }
                fs.close(0).unwrap();
                fs.close(1).unwrap();
                fs.mkdir("chained").unwrap();
                for i in 0..60 {
                    fs.write_file(&format!("chained/n{i:02}"), &[i]).unwrap();
                    if i % 20 == 0 {
                        fs.write_file(&format!("gap{i}"), &pattern(4096, 5)).unwrap();
                    }
                }
            })
        })
        .clone()
}

fn img() -> Img {
    Img::new(base())
}

fn refused_with(spoil: impl FnOnce(&mut Img)) -> Refusal {
    let mut i = img();
    spoil(&mut i);
    refusal(i.data)
}

#[test]
fn the_base_image_opens_and_reads() {
    let mut v = open_ok(base());
    let names: Vec<String> = list_root(&mut v).unwrap().iter().map(ascii).collect();
    assert_eq!(names, ["d", "f.txt", "c.bin", "c2.bin", "chained", "gap0", "gap20", "gap40"]);
    assert!(!find(&mut v, "c.bin").is_contiguous());
    assert!(!find(&mut v, "chained").is_contiguous());
    let chained = find(&mut v, "chained").dir().unwrap();
    assert_eq!(list(&mut v, chained).unwrap().len(), 60);
}

// The MBR.

#[test]
fn mbr_refusals() {
    let spoil = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut d = base();
        f(&mut d);
        refusal(d)
    };
    assert_eq!(spoil(&|d| d[510] = 0), Refusal::MbrSignature);
    assert_eq!(spoil(&|d| d[446 + 16 + 4] = 0xEE), Refusal::ProtectiveMbr);
    assert_eq!(spoil(&|d| d[446 + 4] = 0x0C), Refusal::PartitionType(0x0C));
    assert_eq!(spoil(&|d| d[446] = 0x01), Refusal::PartitionBootIndicator(1));
    assert_eq!(spoil(&|d| d[446 + 12..446 + 16].fill(0)), Refusal::PartitionEmpty);
    assert_eq!(spoil(&|d| d[446 + 12] -= 1), Refusal::VolumeExceedsPartition);
    for (index, why) in
        [(1, Refusal::PartitionEmpty), (3, Refusal::PartitionEmpty), (4, Refusal::PartitionIndex)]
    {
        let r = block_on(Volume::open_partition(Mem::new(base()), index)).map(|_| ());
        assert_eq!(r, Err(Error::Refused(why)), "{index}");
    }
}

// The main boot sector, changed in both regions with the checksums fixed, so that only the
// field's own check can trip.

#[test]
fn boot_sector_refusals() {
    type Spoil = Box<dyn Fn(&mut Img)>;
    let i = img();
    let (fat_offset, heap) = (i.fat_offset as u32, i.heap_offset as u32);
    let cases: Vec<(Spoil, Refusal)> = vec![
        (Box::new(|i| i.boot_byte(0, 0xE9)), Refusal::JumpBoot),
        (Box::new(|i| i.boot_byte(3, b'F')), Refusal::FileSystemName),
        (Box::new(|i| i.boot_byte(40, 1)), Refusal::MustBeZero),
        (Box::new(|i| i.boot_byte(511, 0)), Refusal::BootSignature),
        (Box::new(|i| i.boot_byte(108, 12)), Refusal::BytesPerSectorShift(12)),
        (Box::new(|i| i.boot_byte(109, 17)), Refusal::SectorsPerClusterShift(17)),
        (Box::new(|i| i.boot_byte(110, 2)), Refusal::NumberOfFats(2)),
        (Box::new(|i| i.boot_byte(105, 2)), Refusal::FileSystemRevision(0x0200)),
        (Box::new(|i| i.boot_byte(106, 1)), Refusal::ActiveFat),
        (Box::new(|i| i.boot_byte(112, 200)), Refusal::PercentInUse(200)),
        (Box::new(|i| i.boot_u32(64, 62)), Refusal::PartitionOffset),
        (Box::new(|i| i.boot_u32(72, 2000)), Refusal::VolumeLength),
        (Box::new(|i| i.boot_u32(80, 23)), Refusal::FatOffset),
        (Box::new(|i| i.boot_u32(84, 1)), Refusal::FatLength),
        (Box::new(move |i| i.boot_u32(88, fat_offset)), Refusal::ClusterHeapOffset),
        (Box::new(move |i| i.boot_u32(88, heap + 8)), Refusal::ClusterCount),
        (Box::new(|i| i.boot_u32(92, 0)), Refusal::ClusterCount),
        (Box::new(|i| i.boot_u32(96, 1)), Refusal::RootCluster),
        (Box::new(|i| i.boot_u32(96, 100_000)), Refusal::RootCluster),
    ];
    for (n, (spoil, why)) in cases.iter().enumerate() {
        assert_eq!(refused_with(spoil), *why, "case {n}");
    }
}

#[test]
fn a_volume_with_partition_offset_zero_opens() {
    let mut i = img();
    i.boot_u32(64, 0);
    open_ok(i.data);
}

/// A device that maps sector `base` to sector 0 of an image.
struct Shifted(Mem, u64);

impl BlockDevice for Shifted {
    type Error = MemError;

    async fn read(&mut self, lba: u64, s: &mut [u8; SECTOR_SIZE]) -> Result<(), MemError> {
        self.0.read(lba.wrapping_sub(self.1), s).await
    }
}

#[test]
fn a_volume_that_would_run_past_sector_2_to_the_32_is_refused() {
    let mut i = Img::new(formatted(16 * MIB, false, STOCK_AU, |_| {}));
    i.boot_u32(64, 0);
    let len = 16 * MIB as u64;
    // Past the end of a 64-bit device, past sector 2^32, and with its main boot region past it.
    for base in [u64::MAX - 1000, (1 << 32) - len + 1, (1 << 32) - 23, (1 << 32) - 11, 1 << 32] {
        let r = block_on(Volume::open(Shifted(Mem::new(i.data.clone()), base), base)).map(|_| ());
        assert_eq!(r, Err(Error::Refused(Refusal::VolumeLength)), "{base}");
    }
    // The same volume ending at sector 2^32 opens.
    let base = (1 << 32) - len;
    assert!(block_on(Volume::open(Shifted(Mem::new(i.data), base), base)).is_ok());
}

#[test]
fn boot_checksum_refusals() {
    // A byte of the main region's sectors 1 to 10, or of its checksum sector.
    for s in [1u64, 5, 9, 10, 11] {
        assert_eq!(
            refused_with(|i| {
                let at = i.sector(s) + 300;
                i.data[at] ^= 1;
            }),
            Refusal::MainBootChecksum,
            "{s}"
        );
    }
    // A byte of the main boot sector the checksum covers.
    assert_eq!(
        refused_with(|i| {
            let at = i.sector(0) + 120;
            i.data[at] ^= 1;
        }),
        Refusal::MainBootChecksum
    );
    for s in [13u64, 18, 23] {
        assert_eq!(
            refused_with(|i| {
                let at = i.sector(s) + 7;
                i.data[at] ^= 1;
            }),
            Refusal::BackupBootChecksum,
            "{s}"
        );
    }
}

#[test]
fn the_backup_region_must_copy_the_main_one() {
    // The serial number, a boot code byte, an OEM parameter byte, a field the parse refuses:
    // each changed in the backup only, with the backup's checksum fixed.
    for (s, at, v) in [(12u64, 100usize, 0x5Au8), (12, 200, 1), (21, 3, 1), (12, 0, 0)] {
        let r = refused_with(|i| {
            let o = i.sector(s) + at;
            i.data[o] ^= v.max(1);
            i.fix_boot();
        });
        assert_eq!(r, Refusal::BackupDiffers, "{s} {at}");
    }
    // VolumeFlags and PercentInUse may differ: only the main region's are kept current.
    let mut i = img();
    let main = i.sector(0);
    i.data[main + 106] = 0x02;
    i.data[main + 112] = 42;
    let backup = i.sector(12);
    i.data[backup + 112] = 7;
    let v = open_ok(i.data);
    assert_eq!(v.geometry().volume_flags(), 2);
    assert_eq!(v.geometry().percent_in_use(), 42);
}

// The root's critical entries.

#[test]
fn bitmap_refusals() {
    assert_eq!(
        refused_with(|i| {
            let at = i.root_entry(0x81);
            i.data[at] = 0x01;
        }),
        Refusal::NoBitmap
    );
    assert_eq!(
        refused_with(|i| {
            let (at, free) = (i.root_entry(0x81), i.free_in(i.root));
            i.data.copy_within(at..at + 32, free);
        }),
        Refusal::DuplicateBitmap
    );
    assert_eq!(
        refused_with(|i| {
            let at = i.root_entry(0x81);
            i.data[at + 1] = 1;
        }),
        Refusal::BitmapForSecondFat
    );
    assert_eq!(
        refused_with(|i| {
            let at = i.root_entry(0x81);
            i.data[at + 24] += 1;
        }),
        Refusal::BitmapLength
    );
    assert_eq!(
        refused_with(|i| {
            let at = i.root_entry(0x81);
            i.put_u32(at + 20, 1);
        }),
        Refusal::BitmapCluster
    );
    assert_eq!(refused_with(|i| i.set_fat(i.bitmap, i.bitmap + 1)), Refusal::BitmapNotContiguous);
    assert_eq!(refused_with(|i| i.set_fat(i.bitmap, 0)), Refusal::BitmapNotContiguous);
}

#[test]
fn the_bitmap_entry_must_be_in_the_roots_first_cluster() {
    let mut i = Img::new(stock(16 * MIB, |fs| {
        for n in 0..60 {
            fs.write_file(&format!("file{n:02}"), &[0]).unwrap();
        }
    }));
    let second = i.fat(i.root);
    assert_ne!(second, EOF, "the root has a second cluster");
    let (at, free) = (i.root_entry(0x81), i.free_in(second));
    i.data.copy_within(at..at + 32, free);
    i.data[at] = 0x01;
    assert_eq!(refusal(i.data), Refusal::BitmapNotInFirstCluster);
}

#[test]
fn the_bitmap_entry_in_the_first_slot_of_the_roots_second_cluster_is_refused() {
    let mut i = Img::new(stock(16 * MIB, |fs| {
        for n in 0..60 {
            fs.write_file(&format!("file{n:02}"), &[0]).unwrap();
        }
        for n in 0..60 {
            fs.unlink(&format!("file{n:02}")).unwrap();
        }
    }));
    let second = i.fat(i.root);
    assert_ne!(second, EOF, "the root has a second cluster");
    let (at, first_slot) = (i.root_entry(0x81), i.cluster(second));
    assert!(i.data[first_slot] != 0 && i.data[first_slot] & 0x80 == 0, "an unused entry");
    i.data.copy_within(at..at + 32, first_slot);
    i.data[at] = 0x01;
    assert_eq!(refusal(i.data), Refusal::BitmapNotInFirstCluster);
}

#[test]
fn upcase_refusals() {
    assert_eq!(
        refused_with(|i| {
            let at = i.root_entry(0x82);
            i.data[at] = 0x02;
        }),
        Refusal::NoUpcase
    );
    assert_eq!(
        refused_with(|i| {
            let (at, free) = (i.root_entry(0x82), i.free_in(i.root));
            i.data.copy_within(at..at + 32, free);
        }),
        Refusal::DuplicateUpcase
    );
    // The longest table, every code unit mapped, is a length the crate accepts.
    let r = refused_with(|i| {
        let at = i.root_entry(0x82);
        i.put_u64(at + 24, 128 * 1024);
    });
    assert_ne!(r, Refusal::UpcaseLength);
    for len in [0u64, 5791, 128 * 1024 + 2] {
        assert_eq!(
            refused_with(|i| {
                let at = i.root_entry(0x82);
                i.put_u64(at + 24, len);
            }),
            Refusal::UpcaseLength,
            "{len}"
        );
    }
    assert_eq!(
        refused_with(|i| {
            let at = i.root_entry(0x82);
            i.put_u32(at + 20, 0);
        }),
        Refusal::UpcaseCluster
    );
    assert_eq!(
        refused_with(|i| {
            let at = i.root_entry(0x82);
            i.data[at + 4] ^= 1;
        }),
        Refusal::UpcaseChecksum
    );
    assert_eq!(
        refused_with(|i| {
            let at = i.cluster(i.upcase) + 100;
            i.data[at] ^= 1;
        }),
        Refusal::UpcaseChecksum
    );
}

/// Replaces the up-case table with `table`, its length and checksum to match.
fn with_upcase(i: &mut Img, table: &[u16]) {
    let bytes: Vec<u8> = table.iter().flat_map(|c| c.to_le_bytes()).collect();
    let sum = bytes.iter().fold(0u32, |s, &b| s.rotate_right(1).wrapping_add(b.into()));
    let at = i.cluster(i.upcase);
    i.data[at..at + bytes.len()].copy_from_slice(&bytes);
    let e = i.root_entry(0x82);
    i.put_u32(e + 4, sum);
    i.put_u64(e + 24, bytes.len() as u64);
}

#[test]
fn the_upcase_tables_ascii_range_must_be_standard() {
    let standard: Vec<u16> =
        (0..128u16).map(|c| if (0x61..=0x7A).contains(&c) { c - 0x20 } else { c }).collect();
    let mut i = img();
    with_upcase(&mut i, &standard);
    open_ok(i.data);
    for c in [0x61usize, 0x7A, 0x41, 0x00, 0x7F] {
        let mut t = standard.clone();
        t[c] ^= 0x20;
        let mut i = img();
        with_upcase(&mut i, &t);
        assert_eq!(refusal(i.data), Refusal::UpcaseAscii, "{c:#x}");
    }
    // An identity run over the letters, and a table that stops at 'z'.
    let mut i = img();
    with_upcase(&mut i, &[0xFFFF, 0x80]);
    assert_eq!(refusal(i.data), Refusal::UpcaseAscii);
    let mut i = img();
    with_upcase(&mut i, &standard[..0x7B]);
    assert_eq!(refusal(i.data), Refusal::UpcaseAscii);
}

#[test]
fn label_refusals() {
    assert_eq!(
        refused_with(|i| {
            let (at, free) = (i.root_entry(0x83), i.free_in(i.root));
            i.data.copy_within(at..at + 32, free);
        }),
        Refusal::DuplicateVolumeLabel
    );
    assert_eq!(
        refused_with(|i| {
            let at = i.root_entry(0x83);
            i.data[at + 1] = 12;
        }),
        Refusal::VolumeLabel
    );
    // Eleven characters is the most.
    let mut i = img();
    let at = i.root_entry(0x83);
    i.data[at + 1] = 11;
    assert_eq!(open_ok(i.data).label().len(), 11);
}

#[test]
fn metadata_must_be_allocated() {
    assert_eq!(refused_with(|i| i.set_bit(i.root, false)), Refusal::MetadataNotAllocated);
    assert_eq!(refused_with(|i| i.set_bit(i.upcase, false)), Refusal::MetadataNotAllocated);
    // The up-case table's second cluster: its 5836 bytes take two of 4 KiB.
    assert_eq!(refused_with(|i| i.set_bit(i.upcase + 1, false)), Refusal::MetadataNotAllocated);
    assert_eq!(refused_with(|i| i.set_bit(i.bitmap, false)), Refusal::MetadataNotAllocated);
    // A second root cluster, free in the bitmap.
    let mut i = Img::new(stock(16 * MIB, |fs| {
        for n in 0..60 {
            fs.write_file(&format!("file{n:02}"), &[0]).unwrap();
        }
    }));
    let second = i.fat(i.root);
    i.set_bit(second, false);
    assert_eq!(refusal(i.data), Refusal::MetadataNotAllocated);
}

// Entries in the root: a refusal there stops the volume opening, as a bad set in the root
// would stop stock's lookups.

fn put_entry(i: &mut Img, c: u32, entry: [u8; 32]) -> usize {
    let at = i.free_in(c);
    i.data[at..at + 32].copy_from_slice(&entry);
    at
}

fn entry(t: u8) -> [u8; 32] {
    let mut e = [0u8; 32];
    e[0] = t;
    e
}

#[test]
fn unknown_and_misplaced_entries() {
    assert_eq!(
        refused_with(|i| {
            let r = i.root;
            put_entry(i, r, entry(0xA1));
        }),
        Refusal::TexFatPadding
    );
    assert_eq!(
        refused_with(|i| {
            let r = i.root;
            put_entry(i, r, entry(0x84));
        }),
        Refusal::UnknownCriticalPrimary(0x84)
    );
    assert_eq!(
        refused_with(|i| {
            let r = i.root;
            put_entry(i, r, entry(0xC0));
        }),
        Refusal::OrphanSecondary(0xC0)
    );
    assert_eq!(
        refused_with(|i| {
            let r = i.root;
            put_entry(i, r, entry(0xE3));
        }),
        Refusal::OrphanSecondary(0xE3)
    );
    // Root-only entries elsewhere: the volume opens, listing the folder refuses.
    for t in [0x81u8, 0x82, 0x83] {
        let mut i = img();
        let d = file_set(&i, i.root, "d");
        let first = u32::from_le_bytes(i.data[d + 52..d + 56].try_into().unwrap());
        put_entry(&mut i, first, entry(t));
        let mut v = open_ok(i.data);
        let d = find(&mut v, "d").dir().unwrap();
        assert_eq!(list(&mut v, d).map(|_| ()), Err(Error::Refused(Refusal::RootOnlyEntry(t))));
    }
}

#[test]
fn benign_primaries_are_skipped_after_their_checksum() {
    // A volume GUID, and a benign primary of a type the crate does not know with a benign
    // secondary.
    let mut i = img();
    let root = i.root;
    let at = put_entry(&mut i, root, entry(0xA0));
    i.data[at + 6..at + 22].copy_from_slice(b"0123456789abcdef");
    i.fix_set(at);
    let at = put_entry(&mut i, root, entry(0xBF));
    i.data[at + 1] = 1;
    put_entry(&mut i, root, entry(0xE7));
    i.fix_set(at);
    let good = i.data.clone();
    let mut v = open_ok(good.clone());
    assert_eq!(list_root(&mut v).unwrap().len(), 8);
    let mut bad = Img::new(good.clone());
    bad.data[at + 33] ^= 1;
    assert_eq!(refusal(bad.data), Refusal::SetChecksum);
    // Its secondary missing.
    let mut bad = Img::new(good.clone());
    bad.data[at + 32] = 0x00;
    assert_eq!(refusal(bad.data), Refusal::TruncatedSet);
    // In its place a secondary not in use, or a primary in use.
    for t in [0x40, 0x85] {
        let mut bad = Img::new(good.clone());
        bad.data[at + 32] = t;
        assert_eq!(refusal(bad.data), Refusal::TruncatedSet, "{t:#x}");
    }
}

/// The set of a name in cluster `c`.
fn file_set(i: &Img, c: u32, name: &str) -> usize {
    i.set_in(c, name)
}

#[test]
#[allow(clippy::too_many_lines, reason = "one table, a row a check")]
fn file_set_refusals_in_the_root() {
    type Spoil = fn(&mut Img, usize);
    let cases: &[(Spoil, Refusal)] = &[
        (|i, at| i.data[at + 2] ^= 1, Refusal::SetChecksum),
        (|i, at| i.data[at + 70] ^= 1, Refusal::SetChecksum),
        (
            |i, at| {
                i.data[at + 36] ^= 1;
                i.fix_set(at);
            },
            Refusal::NameHash,
        ),
        (
            |i, at| {
                i.data[at + 1] = 1;
                i.fix_set(at);
            },
            Refusal::SecondaryCount(1),
        ),
        (
            |i, at| {
                i.data[at + 1] = 19;
                i.fix_set(at);
            },
            Refusal::SecondaryCount(19),
        ),
        (
            |i, at| {
                i.data[at + 32] = 0xC1;
                i.fix_set(at);
            },
            Refusal::NoStreamExtension,
        ),
        (
            |i, at| {
                i.data[at + 35] = 0;
                i.fix_set(at);
            },
            Refusal::NameLength,
        ),
        (
            |i, at| {
                i.data[at + 35] = 16;
                i.fix_set(at);
            },
            Refusal::NameEntries,
        ),
        (
            |i, at| {
                i.data[at + 64] = 0xE0;
                i.fix_set(at);
            },
            Refusal::NameEntries,
        ),
        (
            |i, at| {
                i.data[at + 66] = b'/';
                i.fix_set(at);
            },
            Refusal::NameCharacter,
        ),
        (
            |i, at| {
                i.put_u64(at + 40, 5001);
                i.fix_set(at);
            },
            Refusal::ValidDataLength,
        ),
        (
            |i, at| {
                i.put_u32(at + 52, 0);
                i.fix_set(at);
            },
            Refusal::FileCluster,
        ),
        (
            |i, at| {
                i.put_u32(at + 52, 5000);
                i.fix_set(at);
            },
            Refusal::FileCluster,
        ),
        (
            |i, at| {
                i.data[at + 33] = 0x02;
                i.fix_set(at);
            },
            Refusal::FileCluster,
        ),
        (
            |i, at| {
                i.data[at + 4] |= 0x10;
                i.fix_set(at);
            },
            Refusal::DirectoryLength,
        ),
        // A secondary of another set, or the end, where the name should be.
        (
            |i, at| {
                i.data[at + 64] = 0x85;
            },
            Refusal::TruncatedSet,
        ),
        (
            |i, at| {
                i.data[at + 64] = 0x41;
            },
            Refusal::TruncatedSet,
        ),
    ];
    for (n, (spoil, why)) in cases.iter().enumerate() {
        let mut i = img();
        let at = file_set(&i, i.root, "f.txt");
        spoil(&mut i, at);
        assert_eq!(refusal(i.data), *why, "case {n}");
    }
}

#[test]
fn a_set_cut_off_by_the_end_of_its_directory() {
    // The last set in the root, claiming one secondary more: the next entry is the end.
    let mut i = img();
    let free = i.free_in(i.root);
    let mut at = i.cluster(i.root);
    let mut last = at;
    while at < free {
        if i.data[at] == 0x85 {
            last = at;
        }
        at += 32;
    }
    i.data[last + 1] += 1;
    i.fix_set(last);
    assert_eq!(refusal(i.data), Refusal::TruncatedSet);
    // A file entry in the last slot of a one-cluster folder.
    let mut i = img();
    let d = file_set(&i, i.root, "d");
    let first = u32::from_le_bytes(i.data[d + 52..d + 56].try_into().unwrap());
    let last = i.cluster(first) + 4096 - 32;
    let x = file_set(&i, first, "x.fit");
    for at in (i.free_in(first)..last).step_by(32) {
        i.data[at] = 0x01;
    }
    i.data.copy_within(x..x + 32, last);
    let mut v = open_ok(i.data);
    let d = find(&mut v, "d").dir().unwrap();
    assert_eq!(list(&mut v, d).map(|_| ()), Err(Error::Refused(Refusal::TruncatedSet)));
}

#[test]
fn a_bad_set_in_a_folder_stops_its_listing_only() {
    let mut i = img();
    let d = file_set(&i, i.root, "d");
    let first = u32::from_le_bytes(i.data[d + 52..d + 56].try_into().unwrap());
    let x = file_set(&i, first, "x.fit");
    i.data[x + 70] ^= 1;
    let mut v = open_ok(i.data);
    let d = find(&mut v, "d").dir().unwrap();
    assert_eq!(list(&mut v, d).map(|_| ()), Err(Error::Refused(Refusal::SetChecksum)));
    assert_eq!(
        block_on(v.find_path("d/x.fit")).map(|_| ()),
        Err(Error::Refused(Refusal::SetChecksum))
    );
    assert!(block_on(v.find_path("f.txt")).unwrap().is_some());
    // The listing ends after the error.
    let mut entries = v.entries(d);
    assert!(block_on(entries.next(&mut v)).is_err());
    assert_eq!(block_on(entries.next(&mut v)).unwrap(), None);
}

// Chains.

#[test]
fn a_broken_file_chain_fails_the_read() {
    let image = base();
    let mut v = open_ok(image.clone());
    let c = find(&mut v, "c.bin");
    let first = c.first_cluster();
    for (value, why) in [
        (0u32, Refusal::FatEntry { cluster: first, value: 0 }),
        (1, Refusal::FatEntry { cluster: first, value: 1 }),
        (0xFFFF_FFF7, Refusal::FatEntry { cluster: first, value: 0xFFFF_FFF7 }),
        (100_000, Refusal::FatEntry { cluster: first, value: 100_000 }),
        (EOF, Refusal::ChainTooShort),
    ] {
        let mut i = Img::new(image.clone());
        i.set_fat(first, value);
        let mut v = open_ok(i.data);
        let c = find(&mut v, "c.bin");
        // The first cluster reads; crossing into the second needs the FAT.
        let mut f = c.file().unwrap();
        let mut buf = [0u8; 4096];
        assert_eq!(block_on(f.read(&mut v, &mut buf)), Ok(4096));
        assert_eq!(block_on(f.read(&mut v, &mut buf)), Err(Error::Refused(why)), "{value:#x}");
        assert_eq!(f.position(), 4096);
    }
}

#[test]
fn a_broken_folder_chain_fails_the_listing() {
    let image = base();
    let mut v = open_ok(image.clone());
    let first = find(&mut v, "chained").first_cluster();
    for (value, why) in
        [(EOF, Refusal::ChainTooShort), (0, Refusal::FatEntry { cluster: first, value: 0 })]
    {
        let mut i = Img::new(image.clone());
        i.set_fat(first, value);
        let mut v = open_ok(i.data);
        let d = find(&mut v, "chained").dir().unwrap();
        assert_eq!(list(&mut v, d).map(|_| ()), Err(Error::Refused(why)), "{value:#x}");
    }
}

#[test]
fn a_loop_in_the_roots_chain_ends() {
    // Past the root's end-of-directory entry: the allocation check walks the chain.
    assert_eq!(refused_with(|i| i.set_fat(i.root, i.root)), Refusal::ChainTooLong);
    // Back to the first cluster, the scan meets the bitmap entry again.
    assert_eq!(
        refused_with(|i| {
            let free = i.free_in(i.root);
            let end = i.cluster(i.root) + i.cluster_size as usize;
            for at in (free..end).step_by(32) {
                i.data[at] = 0x01;
            }
            i.set_fat(i.root, i.root);
        }),
        Refusal::DuplicateVolumeLabel
    );
    // With no end-of-directory entry and a loop on a later cluster, the scan goes round
    // until the chain is longer than a directory may be.
    let mut i = Img::new(stock(16 * MIB, |fs| {
        for n in 0..60 {
            fs.write_file(&format!("file{n:02}"), &[0]).unwrap();
        }
    }));
    let second = i.fat(i.root);
    let size = i.cluster_size as usize;
    for c in [i.root, second] {
        let base = i.cluster(c);
        for at in (base..base + size).step_by(32) {
            if !matches!(i.data[at], 0x81..=0x83) {
                i.data[at] = 0x01;
            }
        }
    }
    i.set_fat(second, second);
    let mut mem = Mem::new(i.data);
    mem.budget = 10_000_000;
    let r = block_on(Volume::open_partition(&mut mem, 0)).map(|_| ());
    assert_eq!(r, Err(Error::Refused(Refusal::ChainTooLong)));
}

#[test]
fn a_set_cut_off_by_the_end_of_the_roots_chain() {
    // The root's chain ending after its first cluster cuts the set that crosses into the
    // second.
    let mut i = Img::new(stock(16 * MIB, |fs| {
        for n in 0..60 {
            fs.write_file(&format!("file{n:02}"), &[0]).unwrap();
        }
    }));
    let second = i.fat(i.root);
    i.set_fat(i.root, EOF);
    i.set_bit(second, true);
    assert_eq!(refusal(i.data), Refusal::TruncatedSet);
}
