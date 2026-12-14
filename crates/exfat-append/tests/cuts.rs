//! A reset at every write of an append, and a torn write at every write: random volumes that
//! FatFs made and filled, a random append, the append cut after each of its writes or torn in
//! the middle of one, then recovery. After each, the volume must open, FatFs must mount it and
//! read every file it held byte for byte, the new file must be there whole or not at all, no
//! sector outside the plan's may differ, and the only clusters left allocated with no entry
//! must be the append's own.
//!
//! Some cuts are followed by another writer, FatFs standing in for stock or a PC, writing
//! files of its own before recovery. Then recovery must write nothing unless it undoes, and
//! only the undo's sectors; FatFs must read every file, the other writer's too; the new file
//! must be there whole exactly when the append committed; and the append must go through again.
//!
//! `EXFAT_CUT_CASES` sets how many random volumes; the ignored test runs more.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::many_single_char_names)]

mod common;

use common::*;
use exfat_append::{Found, Plan, Record, SectorWrite, Timestamp, WriteKind};
use fatfs_oracle::FatFs;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use std::collections::BTreeMap;

const SECTORS: usize = 8 * 1024;
const FOLDER: &str = "wrist-rs/Activity";
const DIRS: [&str; 3] = ["", "Apps/", "wrist-rs/Activity/"];

#[derive(Debug, Clone)]
enum Op {
    /// A file in one of the folders.
    Write { dir: usize, len: usize, seed: u8 },
    /// Deletes the `n`th file written so far, if it is still there.
    Delete(usize),
}

#[derive(Debug, Clone)]
struct Case {
    au: u32,
    ops: Vec<Op>,
    /// The new file: a long name (a set of four) or a short one (three), and its length.
    long_name: bool,
    len: usize,
    seed: u8,
    /// Where torn writes split their sector, in bytes.
    tears: [usize; 2],
    /// Another writer's files, written after every `other_every`th cut before recovery.
    other: Vec<Other>,
    other_every: usize,
}

/// A file another writer makes after a cut: in one of the folders, its bytes never the new
/// file's.
#[derive(Debug, Clone, Copy)]
struct Other {
    dir: usize,
    len: usize,
    seed: u8,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (0..3usize, prop_oneof![0..3000usize, 3000..60_000usize], any::<u8>())
            .prop_map(|(dir, len, seed)| Op::Write { dir, len, seed }),
        1 => (0..40usize).prop_map(Op::Delete),
    ]
}

fn case() -> impl Strategy<Value = Case> {
    (
        prop_oneof![Just(512u32), Just(4096)],
        prop::collection::vec(op(), 0..40),
        any::<bool>(),
        1..9000usize,
        any::<u8>(),
        [1..512usize, 1..512usize],
        prop::collection::vec(
            (0..3usize, prop_oneof![0..3000usize, 3000..30_000usize], any::<u8>())
                .prop_map(|(dir, len, seed)| Other { dir, len, seed }),
            1..4,
        ),
        2..4usize,
    )
        .prop_map(|(au, ops, long_name, len, seed, tears, other, other_every)| Case {
            au,
            ops,
            long_name,
            len,
            seed,
            tears,
            other,
            other_every,
        })
}

/// The volume FatFs makes from the case's operations, and every file it holds.
fn build(case: &Case) -> (Vec<u8>, BTreeMap<String, Vec<u8>>) {
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut written: Vec<String> = Vec::new();
    let image = formatted(SECTORS, true, case.au, |fs| {
        fs.set_label("UNA WATCH").unwrap();
        fs.mkdir("Apps").unwrap();
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        for (i, op) in case.ops.iter().enumerate() {
            match *op {
                Op::Write { dir, len, seed } => {
                    let path = format!("{}w{i:02}-{seed}.bin", DIRS[dir]);
                    let data = pattern(len, seed);
                    if fs.write_file(&path, &data).is_ok() {
                        files.insert(path.clone(), data);
                        written.push(path);
                    } else {
                        // The volume filled: what FatFs left of the file is gone.
                        let _ = fs.unlink(&path);
                    }
                }
                Op::Delete(n) => {
                    if let Some(path) = written.get(n) {
                        if files.remove(path).is_some() {
                            fs.unlink(path).unwrap();
                        }
                    }
                }
            }
        }
    });
    (image, files)
}

fn when() -> Timestamp {
    Timestamp::new(2026, 12, 13, 7, 5, 9).unwrap().with_utc_offset(-300).unwrap()
}

/// The append's writes, as its guard saw them, in order.
fn writes(image: &[u8], p: &Plan, data: &[u8]) -> Vec<(u64, [u8; 512])> {
    let mut v = open_ok(image.to_vec());
    let mut log = Vec::new();
    let mut guard = |w: &SectorWrite<'_>| {
        log.push((w.lba, *w.after));
        true
    };
    block_on(v.append(p, &mut &data[..], &mut guard)).expect("the append succeeds uncut");
    log
}

#[derive(Debug, Clone, Copy)]
enum Cut {
    /// The first `k` writes went out, then the reset.
    After(usize),
    /// The first `k` writes went out, then the `k`th was torn at a byte: the new bytes before
    /// it and the old after, or the old before and the new after.
    Torn { k: usize, at: usize, new_first: bool },
}

fn apply(base: &[u8], log: &[(u64, [u8; 512])], cut: Cut) -> Vec<u8> {
    let mut image = base.to_vec();
    let (done, torn) = match cut {
        Cut::After(k) => (k, None),
        Cut::Torn { k, at, new_first } => (k, Some((at, new_first))),
    };
    for (lba, s) in &log[..done] {
        let o = *lba as usize * 512;
        image[o..o + 512].copy_from_slice(s);
    }
    if let Some((at, new_first)) = torn {
        let (lba, s) = &log[done];
        let o = *lba as usize * 512;
        let r = if new_first { 0..at } else { at..512 };
        image[o + r.start..o + r.end].copy_from_slice(&s[r]);
    }
    image
}

/// `image` after another writer made `other`'s files, and the files it made. It writes in the
/// append's folder only if `in_folder`: after a torn directory write, FatFs may write past what
/// it takes for the folder's end, and lose its own file there.
fn other_writes(
    image: Vec<u8>,
    other: &[Other],
    ours: u8,
    in_folder: bool,
) -> (Vec<u8>, BTreeMap<String, Vec<u8>>) {
    let mut fs = FatFs::with_image(image);
    fs.mount().unwrap();
    let mut made = BTreeMap::new();
    for (i, o) in other.iter().enumerate() {
        if o.dir == 2 && !in_folder {
            continue;
        }
        // Never the new file's bytes: those would prove a run the append's own.
        let seed = if o.seed == ours { o.seed ^ 0x80 } else { o.seed };
        let path = format!("{}o{i}-{seed}.bin", DIRS[o.dir]);
        let data = pattern(o.len, seed);
        if fs.write_file(&path, &data).is_ok() {
            made.insert(path, data);
        } else {
            let _ = fs.unlink(&path);
        }
    }
    fs.unmount().unwrap();
    (fs.image(), made)
}

fn bit(image: &[u8], bitmap_at: usize, cluster: u32) -> bool {
    let b = (cluster - 2) as usize;
    image[bitmap_at + b / 8] & (1 << (b % 8)) != 0
}

/// An append to cut: the volume before it and the files it held, the plan, its record, the
/// file and the plan's writes.
struct Subject<'a> {
    base: &'a [u8],
    files: &'a BTreeMap<String, Vec<u8>>,
    p: &'a Plan,
    record: &'a Record,
    data: &'a [u8],
    log: &'a [(u64, [u8; 512])],
    seed: u8,
}

/// Every check after one cut.
#[allow(clippy::too_many_lines)]
fn check_cut(
    s: &Subject<'_>,
    cut: Cut,
    fsck_errors: Option<&[String]>,
    other: Option<&[Other]>,
) -> Result<(), TestCaseError> {
    let Subject { base, files, p, record, data, log, seed } = *s;
    let cut_image = apply(base, log, cut);
    let torn_directory = matches!(cut, Cut::Torn { k, .. }
        if p.write(k as u64).map(|w| w.1) == Some(WriteKind::Directory));
    let (before, made) = match other {
        Some(o) => other_writes(cut_image.clone(), o, seed, !torn_directory),
        None => (cut_image.clone(), BTreeMap::new()),
    };
    let mut files = files.clone();
    files.extend(made.clone());
    let files = &files;
    // The volume opens under every check the crate makes, before and after recovery.
    let mut v = open(before.clone()).map_err(|e| TestCaseError::fail(format!("{cut:?}: {e:?}")))?;
    let g = *v.geometry();
    let clusters = g.cluster_count();
    let bitmap_at = ((g.start() + u64::from(g.cluster_heap_offset())) * 512
        + u64::from(v.bitmap().0 - 2) * u64::from(g.cluster_size())) as usize;
    let run = p.first_cluster()..p.first_cluster() + p.clusters();
    let set_bits = run.clone().filter(|&c| bit(&cut_image, bitmap_at, c)).count() as u32;
    // Whether the run's first sector holds what the append writes there: it went out whole,
    // or torn where the old bytes were the same.
    let bitmap_writes = p.bitmap_sectors().1 as usize;
    let o = p.data_sectors().0 as usize * 512;
    let first_data = cut_image[o..o + 512] == log[bitmap_writes].1;
    let commit = log.len() - 1;
    let (slot, n) = p.slot();
    let (slot_start, slot_end) = (usize::from(slot) * 32, usize::from(slot + n) * 32);
    // Committed if the commit went out, or was torn where the slot's old and new bytes agree.
    let o = p.directory_sector() as usize * 512;
    let committed = match cut {
        Cut::After(k) => k == log.len(),
        Cut::Torn { k, .. } => {
            k == commit
                && cut_image[o + slot_start..o + slot_end] == log[commit].1[slot_start..slot_end]
        }
    };

    let found = block_on(v.recover(record)).unwrap();
    // Recovery only reads.
    prop_assert!(v.into_device().data == before, "{:?}: recovery wrote", cut);
    let mut v = open_ok(before.clone());
    let mut undone = Vec::new();
    let leaked = match found.clone() {
        Found::Committed(e) => {
            prop_assert!(committed, "{cut:?}: committed");
            prop_assert_eq!(e.first_cluster(), p.first_cluster());
            None
        }
        Found::NotCommitted { leaked } => Some(leaked),
        Found::Undo(u) => {
            undone.extend((0..u.writes()).filter_map(|i| u.write(i)).map(|w| w.0));
            block_on(v.undo(&u, &mut ())).unwrap();
            // Recovery again finds nothing more to do.
            match block_on(v.recover(record)).unwrap() {
                Found::NotCommitted { leaked } => prop_assert_eq!(leaked, u.leaves_leak()),
                other => prop_assert!(false, "{:?}: after the undo, {:?}", cut, other),
            }
            Some(u.leaves_leak())
        }
        other => return Err(TestCaseError::fail(format!("{cut:?}: {other:?}"))),
    };
    if let Some(leaked) = leaked {
        prop_assert!(!committed, "{:?}: {:?}", cut, found);
        // A leak only where recovery cannot prove the clusters its own: bits partly set, all
        // set before the data's first sector went out, or a commit torn so that its entries
        // stay unused but other bytes of them changed, which recovery cannot tell from a set
        // that went out and was moved.
        let all = set_bits == p.clusters();
        let slot_bytes = &cut_image[o + slot_start..o + slot_end];
        let unchanged = slot_bytes == &base[o + slot_start..o + slot_end];
        let in_use = slot_bytes.chunks(32).any(|e| e[0] & 0x80 != 0);
        let proven = all && first_data && (unchanged || in_use);
        if other.is_none() {
            prop_assert_eq!(leaked, set_bits > 0 && !proven, "{:?} {:?}", cut, found);
        }
    }
    let image = v.into_device().data;
    if other.is_some() {
        return check_after_another_writer(s, cut, &before, image, leaked, &undone, files);
    }

    // No sector outside the plan's changed; in the bitmap only the run's bits.
    let (bitmap, nb) = p.bitmap_sectors();
    let (data_lba, nd) = p.data_sectors();
    let pad = p.padding().map(|(lba, _)| lba);
    for (s, (b, a)) in base.chunks(512).zip(image.chunks(512)).enumerate() {
        let s = s as u64;
        let planned = (bitmap..bitmap + nb).contains(&s)
            || (data_lba..data_lba + nd).contains(&s)
            || s == p.directory_sector()
            || Some(s) == pad;
        prop_assert!(b == a || planned, "{:?}: sector {} changed", cut, s);
    }
    for c in 2..2 + clusters {
        let (b, a) = (bit(base, bitmap_at, c), bit(&image, bitmap_at, c));
        if run.contains(&c) {
            prop_assert!(!b);
            let want = match leaked {
                None => Some(true),
                Some(false) => Some(false),
                Some(true) => None,
            };
            if let Some(want) = want {
                prop_assert_eq!(a, want, "{:?}: cluster {}", cut, c);
            }
        } else {
            prop_assert_eq!(a, b, "{:?}: cluster {} outside the run", cut, c);
        }
    }

    // FatFs mounts it and reads every file it held; the new file is whole or absent.
    let mut fs = FatFs::with_image(image.clone());
    prop_assert!(fs.mount().is_ok(), "{:?}: FatFs mounts", cut);
    for (path, want) in files {
        let got = fs.read_file(path, want.len() + 1);
        prop_assert!(got.as_ref() == Ok(want), "{:?}: {}", cut, path);
    }
    let ours = format!("{FOLDER}/{}", p.name());
    match fs.read_file(&ours, data.len() + 1) {
        Ok(got) => prop_assert!(leaked.is_none() && got == data, "{:?}: our file", cut),
        Err(e) => prop_assert!(leaked.is_some() && e.0 == 4, "{:?}: our file: {:?}", cut, e),
    }
    fs.unmount().unwrap();
    drop(fs);

    // exfat-utils' checker finds nothing it did not find before. It does not compare the
    // bitmap with the files, so a leak is not among what it finds.
    if let Some(before) = fsck_errors {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("cut-{}-{n}.img", std::process::id());
        if let Some((finished, errors, text)) = fsck(&image, 63, &name) {
            prop_assert!(finished, "{:?}: {}", cut, text);
            prop_assert_eq!(&errors[..], before, "{:?}: {}", cut, text);
        }
        let _ = std::fs::remove_file(std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name));
    }

    // The crate lists the folder: what was there, and the new file if it committed.
    let mut v = open_ok(image.clone());
    let dir = find(&mut v, FOLDER).dir().unwrap();
    let mut names: Vec<String> = list(&mut v, dir).unwrap().iter().map(ascii).collect();
    names.sort();
    let mut want: Vec<String> = files
        .keys()
        .filter_map(|k| k.strip_prefix("wrist-rs/Activity/").map(str::to_owned))
        .collect();
    if leaked.is_none() {
        want.push(p.name().to_owned());
    }
    want.sort();
    prop_assert_eq!(names, want, "{:?}", cut);

    // And the volume takes the append again.
    if leaked.is_some() {
        let dir = append_dir(&mut v, FOLDER);
        let again = block_on(v.plan_append(
            &dir,
            p.name(),
            data.len() as u64,
            when(),
            when(),
            &mut &data[..],
        ));
        if let Ok(again) = again {
            block_on(v.append(&again, &mut &data[..], &mut ())).unwrap();
            let mut fs = FatFs::with_image(v.into_device().data);
            fs.mount().unwrap();
            prop_assert_eq!(fs.read_file(&ours, data.len() + 1).unwrap(), data);
        }
    }
    Ok(())
}

/// The checks after a cut, another writer's files, and recovery, which left `image`.
fn check_after_another_writer(
    s: &Subject<'_>,
    cut: Cut,
    before: &[u8],
    image: Vec<u8>,
    leaked: Option<bool>,
    undone: &[u64],
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(), TestCaseError> {
    let (p, data) = (s.p, s.data);
    // Recovery wrote only what its undo lists, and in the bitmap only the run's bits.
    for (i, (b, a)) in before.chunks(512).zip(image.chunks(512)).enumerate() {
        prop_assert!(b == a || undone.contains(&(i as u64)), "{:?}: sector {} written", cut, i);
    }
    let v = open_ok(image.clone());
    let g = *v.geometry();
    let bitmap_at = ((g.start() + u64::from(g.cluster_heap_offset())) * 512
        + u64::from(v.bitmap().0 - 2) * u64::from(g.cluster_size())) as usize;
    let run = p.first_cluster()..p.first_cluster() + p.clusters();
    for c in 2..2 + g.cluster_count() {
        let (b, a) = (bit(before, bitmap_at, c), bit(&image, bitmap_at, c));
        if !run.contains(&c) {
            prop_assert_eq!(a, b, "{:?}: cluster {} outside the run", cut, c);
        } else if leaked == Some(false) {
            prop_assert!(!a, "{:?}: cluster {} not freed", cut, c);
        }
    }
    // FatFs reads every file, the other writer's too, and the new file exactly if committed.
    let ours = format!("{FOLDER}/{}", p.name());
    let reads_all = |image: Vec<u8>, ours_there: bool| -> Result<(), TestCaseError> {
        let mut fs = FatFs::with_image(image);
        prop_assert!(fs.mount().is_ok(), "{:?}: FatFs mounts", cut);
        for (path, want) in files {
            let got = fs.read_file(path, want.len() + 1);
            prop_assert!(got.as_ref() == Ok(want), "{:?}: {}: {:?}", cut, path, got.err());
        }
        match fs.read_file(&ours, data.len() + 1) {
            Ok(got) => prop_assert!(ours_there && got == data, "{:?}: our file", cut),
            Err(e) => prop_assert!(!ours_there && e.0 == 4, "{:?}: our file: {:?}", cut, e),
        }
        Ok(())
    };
    reads_all(image.clone(), leaked.is_none())?;
    // The crate lists the folder: what FatFs put there, and the new file if it committed.
    let mut v = open_ok(image);
    let dir = find(&mut v, FOLDER).dir().unwrap();
    let mut names: Vec<String> = list(&mut v, dir).unwrap().iter().map(ascii).collect();
    names.sort();
    let mut want: Vec<String> =
        files.keys().filter_map(|k| k.strip_prefix(DIRS[2]).map(str::to_owned)).collect();
    if leaked.is_none() {
        want.push(p.name().to_owned());
    }
    want.sort();
    prop_assert_eq!(names, want, "{:?}", cut);
    // And the volume takes the append again, if it has room.
    if leaked.is_some() {
        let dir = append_dir(&mut v, FOLDER);
        let len = data.len() as u64;
        let again = block_on(v.plan_append(&dir, p.name(), len, when(), when(), &mut &data[..]));
        if let Ok(again) = again {
            block_on(v.append(&again, &mut &data[..], &mut ())).unwrap();
            reads_all(v.into_device().data, true)?;
        }
    }
    Ok(())
}

fn run_case(case: &Case) -> Result<(), TestCaseError> {
    let (base, files) = build(case);
    let name = if case.long_name {
        "2026-12-13-07-05-09.fit".to_owned()
    } else {
        format!("n{}", case.seed)
    };
    let data = pattern(case.len, case.seed);
    let mut v = open_ok(base.clone());
    let dir = append_dir(&mut v, FOLDER);
    let Ok(p) =
        block_on(v.plan_append(&dir, &name, data.len() as u64, when(), when(), &mut &data[..]))
    else {
        // A full volume or folder: nothing to cut.
        return Ok(());
    };
    let record = Record::from_bytes(&p.record().to_bytes()).unwrap();
    prop_assert_eq!(record, p.record());
    let log = writes(&base, &p, &data);
    prop_assert_eq!(log.len() as u64, p.writes());
    let subject = Subject {
        base: &base,
        files: &files,
        p: &p,
        record: &record,
        data: &data,
        log: &log,
        seed: case.seed,
    };
    let mut n = 0usize;
    let mut check = |cut| {
        check_cut(&subject, cut, None, None)?;
        n += 1;
        if n.is_multiple_of(case.other_every) {
            check_cut(&subject, cut, None, Some(&case.other))?;
        }
        Ok::<_, TestCaseError>(())
    };
    for k in 0..=log.len() {
        check(Cut::After(k))?;
    }
    let (slot, n) = p.slot();
    for k in 0..log.len() {
        let mut ats = case.tears.to_vec();
        if p.write(k as u64).map(|w| w.1) == Some(WriteKind::Directory) {
            // Into, across and past the slot.
            let (s, e) = (usize::from(slot) * 32, usize::from(slot + n) * 32);
            ats.extend(
                [s, s + 1, s + 31, s + 32, s.midpoint(e), e - 1, e]
                    .into_iter()
                    .filter(|&a| (1..512).contains(&a)),
            );
        }
        for at in ats {
            for new_first in [true, false] {
                check(Cut::Torn { k, at, new_first })?;
            }
        }
    }
    Ok(())
}

fn cases(default: u32) -> u32 {
    std::env::var("EXFAT_CUT_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

#[test]
fn a_reset_or_a_torn_write_at_every_write_leaves_a_volume_recovery_makes_whole() {
    let mut runner =
        TestRunner::new(Config { cases: cases(6), failure_persistence: None, ..Config::default() });
    runner.run(&case(), |c| run_case(&c)).unwrap();
}

#[test]
#[ignore = "a longer run: cargo test -p exfat-append --test cuts -- --ignored"]
fn many_more_volumes() {
    let mut runner = TestRunner::new(Config {
        cases: cases(200),
        failure_persistence: None,
        ..Config::default()
    });
    runner.run(&case(), |c| run_case(&c)).unwrap();
}

/// Cuts and tears an append at every write, at bytes all through each sector.
fn cut_everywhere(base: &[u8], files: &BTreeMap<String, Vec<u8>>, p: &Plan, data: &[u8]) {
    let record = p.record();
    let log = writes(base, p, data);
    let subject = Subject { base, files, p, record: &record, data, log: &log, seed: 0 };
    let before = fsck(base, 63, &format!("cut-base-{}-{}.img", std::process::id(), p.name()));
    let errors = before.map(|(finished, errors, text)| {
        assert!(finished, "{text}");
        errors
    });
    for k in 0..=log.len() {
        check_cut(&subject, Cut::After(k), errors.as_deref(), None).unwrap();
    }
    for k in 0..log.len() {
        // The checker looks at the volume after each torn directory write too.
        let directory = p.write(k as u64).map(|w| w.1) == Some(WriteKind::Directory);
        let errors = errors.as_deref().filter(|_| directory);
        for at in [1, 32, 255, 256, 481, 511] {
            for new_first in [true, false] {
                let cut = Cut::Torn { k, at, new_first };
                check_cut(&subject, cut, errors, None).unwrap();
            }
        }
    }
}

#[test]
fn a_cut_at_every_write_of_an_append_across_two_bitmap_sectors() {
    // 512-byte clusters, and a file that leaves the first free cluster just before the
    // boundary between the bitmap's first two sectors.
    let probe = formatted(SECTORS, true, 512, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
    });
    let first_free = {
        let mut v = open_ok(probe);
        (2..u32::MAX).find(|&c| !block_on(v.cluster_allocated(c)).unwrap()).unwrap()
    };
    let mut files = BTreeMap::new();
    let base = formatted(SECTORS, true, 512, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        let filler = pattern((4096 - 3 - first_free as usize) * 512, 1);
        fs.write_file("filler", &filler).unwrap();
        files.insert("filler".to_owned(), filler);
    });
    let data = pattern(6 * 512 + 7, 9);
    let mut v = open_ok(base.clone());
    let dir = append_dir(&mut v, FOLDER);
    let p =
        block_on(v.plan_append(&dir, "g.fit", data.len() as u64, when(), when(), &mut &data[..]))
            .unwrap();
    assert_eq!(p.bitmap_sectors().1, 2);
    cut_everywhere(&base, &files, &p, &data);
}

#[test]
fn a_cut_at_every_write_of_an_append_that_pads() {
    // Five sets of three leave one entry in the folder's first sector.
    let mut files = BTreeMap::new();
    let base = formatted(SECTORS, true, 4096, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        for i in 0..5u8 {
            let path = format!("{FOLDER}/f{i}");
            fs.write_file(&path, &[i]).unwrap();
            files.insert(path, vec![i]);
        }
    });
    let data = pattern(5000, 3);
    let mut v = open_ok(base.clone());
    let dir = append_dir(&mut v, FOLDER);
    let p = block_on(v.plan_append(&dir, "g", data.len() as u64, when(), when(), &mut &data[..]))
        .unwrap();
    assert_eq!(p.padding().map(|p| p.1), Some(15));
    cut_everywhere(&base, &files, &p, &data);
}

#[test]
fn recovery_of_a_record_for_another_volume_finds_nothing() {
    let (base, _) = build(&Case {
        au: 4096,
        ops: vec![],
        long_name: true,
        len: 100,
        seed: 1,
        tears: [1, 2],
        other: vec![],
        other_every: 1,
    });
    let data = pattern(100, 1);
    let mut v = open_ok(base.clone());
    let dir = append_dir(&mut v, FOLDER);
    let p = block_on(v.plan_append(&dir, "a", 100, when(), when(), &mut &data[..])).unwrap();
    let mut img = Img::new(base);
    img.boot_u32(100, 0xDEAD_BEEF);
    let mut other = open_ok(img.data);
    assert!(matches!(block_on(other.recover(&p.record())), Ok(Found::OtherVolume)));
}
