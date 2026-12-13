//! Appending files to volumes FatFs made, read back by the crate and by FatFs, checked by
//! `fsck.exfat`, with every refusal tripped.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::many_single_char_names)]

mod common;

use common::*;
use exfat_append::{
    AppendDir, Appended, BlockDevice, Dir, Plan, Refusal, SectorWrite, Source, Timestamp, Volume,
    WriteError, WriteKind, MAX_APPEND_LEN, MAX_APPEND_NAME, SECTOR_SIZE,
};
use fatfs_oracle::FatFs;
use std::convert::Infallible;

const MIB: usize = 2048;
const FOLDER: &str = "wrist-rs/Activity";

fn when() -> Timestamp {
    Timestamp::new(2026, 12, 1, 9, 30, 0).unwrap().with_utc_offset(-300).unwrap()
}

fn later() -> Timestamp {
    Timestamp::new(2026, 12, 1, 10, 31, 17).unwrap().with_utc_offset(-300).unwrap()
}

/// A stock volume with the archive's folder made as a PC would, files around it, and a few in
/// it.
fn volume(au: u32) -> Vec<u8> {
    formatted(16 * MIB, true, au, |fs| {
        fs.set_label("UNA WATCH").unwrap();
        fs.write_file("settings.json", b"{\"a\":1}").unwrap();
        fs.mkdir("Apps").unwrap();
        fs.write_file("Apps/big.bin", &pattern(70_000, 1)).unwrap();
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        fs.write_file("wrist-rs/Activity/2026-11-30-08-00-00.fit", &pattern(9_000, 2)).unwrap();
        fs.write_file("after.txt", &pattern(5_000, 3)).unwrap();
    })
}

fn folder<D: BlockDevice>(v: &mut Volume<D>) -> Dir
where
    D::Error: std::fmt::Debug,
{
    block_on(v.find_path(FOLDER)).unwrap().unwrap().dir().unwrap()
}

/// The folder, found for appends.
fn target<D: BlockDevice>(v: &mut Volume<D>) -> AppendDir
where
    D::Error: std::fmt::Debug,
{
    block_on(v.append_dir(FOLDER)).unwrap()
}

fn plan(
    v: &mut Volume<Mem>,
    name: &str,
    data: &[u8],
) -> Result<Plan, WriteError<MemError, exfat_append::TooShort>> {
    let dir = target(v);
    block_on(v.plan_append(&dir, name, data.len() as u32, when(), later(), &mut &data[..]))
}

/// Appends `data` as `name` to the folder and gives back the image, the plan and the result.
fn append(image: Vec<u8>, name: &str, data: &[u8]) -> (Vec<u8>, Plan, Appended) {
    let mut v = open_ok(image);
    let p = plan(&mut v, name, data).expect("plans");
    let done = block_on(v.append(&p, &mut &data[..], &mut ())).expect("appends");
    (v.into_device().data, p, done)
}

fn fatfs_read(image: Vec<u8>, path: &str, max: usize) -> Result<Vec<u8>, fatfs_oracle::Fr> {
    let mut fs = FatFs::with_image(image);
    fs.mount().expect("FatFs mounts the volume");
    let r = fs.read_file(path, max);
    fs.unmount().unwrap();
    r
}

#[test]
fn an_appended_file_reads_back_through_the_crate_and_fatfs() {
    let data = pattern(22_000, 9);
    let name = "2026-12-01-09-30-00.fit";
    let (image, p, done) = append(volume(4096), name, &data);
    assert_eq!((done.first_cluster, done.clusters), (p.first_cluster(), 6));
    assert_eq!(done.crc, exfat_append::crc32(&data));

    let mut v = open_ok(image.clone());
    let e = find(&mut v, &format!("{FOLDER}/{name}"));
    assert!(e.is_contiguous() && !e.is_dir());
    assert_eq!((e.len(), e.data_len(), e.first_cluster()), (22_000, 22_000, p.first_cluster()));
    assert_eq!(e.attributes(), 0x20);
    assert_eq!(e.created(), when());
    assert_eq!(e.modified(), later());
    let a = e.accessed();
    assert_eq!(
        (a.year(), a.month(), a.day(), a.hour(), a.minute(), a.second()),
        (2026, 12, 1, 10, 31, 16)
    );
    assert_eq!(a.utc_offset_minutes(), Some(-300));
    assert_eq!(read_all(&mut v, &e, 4096).unwrap(), data);
    for c in p.first_cluster()..p.first_cluster() + 6 {
        assert!(block_on(v.cluster_allocated(c)).unwrap());
    }
    let names: Vec<String> = {
        let d = folder(&mut v);
        list(&mut v, d)
    }
    .unwrap()
    .iter()
    .map(ascii)
    .collect();
    assert_eq!(names, ["2026-11-30-08-00-00.fit", name]);

    // FatFs reads it, then writes files of its own around it, and
    // it still reads the same: FatFs's allocator respects its bits.
    assert_eq!(fatfs_read(image.clone(), &format!("{FOLDER}/{name}"), 100_000).unwrap(), data);
    let mut fs = FatFs::with_image(image);
    fs.mount().unwrap();
    for i in 0..20u8 {
        fs.write_file(
            &format!("{FOLDER}/stock{i:02}.fit"),
            &pattern(3000 + usize::from(i) * 999, i),
        )
        .unwrap();
        fs.write_file(&format!("root{i:02}.bin"), &pattern(7000, i)).unwrap();
    }
    assert_eq!(fs.read_file(&format!("{FOLDER}/{name}"), 100_000).unwrap(), data);
    fs.unmount().unwrap();
    let image = fs.image();
    drop(fs);
    let mut v = open_ok(image);
    let e = find(&mut v, &format!("{FOLDER}/{name}"));
    assert_eq!(read_all(&mut v, &e, 512).unwrap(), data);
    for i in 0..20u8 {
        let s = find(&mut v, &format!("{FOLDER}/stock{i:02}.fit"));
        assert_eq!(read_all(&mut v, &s, 4096).unwrap(), pattern(3000 + usize::from(i) * 999, i));
    }
}

#[test]
fn only_the_planned_sectors_and_bits_change() {
    let before = volume(4096);
    let data = pattern(40_000, 4);
    let (after, p, _) = append(before.clone(), "2026-12-01-09-30-00.fit", &data);
    let (bitmap, nb) = p.bitmap_sectors();
    let (run, nd) = p.data_sectors();
    let dir = p.directory_sector();
    for (s, (b, a)) in before.chunks(512).zip(after.chunks(512)).enumerate() {
        let s = s as u32;
        if b == a {
            continue;
        }
        assert!(
            (bitmap..bitmap + nb).contains(&s) || (run..run + nd).contains(&s) || s == dir,
            "sector {s} changed"
        );
    }
    // In the bitmap, exactly the run's bits went from 0 to 1.
    let img = Img::new(before.clone());
    let at = img.cluster(img.bitmap);
    let changed: Vec<u32> = (0..32_000u32)
        .filter(|&bit| {
            let (byte, m) = (at + bit as usize / 8, 1 << (bit % 8));
            before[byte] & m != after[byte] & m
        })
        .map(|bit| bit + 2)
        .collect();
    let want: Vec<u32> = (p.first_cluster()..p.first_cluster() + p.clusters()).collect();
    assert_eq!(changed, want);
    for c in want {
        let bit = (c - 2) as usize;
        assert_eq!(before[at + bit / 8] & (1 << (bit % 8)), 0);
    }
    // In the directory sector, only the slot changed, from unused entries to the set.
    let (slot, n) = p.slot();
    let o = dir as usize * 512;
    let r = o + slot as usize * 32..o + (slot + n) as usize * 32;
    for i in o..o + 512 {
        if !r.contains(&i) {
            assert_eq!(before[i], after[i], "byte {} of the directory sector", i - o);
        }
    }
    assert!(before[r.clone()].chunks(32).all(|e| e[0] & 0x80 == 0));
    assert_eq!(&after[r], p.entry_set().entries().concat().as_slice());
    // The run's tail after the file is zero.
    let end = run as usize * 512 + data.len();
    assert_eq!(&after[run as usize * 512..end], data.as_slice());
    assert!(after[end..(run + nd) as usize * 512].iter().all(|&b| b == 0));
}

#[test]
fn the_writes_go_out_in_the_plans_order_and_the_guard_sees_each() {
    let mut v = open_ok(volume(4096));
    let data = pattern(10_000, 5);
    let p = plan(&mut v, "a.fit", &data).unwrap();
    assert_eq!(p.writes(), 1 + 24 + 1);
    let debug = format!("{p:?}");
    let want = format!(
        "Plan {{ name: \"a.fit\", len: 10000, first_cluster: {}, clusters: {}, directory_lba: {}, slot: {}, .. }}",
        p.first_cluster(),
        p.clusters(),
        p.directory_sector(),
        p.slot().0
    );
    assert_eq!(debug, want);
    let mut seen = Vec::new();
    let mut guard = |w: &SectorWrite<'_>| {
        seen.push((w.index, w.lba, w.kind, w.before.copied(), *w.after));
        true
    };
    block_on(v.append(&p, &mut &data[..], &mut guard)).unwrap();
    let image = v.into_device().data;
    assert_eq!(seen.len() as u32, p.writes());
    for (i, (index, lba, kind, before, after)) in seen.iter().enumerate() {
        assert_eq!(*index, i as u32);
        assert_eq!(Some((*lba, *kind)), p.write(i as u32));
        assert_eq!(before.is_some(), *kind != WriteKind::Data);
        let o = (*lba as usize) * 512;
        assert_eq!(&image[o..o + 512], after.as_slice(), "write {i}");
    }
    assert_eq!(p.write(p.writes()), None);
    let kinds: Vec<WriteKind> = seen.iter().map(|s| s.2).collect();
    assert_eq!(kinds[0], WriteKind::Bitmap);
    assert!(kinds[1..25].iter().all(|&k| k == WriteKind::Data));
    assert_eq!(kinds[25], WriteKind::Directory);
}

#[test]
fn a_guard_that_refuses_stops_the_append_before_that_write() {
    let base = volume(4096);
    let data = pattern(5_000, 6);
    let writes = {
        let mut v = open_ok(base.clone());
        plan(&mut v, "a.fit", &data).unwrap().writes()
    };
    for stop in 0..writes {
        let mut v = open_ok(base.clone());
        let p = plan(&mut v, "a.fit", &data).unwrap();
        let mut n = 0u32;
        let mut guard = |w: &SectorWrite<'_>| {
            n += 1;
            w.index < stop
        };
        let lba = p.write(stop).unwrap().0;
        assert_eq!(
            block_on(v.append(&p, &mut &data[..], &mut guard)),
            Err(WriteError::Guard { index: stop, lba })
        );
        assert_eq!(n, stop + 1);
        // Nothing past the refused write reached the device.
        let image = v.into_device().data;
        for i in stop..writes {
            let (lba, _) = p.write(i).unwrap();
            let o = lba as usize * 512;
            assert_eq!(&image[o..o + 512], &base[o..o + 512], "write {i} after a stop at {stop}");
        }
    }
}

/// A source that hands out bytes in order and checks it is asked for at most a sector at a
/// time, never past the end.
struct Streamed {
    len: u64,
    seed: u8,
    asked: Vec<(u64, usize)>,
}

impl Source for Streamed {
    type Error = Infallible;

    #[allow(clippy::unused_async_trait_impl, reason = "the bytes are computed")]
    async fn read(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), Infallible> {
        assert!(buf.len() <= SECTOR_SIZE);
        assert!(offset + buf.len() as u64 <= self.len);
        for (i, b) in buf.iter_mut().enumerate() {
            *b = byte_at(offset + i as u64, self.seed);
        }
        self.asked.push((offset, buf.len()));
        Ok(())
    }
}

fn byte_at(i: u64, seed: u8) -> u8 {
    (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[1] ^ seed ^ (i >> 16) as u8
}

#[test]
fn a_file_larger_than_any_buffer_is_streamed_a_sector_at_a_time() {
    for au in [512u32, 4096, 32 * 1024] {
        let len = 700_001u64;
        let mut v = open_ok(volume(au));
        let dir = target(&mut v);
        let mut src = Streamed { len, seed: 3, asked: Vec::new() };
        let p =
            block_on(v.plan_append(&dir, "big.fit", len as u32, when(), when(), &mut src)).unwrap();
        assert_eq!(src.asked, [(0, 512)]);
        src.asked.clear();
        let done = block_on(v.append(&p, &mut src, &mut ())).unwrap();
        // The first sector again, to check it is unchanged, then each sector in turn.
        let mut want = vec![(0, 512)];
        want.extend((0..len.div_ceil(512)).map(|j| (j * 512, (len - j * 512).min(512) as usize)));
        assert_eq!(src.asked, want, "{au}");
        let data: Vec<u8> = (0..len).map(|i| byte_at(i, 3)).collect();
        assert_eq!(done.crc, exfat_append::crc32(&data));
        assert_eq!(u64::from(done.clusters), len.div_ceil(u64::from(au)));
        let image = v.into_device().data;
        let mut v = open_ok(image.clone());
        let e = find(&mut v, &format!("{FOLDER}/big.fit"));
        assert_eq!(read_all(&mut v, &e, 100_000).unwrap(), data, "{au}");
        assert_eq!(fatfs_read(image, &format!("{FOLDER}/big.fit"), 800_000).unwrap(), data, "{au}");
    }
}

#[test]
fn files_of_every_awkward_length() {
    let mut image = volume(4096);
    let lens = [1usize, 2, 511, 512, 513, 4095, 4096, 4097, 8192, 12_289];
    for (i, &len) in lens.iter().enumerate() {
        let data = pattern(len, i as u8);
        image = append(image, &format!("f{i}.fit"), &data).0;
    }
    let mut v = open_ok(image.clone());
    for (i, &len) in lens.iter().enumerate() {
        let e = find(&mut v, &format!("{FOLDER}/f{i}.fit"));
        assert_eq!(read_all(&mut v, &e, 777).unwrap(), pattern(len, i as u8));
        assert_eq!(e.data_len(), len as u64);
    }
    for (i, &len) in lens.iter().enumerate() {
        let got = fatfs_read(image.clone(), &format!("{FOLDER}/f{i}.fit"), 20_000).unwrap();
        assert_eq!(got, pattern(len, i as u8), "f{i}");
    }
}

#[test]
fn a_set_too_long_for_the_rest_of_the_sector_pads_it_and_goes_in_the_next() {
    // Five sets of three leave one entry in the first sector.
    let mut image = stock(16 * MIB, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
    });
    for i in 0..5 {
        let (next, p, _) = append(image, &format!("f{i}"), &[i]);
        assert_eq!(p.padding(), None);
        image = next;
    }
    let before = image.clone();
    // The padding taken since the plan refuses the append before any write.
    let mut v = open_ok(image.clone());
    let p = plan(&mut v, "g", b"g").unwrap();
    let (pad_lba, pad_from) = p.padding().unwrap();
    let mut taken = image.clone();
    taken[pad_lba as usize * 512 + usize::from(pad_from) * 32] = 0x85;
    let mut v = open_ok(taken.clone());
    assert_eq!(block_on(v.append(&p, &mut &b"g"[..], &mut ())), Err(WriteError::Changed));
    assert_eq!(v.into_device().data, taken);
    let (image, p, _) = append(image, "g", b"g");
    let (pad_lba, pad_from) = p.padding().unwrap();
    assert_eq!(pad_from, 15);
    assert_eq!(p.directory_sector(), pad_lba + 1);
    assert_eq!(p.slot(), (0, 3));
    // The bitmap, a 4 KiB cluster's eight sectors, the padding and the commit.
    assert_eq!(p.writes(), 1 + 8 + 1 + 1);
    assert_eq!(p.write(9), Some((pad_lba, WriteKind::Directory)));
    assert_eq!(p.write(10), Some((pad_lba + 1, WriteKind::Directory)));
    assert_eq!(p.write(11), None);
    // Only the padded entry changed in its sector: to an unused entry that is not the end.
    let o = pad_lba as usize * 512;
    assert_eq!(&image[o..o + 480], &before[o..o + 480]);
    assert_eq!(image[o + 480], 0x05);
    assert!(image[o + 481..o + 512].iter().all(|&b| b == 0));
    let mut v = open_ok(image.clone());
    let names: Vec<String> = {
        let d = folder(&mut v);
        list(&mut v, d)
    }
    .unwrap()
    .iter()
    .map(ascii)
    .collect();
    assert_eq!(names, ["f0", "f1", "f2", "f3", "f4", "g"]);
    assert_eq!(fatfs_read(image.clone(), &format!("{FOLDER}/g"), 8).unwrap(), b"g");
    // The next set goes after it, in the same sector, without padding.
    let (image, p, _) = append(image, "h", b"h");
    assert_eq!((p.padding(), p.directory_sector(), p.slot()), (None, pad_lba + 1, (3, 3)));
    assert_eq!(fatfs_read(image.clone(), &format!("{FOLDER}/h"), 8).unwrap(), b"h");
    // The checker's only complaints are the zero last-access dates FatFs gave the two folders.
    if let Some((finished, errors, text)) = fsck(&image, 63, "padded.img") {
        assert!(finished, "{text}");
        assert_eq!(errors, ["ERROR: bad date 1980-00-00."; 2], "{text}");
    }
}

#[test]
fn names_of_every_entry_count_up_to_a_sector() {
    let mut image = volume(4096);
    let mut names = Vec::new();
    for len in [1usize, 14, 15, 16, 30, 31, 100, MAX_APPEND_NAME] {
        let name: String = (0..len).map(|i| (b'a' + (i % 26) as u8) as char).collect();
        let name = format!("{}{}", &name[..len - 1], len % 10);
        image = append(image, &name, name.as_bytes()).0;
        names.push(name);
    }
    let mut v = open_ok(image.clone());
    for n in &names {
        let e = find(&mut v, &format!("{FOLDER}/{}", n.to_uppercase()));
        assert_eq!(read_all(&mut v, &e, 512).unwrap(), n.as_bytes());
    }
    for n in &names {
        assert_eq!(fatfs_read(image.clone(), &format!("{FOLDER}/{n}"), 512).unwrap(), n.as_bytes());
    }
}

#[test]
fn a_run_across_two_bitmap_sectors() {
    // 512-byte clusters, so a bitmap sector covers 4096 clusters; a file pushes the first free
    // cluster to just before the boundary.
    let empty = formatted(16 * MIB, true, 512, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
    });
    let first_free = {
        let mut v = open_ok(empty.clone());
        (2..u32::MAX).find(|&c| !block_on(v.cluster_allocated(c)).unwrap()).unwrap()
    };
    let image = formatted(16 * MIB, true, 512, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        fs.write_file("filler", &pattern((4096 - 3 - first_free as usize) * 512, 1)).unwrap();
    });
    let data = pattern(10 * 512, 7);
    let mut v = open_ok(image.clone());
    let p = plan(&mut v, "x.fit", &data).unwrap();
    // Bits 4091 to 4100: the boundary is between bits 4095 and 4096.
    assert_eq!(p.first_cluster(), 4093);
    assert_eq!(p.bitmap_sectors().1, 2);
    assert_eq!(p.writes(), 2 + 10 + 1);
    let (image, _, _) = append(image, "x.fit", &data);
    assert_eq!(fatfs_read(image.clone(), &format!("{FOLDER}/x.fit"), 9000).unwrap(), data);
    let mut v = open_ok(image);
    for c in 4093..4103 {
        assert!(block_on(v.cluster_allocated(c)).unwrap());
    }
    assert!(!block_on(v.cluster_allocated(4103)).unwrap());
}

#[test]
fn a_folder_fills_and_then_has_no_slot() {
    // A folder a PC makes has one cluster: 128 entries, 32 sets of four.
    let mut image = stock(16 * MIB, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
    });
    for i in 0..32 {
        let name = format!("2026-12-{:02}-{:02}-30-00.fit", i % 28 + 1, i / 28 + 9);
        image = append(image, &name, &[i as u8]).0;
    }
    let mut v = open_ok(image.clone());
    assert_eq!(
        {
            let d = folder(&mut v);
            list(&mut v, d)
        }
        .unwrap()
        .len(),
        32
    );
    assert_eq!(plan(&mut v, "2026-12-31-23-59-59.fit", b"x").map(|_| ()), Err(WriteError::NoSlot));
    // A shorter name's set of three does not fit either.
    assert_eq!(plan(&mut v, "short", b"x").map(|_| ()), Err(WriteError::NoSlot));
    // FatFs can still read them all.
    let mut fs = FatFs::with_image(image);
    fs.mount().unwrap();
    assert_eq!(fs.read_file(&format!("{FOLDER}/2026-12-01-09-30-00.fit"), 8).unwrap(), [0]);
}

#[test]
fn a_gap_left_by_deleted_files_is_used_and_entries_after_it_stay_visible() {
    let image = stock(16 * MIB, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        for i in 0..8 {
            fs.write_file(&format!("{FOLDER}/2026-11-0{i}-00-00-00.fit"), &[i]).unwrap();
        }
        fs.unlink(&format!("{FOLDER}/2026-11-02-00-00-00.fit")).unwrap();
    });
    let (image, p, _) = append(image, "2026-12-01-09-30-00.fit", b"new");
    // The deleted set's four entries, the third set of the first sector, hold the new one.
    assert_eq!(p.slot(), (8, 4));
    let mut v = open_ok(image.clone());
    let names: Vec<String> = {
        let d = folder(&mut v);
        list(&mut v, d)
    }
    .unwrap()
    .iter()
    .map(ascii)
    .collect();
    assert_eq!(names.len(), 8);
    assert_eq!(names[2], "2026-12-01-09-30-00.fit");
    assert_eq!(names[7], "2026-11-07-00-00-00.fit");
    assert_eq!(
        fatfs_read(image.clone(), &format!("{FOLDER}/2026-11-07-00-00-00.fit"), 8).unwrap(),
        [7]
    );
    assert_eq!(fatfs_read(image, &format!("{FOLDER}/2026-12-01-09-30-00.fit"), 8).unwrap(), b"new");
}

#[test]
fn every_refusal_before_any_write() {
    let base = volume(4096);
    let data = pattern(3000, 1);
    let name = "2026-12-01-09-30-00.fit";
    let mut v = open_ok(base.clone());
    let dir = &target(&mut v);
    let go = |v: &mut Volume<Mem>, dir: &AppendDir, name: &str, len: u32| {
        block_on(v.plan_append(dir, name, len, when(), when(), &mut &data[..])).map(|_| ())
    };
    let long = "n".repeat(MAX_APPEND_NAME + 1);
    for bad in ["", "a/b", "caf\u{e9}.fit", "a:b", "a*", "a\u{1}", long.as_str(), ".", "a.fit."] {
        assert_eq!(go(&mut v, dir, bad, 3000), Err(WriteError::InvalidName), "{bad:?}");
    }
    // FatFs drops a name's trailing dots and spaces, so it would read this as the file there.
    assert_eq!(go(&mut v, dir, "2026-11-30-08-00-00.fit ", 3000), Err(WriteError::InvalidName));
    assert_eq!(go(&mut v, dir, name, 0), Err(WriteError::EmptyFile));
    let clusters = v.geometry().cluster_count();
    assert_eq!(go(&mut v, dir, name, clusters * 4096 + 1), Err(WriteError::TooLarge));
    assert_eq!(go(&mut v, dir, name, u32::MAX), Err(WriteError::TooLarge));
    for clash in ["2026-11-30-08-00-00.fit", "2026-11-30-08-00-00.FIT"] {
        assert_eq!(go(&mut v, dir, clash, 3000), Err(WriteError::NameExists), "{clash}");
    }
    // More free space than any one run: the volume's largest gap is less than all of it.
    let free =
        (2..clusters + 2).filter(|&c| !block_on(v.cluster_allocated(c)).unwrap()).count() as u32;
    assert_eq!(go(&mut v, dir, name, (free + 1) * 4096), Err(WriteError::NoSpace));
    assert_eq!(go(&mut v, dir, name, 3000), Ok(()));
    // Nothing was written by any of them.
    assert_eq!(v.into_device().data, base);

    // VolumeDirty and MediaFailure: still read, never written.
    for (flag, why) in [
        (2u8, WriteError::VolumeDirty),
        (4, WriteError::MediaFailure),
        (6, WriteError::VolumeDirty),
    ] {
        let mut img = Img::new(base.clone());
        img.boot_byte(106, flag);
        let mut v = open_ok(img.data);
        assert!(block_on(v.find_path(FOLDER)).unwrap().is_some());
        let dir = &target(&mut v);
        assert_eq!(go(&mut v, dir, name, 3000), Err(why));
    }

    // A malformed set in the folder refuses the write as it refuses the read.
    let mut img = Img::new(base.clone());
    let f = find(&mut open_ok(base.clone()), FOLDER).first_cluster();
    let at = img.entry_in(f, 0x85).unwrap();
    img.data[at + 40] ^= 1;
    let mut v = open_ok(img.data);
    let dir = &target(&mut v);
    assert_eq!(go(&mut v, dir, name, 3000), Err(WriteError::Refused(Refusal::SetChecksum)));

    // An entry in use after the folder's end, even its last, which the commit could bring into
    // the folder; an unused one there is harmless.
    let last = Img::new(base.clone()).cluster(f) + 4096 - 32;
    for (ty, why) in [(0x85, Err(WriteError::Refused(Refusal::EntryAfterEnd))), (0x05, Ok(()))] {
        let mut img = base.clone();
        img[last] = ty;
        let mut v = open_ok(img);
        let dir = &target(&mut v);
        assert_eq!(go(&mut v, dir, name, 3000), why, "{ty:#x}");
    }
}

#[test]
fn a_non_ascii_name_with_the_same_hash_counts_as_a_clash() {
    // "é" up-cases to "É" in the standard table; FatFs stores the name and its hash.
    let image = stock(16 * MIB, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        fs.write_file(&format!("{FOLDER}/caf\u{e9}.fit"), b"x").unwrap();
        fs.write_file(&format!("{FOLDER}/sz0d00mz"), b"x").unwrap();
    });
    let mut v = open_ok(image);
    let dir = folder(&mut v);
    let e = list(&mut v, dir).unwrap().remove(0);
    assert_eq!(e.name().len(), 8);
    assert_eq!(e.name().len(), 8);
    let hash_of = |n: &str| {
        n.encode_utf16().fold(0u16, |h, c| {
            let c = if (0x61..=0x7A).contains(&c) { c - 0x20 } else { c };
            let [lo, hi] = c.to_le_bytes();
            let h = h.rotate_right(1).wrapping_add(lo.into());
            h.rotate_right(1).wrapping_add(hi.into())
        })
    };
    let stored = hash_of("CAF\u{c9}.FIT");
    // An ASCII name of the same length and hash clashes: the crate cannot compare the names
    // without the whole up-case table, so it takes the safe side.
    assert_eq!(hash_of("m685hyyw"), stored);
    let dir = target(&mut v);
    let r = block_on(v.plan_append(&dir, "m685hyyw", 1, when(), when(), &mut &b"x"[..]));
    assert_eq!(r.map(|_| ()), Err(WriteError::NameExists));
    // The same hash at another length does not, nor another hash at the same length, nor an
    // ASCII name whose hash and length match another ASCII name: those compare as names.
    assert_eq!(hash_of("tfygiqgu"), hash_of("sz0d00mz"));
    for name in ["m685hyyw0", "cafe.fit", "m685hyyx", "tfygiqgu"] {
        let r = block_on(v.plan_append(&dir, name, 1, when(), when(), &mut &b"x"[..]));
        assert!(r.is_ok(), "{name}: {r:?}");
    }
}

#[test]
fn a_plan_is_refused_on_another_volume_or_a_changed_one() {
    let base = volume(4096);
    let data = pattern(5000, 1);
    let mut v = open_ok(base.clone());
    let p = plan(&mut v, "a.fit", &data).unwrap();

    // Another volume: same files, another serial number.
    let mut img = Img::new(base.clone());
    img.boot_u32(100, 0x1234_5678);
    let mut other = open_ok(img.data);
    assert_eq!(block_on(other.append(&p, &mut &data[..], &mut ())), Err(WriteError::WrongVolume));

    // A bit of the run set since the plan.
    let mut img = Img::new(base.clone());
    img.set_bit(p.first_cluster() + 1, true);
    let mut changed = open_ok(img.data.clone());
    assert_eq!(block_on(changed.append(&p, &mut &data[..], &mut ())), Err(WriteError::Changed));
    assert_eq!(changed.into_device().data, img.data);

    // Another bit in the run's bitmap sector changed.
    let mut img = Img::new(base.clone());
    img.set_bit(p.first_cluster() + 100, true);
    let mut changed = open_ok(img.data);
    assert_eq!(block_on(changed.append(&p, &mut &data[..], &mut ())), Err(WriteError::Changed));

    // The slot's sector changed outside the slot, or the slot is now in use.
    for at in [0usize, p.slot().0 as usize * 32] {
        let mut img = base.clone();
        let o = p.directory_sector() as usize * 512 + at;
        img[o] = if img[o] == 0 { 0x85 } else { img[o] ^ 0x80 };
        let mut changed = open_ok(img);
        assert_eq!(
            block_on(changed.append(&p, &mut &data[..], &mut ())),
            Err(WriteError::Changed),
            "{at}"
        );
    }

    // A source whose first sector changed.
    let mut other_data = data.clone();
    other_data[100] ^= 1;
    let mut v = open_ok(base.clone());
    assert_eq!(
        block_on(v.append(&p, &mut &other_data[..], &mut ())),
        Err(WriteError::SourceChanged)
    );
    // A source too short fails with its own error, after the bitmap was written.
    let mut v = open_ok(base.clone());
    let short = &data[..4000];
    assert_eq!(
        block_on(v.append(&p, &mut &short[..], &mut ())),
        Err(WriteError::Source(exfat_append::TooShort))
    );
    // And the plan still works on the volume it was made on.
    let mut v = open_ok(base);
    assert!(block_on(v.append(&p, &mut &data[..], &mut ())).is_ok());
}

/// A device that reads but cannot write: planning needs only that.
struct ReadOnly(Mem);

impl BlockDevice for ReadOnly {
    type Error = MemError;

    fn read(
        &mut self,
        lba: u64,
        s: &mut [u8; 512],
    ) -> impl std::future::Future<Output = Result<(), MemError>> {
        self.0.read(lba, s)
    }
}

#[test]
fn a_dry_run_plans_over_a_device_that_cannot_write() {
    let mut v = block_on(Volume::open_partition(ReadOnly(Mem::new(volume(4096))), 0)).unwrap();
    let dir = target(&mut v);
    let p =
        block_on(v.plan_append(&dir, "dry.fit", 9000, when(), when(), &mut &pattern(9000, 0)[..]))
            .unwrap();
    assert_eq!(p.clusters(), 3);
    assert_eq!(p.name(), "dry.fit");
    assert_eq!(p.len(), 9000);
    assert!(!p.is_empty());
}

#[test]
fn a_read_back_that_differs_stops_before_the_commit() {
    /// Drops one byte of one sector on the way to the medium.
    struct Flaky {
        mem: Mem,
        spoil: u32,
    }
    impl BlockDevice for Flaky {
        type Error = MemError;
        fn read(
            &mut self,
            lba: u64,
            s: &mut [u8; 512],
        ) -> impl std::future::Future<Output = Result<(), MemError>> {
            self.mem.read(lba, s)
        }
    }
    impl exfat_append::BlockDeviceWrite for Flaky {
        async fn write(&mut self, lba: u64, s: &[u8; 512]) -> Result<(), MemError> {
            let mut s = *s;
            if lba == u64::from(self.spoil) {
                s[17] ^= 0x40;
            }
            exfat_append::BlockDeviceWrite::write(&mut self.mem, lba, &s).await
        }
    }
    let base = volume(4096);
    let data = pattern(9000, 2);
    let p = plan(&mut open_ok(base.clone()), "a.fit", &data).unwrap();
    let (run, n) = p.data_sectors();
    let bitmap = p.bitmap_sectors().0;
    for spoil in [bitmap, run, run + 5, run + n - 1, p.directory_sector()] {
        let mut v =
            block_on(Volume::open_partition(Flaky { mem: Mem::new(base.clone()), spoil }, 0))
                .unwrap();
        let r = block_on(v.append(&p, &mut &data[..], &mut ()));
        let lba = if spoil == run + 5 { run } else { spoil };
        let lba = if spoil == run + n - 1 { run + n - 1 } else { lba };
        assert_eq!(r, Err(WriteError::ReadBack { lba }), "{spoil}");
        if spoil != p.directory_sector() {
            let o = p.directory_sector() as usize * 512;
            assert_eq!(&v.into_device().mem.data[o..o + 512], &base[o..o + 512]);
        }
    }
}

#[test]
fn fsck_exfat_finds_nothing_new_after_appends() {
    let base = volume(4096);
    let start = 63;
    let Some((finished, errors_before, _)) = fsck(&base, start, "append-before.img") else {
        eprintln!("fsck.exfat is not installed: not checked");
        return;
    };
    assert!(finished);
    let mut image = base;
    for i in 0..10u8 {
        // Sets of four and of three, so that one pads a sector's end.
        let name = if i % 3 == 0 {
            format!("s{i}.fit")
        } else {
            format!("2026-12-{:02}-09-30-00.fit", i + 1)
        };
        image = append(image, &name, &pattern(1000 + usize::from(i) * 5000, i)).0;
    }
    let (finished, errors_after, text) = fsck(&image, start, "append-after.img").unwrap();
    assert!(finished, "{text}");
    let new: Vec<&String> = errors_after.iter().filter(|e| !errors_before.contains(e)).collect();
    assert!(new.is_empty(), "new errors: {new:?}\n{text}");
    // The only errors before were FatFs's zero last-access dates, one per FatFs file.
    assert!(errors_before.iter().all(|e| e == "ERROR: bad date 1980-00-00."), "{errors_before:?}");
    assert_eq!(errors_after.len(), errors_before.len(), "{text}");
}

#[test]
fn a_folder_is_found_for_appends_only_through_directories_that_are_there() {
    let mut v = open_ok(volume(4096));
    let found = target(&mut v);
    assert_eq!(found.dir(), folder(&mut v));
    // Names compare without case, as exFAT's do.
    assert_eq!(block_on(v.append_dir("WRIST-RS/activity")), Ok(found));
    assert_eq!(block_on(v.append_dir("Apps")).unwrap().dir(), find(&mut v, "Apps").dir().unwrap());
    let go = |v: &mut Volume<Mem>, path: &str| block_on(v.append_dir(path)).map(|_| ());
    assert_eq!(go(&mut v, ""), Err(WriteError::RootDirectory));
    let long = "n".repeat(256);
    for bad in ["/", "/wrist-rs", "wrist-rs/", "wrist-rs//Activity", "a:b", "caf\u{e9}", &long] {
        assert_eq!(go(&mut v, bad), Err(WriteError::InvalidName), "{bad:?}");
    }
    // A bad name anywhere is refused before anything is read: the first name is not there.
    assert_eq!(go(&mut v, "nope/a*"), Err(WriteError::InvalidName));
    for missing in ["nope", "wrist-rs/nope", "nope/Activity", "wrist-rs/Activity/nope"] {
        assert_eq!(go(&mut v, missing), Err(WriteError::NotFound), "{missing}");
    }
    for file in ["settings.json", "settings.json/x", "wrist-rs/Activity/2026-11-30-08-00-00.fit"] {
        assert_eq!(go(&mut v, file), Err(WriteError::NotADirectory), "{file}");
    }
}

#[test]
fn a_folder_on_the_path_with_a_cluster_free_in_the_bitmap_is_refused() {
    // Three folders grown together, one cluster each in turn: the archive's folder and its
    // parent are chains of two clusters. Then the two grown alone, of empty files: runs of
    // two.
    let chained = formatted(16 * MIB, true, 4096, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        fs.mkdir("other").unwrap();
        for i in 0..50 {
            fs.write_file(&format!("{FOLDER}/f{i:02}"), b"x").unwrap();
            fs.write_file(&format!("other/o{i:02}"), b"x").unwrap();
            fs.write_file(&format!("wrist-rs/p{i:02}"), b"x").unwrap();
        }
    });
    let run = formatted(16 * MIB, true, 4096, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        for i in 0..50 {
            fs.write_file(&format!("wrist-rs/p{i:02}"), b"").unwrap();
        }
        fs.mkdir(FOLDER).unwrap();
        for i in 0..50 {
            fs.write_file(&format!("{FOLDER}/f{i:02}"), b"").unwrap();
        }
    });
    for (image, contiguous) in [(chained, false), (run, true)] {
        let mut v = open_ok(image.clone());
        assert!(plan(&mut v, "new.fit", b"data").is_ok());
        let img = Img::new(image);
        for path in ["wrist-rs", FOLDER] {
            let e = find(&mut v, path);
            assert_eq!((e.is_contiguous(), e.data_len()), (contiguous, 8192), "{path}");
            let first = e.first_cluster();
            let second = if contiguous { first + 1 } else { img.fat(first) };
            for c in [first, second] {
                let mut img = Img::new(img.data.clone());
                img.set_bit(c, false);
                let mut v = open_ok(img.data);
                assert_eq!(
                    block_on(v.append_dir(FOLDER)),
                    Err(WriteError::Refused(Refusal::MetadataNotAllocated)),
                    "{path} {contiguous} {c}"
                );
            }
            // The folder's chain ending before its length: the walk that checks its bits,
            // not any listing, is what reads the folder's own chain.
            if path == FOLDER && !contiguous {
                let mut img = Img::new(img.data.clone());
                img.set_fat(first, 0xFFFF_FFFF);
                let mut v = open_ok(img.data);
                assert_eq!(
                    block_on(v.append_dir(FOLDER)),
                    Err(WriteError::Refused(Refusal::ChainTooShort))
                );
            }
        }
    }
}

#[test]
fn a_run_never_lands_on_the_folders_parent_free_in_the_bitmap() {
    // The parent's only cluster is the first free one once its bit is cleared, so a run of
    // one cluster would be it: the file's data would overwrite the parent's entries. The
    // folder's own clusters are allocated, so checking only them let the append go ahead.
    let image = stock(16 * MIB, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        fs.mkdir("other").unwrap();
    });
    let (parent, own) = {
        let mut v = open_ok(image.clone());
        (find(&mut v, "wrist-rs").first_cluster(), find(&mut v, FOLDER).first_cluster())
    };
    let mut img = Img::new(image);
    img.set_bit(parent, false);
    let mut v = open_ok(img.data);
    let first_free = (2..u32::MAX).find(|&c| !block_on(v.cluster_allocated(c)).unwrap()).unwrap();
    assert_eq!(first_free, parent);
    assert!(block_on(v.cluster_allocated(own)).unwrap());
    assert_eq!(
        block_on(v.append_dir(FOLDER)),
        Err(WriteError::Refused(Refusal::MetadataNotAllocated))
    );
    // A folder elsewhere is found, and its run lands on the parent: the crate trusts the
    // bitmap for every cluster but its folder's and those of the folders on its path.
    let other = block_on(v.append_dir("other")).unwrap();
    let data = pattern(3000, 1);
    let p = block_on(v.plan_append(&other, "a.fit", 3000, when(), when(), &mut &data[..]));
    assert_eq!(p.unwrap().first_cluster(), parent);
}

#[test]
fn a_folder_found_by_another_volume_or_an_earlier_open_is_refused() {
    let base = volume(4096);
    let data = pattern(3000, 1);
    let go = |v: &mut Volume<Mem>, dir: &AppendDir| {
        block_on(v.plan_append(dir, "a.fit", 3000, when(), when(), &mut &data[..])).map(|_| ())
    };
    let mut v = open_ok(base.clone());
    let dir = target(&mut v);
    assert_eq!(go(&mut v, &dir), Ok(()));
    // The same volume opened again, from the same device or another copy of it.
    let mut again = open_ok(v.into_device().data);
    assert_eq!(go(&mut again, &dir), Err(WriteError::StaleDirectory));
    let mut copy = open_ok(base.clone());
    assert_eq!(go(&mut copy, &dir), Err(WriteError::StaleDirectory));
    // Another volume, with another serial number.
    let mut img = Img::new(base);
    img.boot_u32(100, 0x1234_5678);
    let mut other = open_ok(img.data);
    assert_eq!(go(&mut other, &dir), Err(WriteError::StaleDirectory));
    // Each takes its own.
    for v in [&mut again, &mut copy, &mut other] {
        let own = target(v);
        assert_ne!(own, dir);
        assert_eq!(go(v, &own), Ok(()));
    }
}

/// A device holding only an image's nonzero sectors, for a volume too big to keep whole.
struct Sparse(std::collections::BTreeMap<u64, [u8; 512]>);

impl BlockDevice for Sparse {
    type Error = Infallible;

    fn read(
        &mut self,
        lba: u64,
        s: &mut [u8; 512],
    ) -> impl std::future::Future<Output = Result<(), Infallible>> {
        *s = self.0.get(&lba).copied().unwrap_or([0; 512]);
        std::future::ready(Ok(()))
    }
}

#[test]
fn a_file_of_the_largest_length_plans_and_one_byte_more_is_too_large() {
    // A volume of 1.1 GiB: room for a file of 1 GiB and more.
    let image = formatted(2_400_000, false, 32 << 20, |fs| fs.mkdir("d").unwrap());
    let sparse = image
        .as_chunks::<512>()
        .0
        .iter()
        .enumerate()
        .filter(|(_, s)| s.iter().any(|&b| b != 0))
        .map(|(i, s)| (i as u64, *s))
        .collect();
    drop(image);
    let mut v = block_on(Volume::open(Sparse(sparse), 0)).unwrap();
    let g = *v.geometry();
    let cluster = g.cluster_size();
    assert!(u64::from(g.cluster_count()) * u64::from(cluster) > u64::from(MAX_APPEND_LEN) + 1);
    let dir = block_on(v.append_dir("d")).unwrap();
    let first = [0x5Au8; 512];
    let mut go =
        |len| block_on(v.plan_append(&dir, "big.fit", len, when(), when(), &mut &first[..]));
    let p = go(MAX_APPEND_LEN).unwrap();
    assert_eq!((p.len(), p.clusters()), (MAX_APPEND_LEN, MAX_APPEND_LEN / cluster));
    assert!(matches!(go(MAX_APPEND_LEN + 1), Err(WriteError::TooLarge)));
}
