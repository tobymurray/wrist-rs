//! Volumes formatted and filled by FatFs R0.15, read back.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

mod common;

use common::*;
use exfat_append::{Error, Refusal, Volume};
use fatfs_oracle::{CREATE_ALWAYS, WRITE};

const MIB: usize = 2048;

#[test]
fn a_fresh_stock_volume_opens_with_the_layout_stock_gives_it() {
    let v = open_ok(stock(16 * MIB, |_| {}));
    let g = v.geometry();
    // f_fdisk puts the partition at sector 63.
    assert_eq!(g.start(), 63);
    assert_eq!(g.cluster_size(), 4096);
    assert_eq!(g.volume_length(), 16 * 2048 - 63);
    assert!(g.cluster_count() > 3900);
    assert_eq!(g.volume_flags(), 0);
    // The FAT holds an entry for each cluster and the two reserved, in whole sectors at least.
    let fat_entries = u64::from(g.fat_length()) * 512 / 4;
    assert!(fat_entries >= u64::from(g.cluster_count()) + 2 && g.fat_length() > 1);
    assert!(g.fat_offset() + g.fat_length() <= g.cluster_heap_offset());
    let (bitmap_first, bitmap_len) = v.bitmap();
    assert_eq!(bitmap_len, u64::from(g.cluster_count()).div_ceil(8));
    assert!(bitmap_first >= 2);
    let (_, upcase_len, _) = v.upcase_table();
    assert!(upcase_len > 0 && upcase_len % 2 == 0);
    assert_eq!(v.label(), []);
    // Its layout prints, not its sector.
    let shown = format!("{v:?}");
    assert!(shown.starts_with("Volume { geometry: ") && shown.ends_with(", .. }"), "{shown}");
    assert!(shown.contains("upcase"), "{shown}");
}

#[test]
fn the_boot_checksum_is_the_checksum_sectors_and_covers_the_serial_not_the_flags() {
    let image = stock(16 * MIB, |_| {});
    let v = open_ok(image.clone());
    let sum = v.geometry().boot_checksum();
    let at = (63 + 11) * 512;
    assert_eq!(sum.to_le_bytes(), image[at..at + 4]);
    let mut img = Img::new(image.clone());
    img.boot_byte(106, 2);
    img.boot_byte(112, 40);
    assert_eq!(open_ok(img.data).geometry().boot_checksum(), sum, "flags and percent");
    let mut img = Img::new(image);
    img.boot_u32(100, v.geometry().serial() ^ 1);
    assert_ne!(open_ok(img.data).geometry().boot_checksum(), sum, "serial");
}

#[test]
fn an_empty_root_lists_nothing() {
    let mut v = open_ok(stock(16 * MIB, |_| {}));
    let root = v.root();
    assert!(root.is_root());
    assert_eq!(list(&mut v, root).unwrap(), [] as [exfat_append::Entry; 0]);
    assert_eq!(block_on(v.find(root, "nothing")).unwrap(), None);
}

#[test]
fn the_label_reads_back() {
    let mut v = open_ok(stock(16 * MIB, |fs| fs.set_label("UNA WATCH").unwrap()));
    assert_eq!(String::from_utf16(v.label()).unwrap(), "UNA WATCH");
    assert_eq!(list_root(&mut v).unwrap(), [] as [exfat_append::Entry; 0]);
}

#[test]
fn files_in_the_root_read_back_byte_for_byte() {
    let sizes = [0usize, 1, 511, 512, 513, 4095, 4096, 4097, 22_000, 160_000];
    let image = stock(16 * MIB, |fs| {
        for (i, &n) in sizes.iter().enumerate() {
            fs.write_file(&format!("f{i}.bin"), &pattern(n, i as u8)).unwrap();
        }
    });
    let mut v = open_ok(image);
    let entries = list_root(&mut v).unwrap();
    assert_eq!(entries.len(), sizes.len());
    for (i, &n) in sizes.iter().enumerate() {
        let e = &entries[i];
        assert_eq!(ascii(e), format!("f{i}.bin"));
        assert!(!e.is_dir());
        assert_eq!(e.len(), n as u64);
        assert_eq!(e.file().unwrap().is_empty(), n == 0);
        // FatFs writes a file that grows into free clusters as one run.
        assert!(e.is_contiguous() || n == 0, "f{i}");
        for chunk in [1, 7, 512, 4096, 100_000] {
            assert_eq!(read_all(&mut v, e, chunk).unwrap(), pattern(n, i as u8), "f{i} by {chunk}");
        }
    }
}

#[test]
fn interleaved_writes_make_chained_files_that_read_back() {
    let a = pattern(50_000, 1);
    let b = pattern(37_000, 2);
    let image = stock(16 * MIB, |fs| {
        fs.open(0, "a.bin", CREATE_ALWAYS | WRITE).unwrap();
        fs.open(1, "b.bin", CREATE_ALWAYS | WRITE).unwrap();
        for (ca, cb) in a.chunks(4096).zip(b.chunks(4096).chain(std::iter::repeat(&[][..]))) {
            fs.write(0, ca).unwrap();
            fs.write(1, cb).unwrap();
        }
        fs.close(0).unwrap();
        fs.close(1).unwrap();
    });
    let mut v = open_ok(image);
    let ea = find(&mut v, "a.bin");
    let eb = find(&mut v, "B.BIN");
    assert!(!ea.is_contiguous() && !eb.is_contiguous());
    assert_eq!(read_all(&mut v, &ea, 4096).unwrap(), a);
    assert_eq!(read_all(&mut v, &eb, 333).unwrap(), b);
}

#[test]
fn seeking_back_and_forth_in_a_chained_file() {
    let data = pattern(30_000, 9);
    let image = stock(16 * MIB, |fs| {
        fs.open(0, "a", CREATE_ALWAYS | WRITE).unwrap();
        fs.open(1, "b", CREATE_ALWAYS | WRITE).unwrap();
        for c in data.chunks(4096) {
            fs.write(0, c).unwrap();
            fs.write(1, c).unwrap();
        }
        fs.close(0).unwrap();
        fs.close(1).unwrap();
    });
    let mut v = open_ok(image);
    let e = find(&mut v, "a");
    assert!(!e.is_contiguous());
    let mut f = e.file().unwrap();
    assert_eq!(f.len(), 30_000);
    for pos in [20_000u64, 5, 29_999, 4096, 0, 12_288, 40_000] {
        f.seek(pos);
        let mut buf = [0u8; 100];
        let n = block_on(f.read(&mut v, &mut buf)).unwrap();
        let start = pos.min(30_000) as usize;
        let want = &data[start..(start + 100).min(30_000)];
        assert_eq!(&buf[..n], want, "{pos}");
        assert_eq!(f.position(), (start + n) as u64);
    }
}

#[test]
fn nested_directories_and_paths() {
    let image = stock(16 * MIB, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir("wrist-rs/Activity").unwrap();
        fs.mkdir("Apps").unwrap();
        fs.write_file("settings.json", b"{}").unwrap();
        fs.write_file("wrist-rs/Activity/2026-12-01-09-30-00.fit", &pattern(22_000, 3)).unwrap();
        fs.write_file("wrist-rs/Activity/2026-12-02-18-00-00.fit", &pattern(9_000, 4)).unwrap();
    });
    let mut v = open_ok(image);
    let names: Vec<String> = list_root(&mut v).unwrap().iter().map(ascii).collect();
    assert_eq!(names, ["wrist-rs", "Apps", "settings.json"]);
    let folder = find(&mut v, "WRIST-RS/activity");
    assert!(folder.is_dir());
    assert!(folder.is_contiguous());
    assert_eq!(folder.data_len(), 4096);
    let files = list(&mut v, folder.dir().unwrap()).unwrap();
    assert_eq!(
        files.iter().map(ascii).collect::<Vec<_>>(),
        ["2026-12-01-09-30-00.fit", "2026-12-02-18-00-00.fit"]
    );
    let fit = find(&mut v, "wrist-rs/Activity/2026-12-01-09-30-00.fit");
    assert_eq!(read_all(&mut v, &fit, 4096).unwrap(), pattern(22_000, 3));
    // The file times are FatFs's fixed date without a clock, `FF_NORTC_*` in ffconf.h.
    let t = fit.modified();
    assert_eq!(
        (t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second()),
        (2026, 12, 1, 0, 0, 0)
    );
    assert_eq!(block_on(v.find_path("wrist-rs/Missing/x")).unwrap(), None);
    assert_eq!(block_on(v.find_path("wrist-rs/Activity/none.fit")).unwrap(), None);
    assert_eq!(block_on(v.find_path("settings.json/x")).map(|_| ()), Err(Error::NotADirectory));
    assert!(fit.dir().is_none() && folder.file().is_none());
    assert_eq!(folder.dir().unwrap().first_cluster(), folder.first_cluster());
}

#[test]
fn a_search_reads_no_further_than_the_end_of_the_directory() {
    // The root's entries fit its first sector; the rest of its cluster is past its end.
    let image = stock(16 * MIB, |fs| fs.write_file("a.bin", b"x").unwrap());
    let opened = open_ok(image.clone()).into_device().reads.get();
    let mut v = open_ok(image);
    assert_eq!(block_on(v.find_path("missing.bin")).unwrap(), None);
    assert!(v.into_device().reads.get() - opened <= 1);
}

#[test]
fn invalid_names_are_refused_before_any_read() {
    let mut v = open_ok(stock(16 * MIB, |fs| fs.write_file("a", b"x").unwrap()));
    let long = "x".repeat(256);
    for bad in ["", "a/b", "caf\u{e9}", "a:b", "a*", "a\u{1}", long.as_str()] {
        assert_eq!(block_on(v.find(root_of(&v), bad)), Err(Error::InvalidName), "{bad:?}");
    }
    for bad in ["", "/a", "a/", "a//b"] {
        assert_eq!(block_on(v.find_path(bad)), Err(Error::InvalidName), "{bad:?}");
    }
    assert!(block_on(v.find(root_of(&v), &"x".repeat(255))).unwrap().is_none());
}

#[test]
fn a_directory_that_grows_into_free_clusters_stays_a_run() {
    let image = stock(16 * MIB, |fs| {
        fs.mkdir("d").unwrap();
        for i in 0..100 {
            fs.write_file(&format!("d/file{i:03}.fit"), &[i as u8]).unwrap();
        }
    });
    let mut v = open_ok(image);
    let d = find(&mut v, "d");
    // 100 sets of three entries is 300 entries: three 4 KiB clusters.
    assert_eq!(d.data_len(), 3 * 4096);
    let files = list(&mut v, d.dir().unwrap()).unwrap();
    assert_eq!(files.len(), 100);
    for (i, f) in files.iter().enumerate() {
        assert_eq!(ascii(f), format!("file{i:03}.fit"));
        assert_eq!(read_all(&mut v, f, 16).unwrap(), [i as u8]);
    }
    let last = find(&mut v, "d/FILE099.FIT");
    assert_eq!(read_all(&mut v, &last, 16).unwrap(), [99]);
}

/// A directory that has to grow while the cluster after it is taken is chained in the FAT.
fn chained_dir_image(files: usize) -> Vec<u8> {
    stock(16 * MIB, |fs| {
        fs.mkdir("d").unwrap();
        for i in 0..files {
            fs.write_file(&format!("d/file{i:03}.fit"), &pattern(100, i as u8)).unwrap();
            if i % 20 == 0 {
                fs.write_file(&format!("big{i:03}.bin"), &pattern(4096, 0)).unwrap();
            }
        }
    })
}

#[test]
fn a_directory_chained_in_the_fat_lists_and_reads() {
    let mut v = open_ok(chained_dir_image(150));
    let d = find(&mut v, "d");
    assert!(!d.is_contiguous(), "the folder is chained");
    let files = list(&mut v, d.dir().unwrap()).unwrap();
    assert_eq!(files.len(), 150);
    for (i, f) in files.iter().enumerate() {
        assert_eq!(ascii(f), format!("file{i:03}.fit"));
        assert_eq!(read_all(&mut v, f, 4096).unwrap(), pattern(100, i as u8));
    }
}

#[test]
fn a_root_chained_in_the_fat_lists_and_reads() {
    let image = stock(16 * MIB, |fs| {
        for i in 0..120 {
            fs.write_file(&format!("root{i:03}.txt"), &pattern(5000, i as u8)).unwrap();
        }
    });
    let mut v = open_ok(image);
    let files = list_root(&mut v).unwrap();
    assert_eq!(files.len(), 120);
    for (i, f) in files.iter().enumerate() {
        assert_eq!(ascii(f), format!("root{i:03}.txt"));
    }
    let last = find(&mut v, "root119.txt");
    assert_eq!(read_all(&mut v, &last, 4096).unwrap(), pattern(5000, 119));
}

#[test]
fn deleted_entries_are_skipped() {
    let image = stock(16 * MIB, |fs| {
        for i in 0..10 {
            fs.write_file(&format!("f{i}"), &[i]).unwrap();
        }
        for i in [0, 3, 4, 9] {
            fs.unlink(&format!("f{i}")).unwrap();
        }
        fs.write_file("after", b"z").unwrap();
    });
    let mut v = open_ok(image);
    let names: Vec<String> = list_root(&mut v).unwrap().iter().map(ascii).collect();
    // FatFs puts a new set in the first gap that fits.
    assert_eq!(names, ["after", "f1", "f2", "f5", "f6", "f7", "f8"]);
    assert_eq!(block_on(v.find(root_of(&v), "f3")).unwrap(), None);
}

#[test]
fn long_and_non_ascii_names() {
    let long = format!("{}.fit", "n".repeat(251));
    let image = stock(16 * MIB, |fs| {
        fs.write_file(&long, b"long").unwrap();
        fs.write_file("caf\u{e9} \u{65e5}\u{672c}.txt", b"utf").unwrap();
        fs.write_file("exactly15chars!", b"15").unwrap();
    });
    let mut v = open_ok(image);
    let entries = list_root(&mut v).unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(ascii(&entries[0]), long);
    assert_eq!(String::from_utf16(entries[1].name()).unwrap(), "caf\u{e9} \u{65e5}\u{672c}.txt");
    assert_eq!(entries[1].ascii_name(&mut [0; 255]), None);
    assert_eq!(read_all(&mut v, &entries[1], 8).unwrap(), b"utf");
    let e = find(&mut v, &long.to_uppercase());
    assert_eq!(read_all(&mut v, &e, 8).unwrap(), b"long");
    let e = find(&mut v, "EXACTLY15CHARS!");
    assert_eq!(read_all(&mut v, &e, 8).unwrap(), b"15");
}

#[test]
fn an_expanded_file_reads_only_its_valid_data() {
    let image = stock(16 * MIB, |fs| {
        fs.open(0, "pre.bin", CREATE_ALWAYS | WRITE).unwrap();
        fs.expand(0, 64 * 1024).unwrap();
        fs.close(0).unwrap();
    });
    let mut v = open_ok(image);
    let e = find(&mut v, "pre.bin");
    assert!(e.is_contiguous());
    assert_eq!(e.data_len(), 64 * 1024);
    assert!(e.len() <= e.data_len());
    assert_eq!(read_all(&mut v, &e, 4096).unwrap().len() as u64, e.len());
}

#[test]
fn every_cluster_size_fatfs_formats() {
    for au in [512u32, 1024, 4096, 32 * 1024, 128 * 1024] {
        let data = pattern(300_000, 7);
        let image = formatted(64 * MIB, true, au, |fs| {
            fs.mkdir("d").unwrap();
            fs.write_file("d/x.bin", &data).unwrap();
        });
        let mut v = open_ok(image);
        assert_eq!(v.geometry().cluster_size(), au);
        let e = find(&mut v, "d/x.bin");
        assert_eq!(read_all(&mut v, &e, 1000).unwrap(), data, "{au}");
    }
}

#[test]
fn a_volume_without_a_partition_table_opens_at_its_sector() {
    let image = formatted(16 * MIB, false, STOCK_AU, |fs| fs.write_file("x", b"sfd").unwrap());
    assert_eq!(refusal(image.clone()), Refusal::MbrIsVolume);
    let mut v = block_on(Volume::open(Mem::new(image), 0)).unwrap();
    assert_eq!(v.geometry().start(), 0);
    let e = find(&mut v, "x");
    assert_eq!(read_all(&mut v, &e, 8).unwrap(), b"sfd");
}

#[test]
fn a_volume_borrows_its_device_and_gives_it_back() {
    let image = stock(16 * MIB, |fs| fs.write_file("x", b"y").unwrap());
    let mut mem = Mem::new(image);
    {
        let mut v = block_on(Volume::open_partition(&mut mem, 0)).unwrap();
        assert!(block_on(v.find(root_of(&v), "x")).unwrap().is_some());
    }
    let reads = mem.reads.get();
    assert!(reads > 0);
    let v = block_on(Volume::open_partition(mem, 0)).unwrap();
    assert!(v.into_device().reads.get() > reads);
}

#[test]
fn metadata_and_files_are_allocated_in_the_bitmap() {
    let image = stock(16 * MIB, |fs| fs.write_file("x", &pattern(10_000, 0)).unwrap());
    let mut v = open_ok(image);
    let e = find(&mut v, "x");
    for c in e.first_cluster()..e.first_cluster() + 3 {
        assert!(block_on(v.cluster_allocated(c)).unwrap(), "{c}");
    }
    let last = v.geometry().cluster_count() + 1;
    assert!(!block_on(v.cluster_allocated(last)).unwrap());
    for c in [0, 1, last + 1] {
        assert_eq!(block_on(v.cluster_allocated(c)), Err(Error::Refused(Refusal::FileCluster)));
    }
}

#[test]
fn opening_reads_a_bounded_number_of_sectors() {
    let image = stock(64 * MIB, |fs| {
        for i in 0..40 {
            fs.write_file(&format!("f{i}"), &[0]).unwrap();
        }
    });
    let v = open_ok(image);
    let reads = v.into_device().reads.get();
    // Two boot regions, the root, the up-case table, and a few FAT and bitmap sectors.
    assert!(reads < 60, "{reads}");
}

#[test]
fn device_errors_are_passed_through() {
    let image = stock(16 * MIB, |fs| fs.write_file("x", &pattern(9000, 0)).unwrap());
    let opened = open_ok(image.clone()).into_device().reads.get();
    for budget in 0..opened {
        let mut mem = Mem::new(image.clone());
        mem.budget = budget;
        assert_eq!(
            block_on(Volume::open_partition(mem, 0)).map(|_| ()),
            Err(Error::Device(MemError::OverBudget))
        );
    }
    // A truncated image fails at the first sector it lacks.
    let mut short = image.clone();
    short.truncate(64 * 512);
    assert_eq!(open(short).map(|_| ()), Err(Error::Device(MemError::PastEnd)));
}

/// Polls `f` once, with a waker that does nothing, and drops it: a caller's `select` or timeout
/// giving up on a call.
fn poll_once_and_drop<F: core::future::Future>(f: F) -> bool {
    let mut f = core::pin::pin!(f);
    let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
    f.as_mut().poll(&mut cx).is_pending()
}

#[test]
fn a_listing_or_a_read_dropped_part_way_leaves_it_where_the_last_call_did() {
    let image = stock(16 * 2048, |fs| {
        fs.mkdir("d").unwrap();
        // Sets of twelve entries: a call yields before it has one whole.
        for i in 0..6 {
            fs.write_file(&format!("d/{}{i}", "n".repeat(150)), b"x").unwrap();
        }
        fs.write_file("big.bin", &pattern(64 * 1024, 7)).unwrap();
    });
    let mut v = open_ok(image);
    let d = find(&mut v, "d").dir().unwrap();
    let mut entries = v.entries(d);
    let first = block_on(entries.next(&mut v)).unwrap().unwrap();
    assert!(poll_once_and_drop(entries.next(&mut v)));
    let mut names = vec![ascii(&first)];
    while let Some(e) = block_on(entries.next(&mut v)).unwrap() {
        names.push(ascii(&e));
    }
    assert_eq!(names, (0..6).map(|i| format!("{}{i}", "n".repeat(150))).collect::<Vec<_>>());

    let big = find(&mut v, "big.bin");
    let mut file = big.file().unwrap();
    let mut buf = vec![0u8; 8192];
    assert!(poll_once_and_drop(file.read(&mut v, &mut buf)));
    assert_eq!(file.position(), 0);
    assert_eq!(read_all(&mut v, &big, 8192).unwrap(), pattern(64 * 1024, 7));
    let n = block_on(file.read(&mut v, &mut buf)).unwrap();
    assert_eq!((n, &buf[..], file.position()), (8192, &pattern(8192, 7)[..], 8192));
}

#[test]
fn a_bitmap_followed_by_a_free_cluster_opens() {
    // Only the bitmap's own clusters are checked as allocated: the up-case table moved to the
    // heap's end leaves the cluster after the bitmap free.
    let mut img = Img::new(stock(16 * 2048, |_| {}));
    let v = open_ok(img.data.clone());
    let (bitmap, bitmap_len) = v.bitmap();
    let (upcase, upcase_len, _) = v.upcase_table();
    let count = v.geometry().cluster_count();
    drop(v);
    let cs = img.cluster_size;
    assert_eq!(u64::from(upcase), u64::from(bitmap) + bitmap_len.div_ceil(cs));
    let n = upcase_len.div_ceil(cs) as u32;
    let to = count + 2 - n;
    let mut c = upcase;
    for k in 0..n {
        let (from, dest) = (img.cluster(c), img.cluster(to + k));
        let bytes = img.data[from..from + cs as usize].to_vec();
        img.data[dest..dest + cs as usize].copy_from_slice(&bytes);
        let next = img.fat(c);
        img.set_fat(c, 0);
        img.set_bit(c, false);
        img.set_fat(to + k, if k + 1 == n { 0xFFFF_FFFF } else { to + k + 1 });
        img.set_bit(to + k, true);
        c = next;
    }
    let at = img.root_entry(0x82);
    img.put_u32(at + 20, to);
    let v = open_ok(img.data);
    assert_eq!(v.upcase_table().0, to);
    assert!(!block_on(open_ok(v.into_device().data).cluster_allocated(upcase)).unwrap());
}
