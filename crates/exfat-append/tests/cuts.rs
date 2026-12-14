//! A reset at every write of an append, and a torn write at every write: random volumes that
//! FatFs made and filled, a random append, the append cut after each of its writes or torn in
//! the middle of one, then recovery. After each, the volume must open, FatFs must mount it and
//! read every file it held byte for byte, the new file must be there whole or not at all, no
//! sector outside the plan's may differ, and the only clusters left allocated with no entry
//! must be the append's own.
//!
//! The append runs once, its writes logged. Each cut is a fork of that one run: a copy-on-write
//! image, the volume before the append shared, the writes before the cut applied one at a time
//! as the cuts move on, and the torn write over them; recovery then runs on the fork. So the
//! cuts of an append take time linear in its writes, and every check after a cut looks only at
//! the sectors written, but for FatFs, which mounts a whole image.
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
use exfat_append::{
    BlockDevice, BlockDeviceWrite, Found, Plan, Record, SectorWrite, Timestamp, Volume, WriteKind,
    SECTOR_SIZE,
};
use fatfs_oracle::FatFs;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use std::collections::BTreeMap;
use std::rc::Rc;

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

type Sector = [u8; SECTOR_SIZE];

/// A copy-on-write image: the volume before the append, shared by every fork, and the sectors
/// written over it since.
#[derive(Clone)]
struct Cow {
    base: Rc<Vec<u8>>,
    over: BTreeMap<u32, Sector>,
}

impl Cow {
    fn new(base: Rc<Vec<u8>>) -> Self {
        Cow { base, over: BTreeMap::new() }
    }

    fn base(&self, lba: u32) -> &[u8] {
        let o = lba as usize * SECTOR_SIZE;
        &self.base[o..o + SECTOR_SIZE]
    }

    fn sector(&self, lba: u32) -> &[u8] {
        self.over.get(&lba).map_or_else(|| self.base(lba), |s| &s[..])
    }

    fn put(&mut self, lba: u32, s: &Sector) {
        self.over.insert(lba, *s);
    }

    /// The whole image, for FatFs and the checker.
    fn image(&self) -> Vec<u8> {
        let mut image = self.base.to_vec();
        for (&lba, s) in &self.over {
            let o = lba as usize * SECTOR_SIZE;
            image[o..o + SECTOR_SIZE].copy_from_slice(s);
        }
        image
    }
}

impl BlockDevice for Cow {
    type Error = ();

    #[allow(clippy::unused_async_trait_impl, reason = "in memory")]
    async fn read(&mut self, lba: u64, sector: &mut Sector) -> Result<(), ()> {
        sector.copy_from_slice(self.sector(lba.try_into().unwrap()));
        Ok(())
    }
}

impl BlockDeviceWrite for Cow {
    #[allow(clippy::unused_async_trait_impl, reason = "in memory")]
    async fn write(&mut self, lba: u64, sector: &Sector) -> Result<(), ()> {
        self.put(lba.try_into().unwrap(), sector);
        Ok(())
    }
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

fn open_cow(dev: Cow) -> Volume<Cow> {
    block_on(Volume::open_partition(dev, 0)).expect("the volume opens")
}

/// The append's writes, as its guard saw them, in order: its one run.
fn writes(base: &Rc<Vec<u8>>, p: &Plan, data: &[u8]) -> Vec<(u32, Sector)> {
    let mut v = open_cow(Cow::new(base.clone()));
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

/// The forks of one run: `done` holds the writes before the cut, applied as the cuts move on.
struct Forks<'a> {
    log: &'a [(u32, Sector)],
    done: Cow,
    k: usize,
}

impl<'a> Forks<'a> {
    fn new(base: &Rc<Vec<u8>>, log: &'a [(u32, Sector)]) -> Self {
        Forks { log, done: Cow::new(base.clone()), k: 0 }
    }

    /// The image the cut leaves: the first `k` writes, and the torn one.
    fn cut(&mut self, cut: Cut) -> Cow {
        let (k, torn) = match cut {
            Cut::After(k) => (k, None),
            Cut::Torn { k, at, new_first } => (k, Some((at, new_first))),
        };
        assert!(k >= self.k, "cuts move forward");
        for (lba, s) in &self.log[self.k..k] {
            self.done.put(*lba, s);
        }
        self.k = k;
        let mut fork = self.done.clone();
        if let Some((at, new_first)) = torn {
            let (lba, new) = &self.log[k];
            let mut s: Sector = fork.sector(*lba).try_into().unwrap();
            let r = if new_first { 0..at } else { at..SECTOR_SIZE };
            s[r.clone()].copy_from_slice(&new[r]);
            fork.put(*lba, &s);
        }
        fork
    }
}

fn bit(s: &[u8], bit: u32) -> bool {
    s[(bit / 8) as usize % SECTOR_SIZE] & (1 << (bit % 8)) != 0
}

/// Whether `cluster`'s bit is set in the image.
fn allocated(dev: &Cow, bitmap_lba: u32, cluster: u32) -> bool {
    let b = cluster - 2;
    bit(dev.sector(bitmap_lba + b / 4096), b)
}

/// An append to cut: the files the volume held before it, the plan, its record, the file and
/// the plan's writes.
struct Subject<'a> {
    files: &'a BTreeMap<String, Vec<u8>>,
    p: &'a Plan,
    record: &'a Record,
    data: &'a [u8],
    log: &'a [(u32, Sector)],
    seed: u8,
}

/// Every check after one cut, which left `cut_image`.
#[allow(clippy::too_many_lines)]
fn check_cut(
    s: &Subject<'_>,
    cut_image: &Cow,
    cut: Cut,
    fsck_errors: Option<&[String]>,
    other: Option<&[Other]>,
) -> Result<(), TestCaseError> {
    let Subject { files, p, record, data, log, seed } = *s;
    let torn_directory = matches!(cut, Cut::Torn { k, .. }
        if p.write(k as u32).map(|w| w.1) == Some(WriteKind::Directory));
    let (before, made) = match other {
        Some(o) => {
            let (image, made) = other_writes(cut_image.image(), o, seed, !torn_directory);
            (Cow::new(Rc::new(image)), made)
        }
        None => (cut_image.clone(), BTreeMap::new()),
    };
    let mut files = files.clone();
    files.extend(made);
    let files = &files;
    // The volume opens under every check the crate makes, before and after recovery.
    let mut v = block_on(Volume::open_partition(before.clone(), 0))
        .map_err(|e| TestCaseError::fail(format!("{cut:?}: {e:?}")))?;
    let g = *v.geometry();
    let bitmap_lba =
        g.start() + g.cluster_heap_offset() + (v.bitmap().0 - 2) * (g.cluster_size() / 512);
    let run = p.first_cluster()..p.first_cluster() + p.clusters();
    let set_bits = run.clone().filter(|&c| allocated(cut_image, bitmap_lba, c)).count() as u32;
    // Whether the run's first sector holds what the append writes there: it went out whole,
    // or torn where the old bytes were the same.
    let bitmap_writes = p.bitmap_sectors().1 as usize;
    let first_data = cut_image.sector(p.data_sectors().0) == log[bitmap_writes].1;
    let commit = log.len() - 1;
    let (slot, n) = p.slot();
    let slot_bytes = usize::from(slot) * 32..usize::from(slot + n) * 32;
    let slot_now = &cut_image.sector(p.directory_sector())[slot_bytes.clone()];
    // Committed if the commit went out, or was torn where the slot's old and new bytes agree.
    let committed = match cut {
        Cut::After(k) => k == log.len(),
        Cut::Torn { k, .. } => k == commit && *slot_now == log[commit].1[slot_bytes.clone()],
    };

    let found = block_on(v.recover(record)).unwrap();
    // Recovery only reads.
    prop_assert!(v.into_device().over == before.over, "{:?}: recovery wrote", cut);
    let mut v = open_cow(before.clone());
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
        let unchanged = *slot_now == cut_image.base(p.directory_sector())[slot_bytes];
        let in_use = slot_now.chunks(32).any(|e| e[0] & 0x80 != 0);
        let proven = all && first_data && (unchanged || in_use);
        if other.is_none() {
            prop_assert_eq!(leaked, set_bits > 0 && !proven, "{:?} {:?}", cut, found);
        }
    }
    let dev = v.into_device();
    if other.is_some() {
        return check_after_another_writer(s, cut, &dev, leaked, &undone, files);
    }

    // No sector outside the plan's changed, and in the bitmap only the run's bits: only a
    // written sector can differ.
    let (bitmap, nb) = p.bitmap_sectors();
    let (data_lba, nd) = p.data_sectors();
    let pad = p.padding().map(|(lba, _)| lba);
    for (&lba, after) in &dev.over {
        let planned = (bitmap..bitmap + nb).contains(&lba)
            || (data_lba..data_lba + nd).contains(&lba)
            || lba == p.directory_sector()
            || Some(lba) == pad;
        prop_assert!(dev.base(lba) == after || planned, "{:?}: sector {} changed", cut, lba);
        if !(bitmap..bitmap + nb).contains(&lba) {
            continue;
        }
        for b in 0..4096 {
            let c = (lba - bitmap_lba) * 4096 + b + 2;
            if c >= 2 + g.cluster_count() {
                break;
            }
            let (was, is) = (bit(dev.base(lba), b), bit(after, b));
            if run.contains(&c) {
                prop_assert!(!was);
                let want = match leaked {
                    None => Some(true),
                    Some(false) => Some(false),
                    Some(true) => None,
                };
                if let Some(want) = want {
                    prop_assert_eq!(is, want, "{:?}: cluster {}", cut, c);
                }
            } else {
                prop_assert_eq!(is, was, "{:?}: cluster {} outside the run", cut, c);
            }
        }
    }

    // FatFs mounts it and reads every file it held; the new file is whole or absent.
    let image = dev.image();
    let mut fs = FatFs::with_image(image);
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
        if let Some((finished, errors, text)) = fsck(&dev.image(), 63, &name) {
            prop_assert!(finished, "{:?}: {}", cut, text);
            prop_assert_eq!(&errors[..], before, "{:?}: {}", cut, text);
        }
        let _ = std::fs::remove_file(std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name));
    }

    // The crate lists the folder: what was there, and the new file if it committed.
    let mut v = open_cow(dev);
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
            data.len() as u32,
            when(),
            when(),
            &mut &data[..],
        ));
        if let Ok(again) = again {
            block_on(v.append(&again, &mut &data[..], &mut ())).unwrap();
            let mut fs = FatFs::with_image(v.into_device().image());
            fs.mount().unwrap();
            prop_assert_eq!(fs.read_file(&ours, data.len() + 1).unwrap(), data);
        }
    }
    Ok(())
}

/// The checks after a cut, another writer's files, and recovery, which left `dev`: its base
/// the volume after the other writer, its sectors the undo's.
fn check_after_another_writer(
    s: &Subject<'_>,
    cut: Cut,
    dev: &Cow,
    leaked: Option<bool>,
    undone: &[u32],
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(), TestCaseError> {
    let (p, data) = (s.p, s.data);
    // Recovery wrote only what its undo lists, and in the bitmap only the run's bits.
    let mut v = open_cow(dev.clone());
    let g = *v.geometry();
    let bitmap_lba =
        g.start() + g.cluster_heap_offset() + (v.bitmap().0 - 2) * (g.cluster_size() / 512);
    let run = p.first_cluster()..p.first_cluster() + p.clusters();
    for (&lba, after) in &dev.over {
        prop_assert!(dev.base(lba) == after || undone.contains(&lba), "{:?}: {} written", cut, lba);
        let Some(i) = lba.checked_sub(bitmap_lba) else { continue };
        for b in 0..4096 {
            let c = i * 4096 + b + 2;
            if c < 2 + g.cluster_count() && !run.contains(&c) {
                prop_assert_eq!(bit(after, b), bit(dev.base(lba), b), "{:?}: cluster {}", cut, c);
            }
        }
    }
    if leaked == Some(false) {
        for c in run {
            prop_assert!(!allocated(dev, bitmap_lba, c), "{:?}: cluster {} not freed", cut, c);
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
    reads_all(dev.image(), leaked.is_none())?;
    // The crate lists the folder: what FatFs put there, and the new file if it committed.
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
        let len = data.len() as u32;
        let again = block_on(v.plan_append(&dir, p.name(), len, when(), when(), &mut &data[..]));
        if let Ok(again) = again {
            block_on(v.append(&again, &mut &data[..], &mut ())).unwrap();
            reads_all(v.into_device().image(), true)?;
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
        block_on(v.plan_append(&dir, &name, data.len() as u32, when(), when(), &mut &data[..]))
    else {
        // A full volume or folder: nothing to cut.
        return Ok(());
    };
    let record = Record::from_bytes(&p.record().to_bytes()).unwrap();
    prop_assert_eq!(record, p.record());
    let base = Rc::new(base);
    let log = writes(&base, &p, &data);
    prop_assert_eq!(log.len() as u32, p.writes());
    let subject =
        Subject { files: &files, p: &p, record: &record, data: &data, log: &log, seed: case.seed };
    let (slot, n) = p.slot();
    let mut forks = Forks::new(&base, &log);
    let mut cuts = 0usize;
    let mut check = |fork: &Cow, cut| {
        check_cut(&subject, fork, cut, None, None)?;
        cuts += 1;
        if cuts.is_multiple_of(case.other_every) {
            check_cut(&subject, fork, cut, None, Some(&case.other))?;
        }
        Ok::<_, TestCaseError>(())
    };
    for k in 0..=log.len() {
        check(&forks.cut(Cut::After(k)), Cut::After(k))?;
        if k == log.len() {
            break;
        }
        let mut ats = case.tears.to_vec();
        if p.write(k as u32).map(|w| w.1) == Some(WriteKind::Directory) {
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
                let cut = Cut::Torn { k, at, new_first };
                check(&forks.cut(cut), cut)?;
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
    let mut runner = TestRunner::new(Config {
        cases: cases(32),
        failure_persistence: None,
        ..Config::default()
    });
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
    let base_rc = Rc::new(base.to_vec());
    let log = writes(&base_rc, p, data);
    let subject = Subject { files, p, record: &record, data, log: &log, seed: 0 };
    let before = fsck(base, 63, &format!("cut-base-{}-{}.img", std::process::id(), p.name()));
    let errors = before.map(|(finished, errors, text)| {
        assert!(finished, "{text}");
        errors
    });
    let mut forks = Forks::new(&base_rc, &log);
    for k in 0..=log.len() {
        let cut = Cut::After(k);
        check_cut(&subject, &forks.cut(cut), cut, errors.as_deref(), None).unwrap();
        if k == log.len() {
            break;
        }
        // The checker looks at the volume after each torn directory write too.
        let directory = p.write(k as u32).map(|w| w.1) == Some(WriteKind::Directory);
        let errors = errors.as_deref().filter(|_| directory);
        for at in [1, 32, 255, 256, 481, 511] {
            for new_first in [true, false] {
                let cut = Cut::Torn { k, at, new_first };
                check_cut(&subject, &forks.cut(cut), cut, errors, None).unwrap();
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
        block_on(v.plan_append(&dir, "g.fit", data.len() as u32, when(), when(), &mut &data[..]))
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
    let p = block_on(v.plan_append(&dir, "g", data.len() as u32, when(), when(), &mut &data[..]))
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
