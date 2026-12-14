//! Recovery's other answers: what it cannot explain it leaves alone, what it cannot prove its
//! own it leaks, and its records and undos are refused on any other volume or state.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::many_single_char_names)]

mod common;

use common::*;
use exfat_append::{
    BlockDevice, BlockDeviceWrite, Damage, Found, Plan, Record, SectorWrite, Timestamp, Violation,
    Volume, WriteError, WriteKind, RECORD_LEN,
};
use fatfs_oracle::FatFs;

const MIB: usize = 2048;
const FOLDER: &str = "wrist-rs/Activity";

fn when() -> Timestamp {
    Timestamp::new(2026, 12, 13, 8, 0, 0).unwrap()
}

struct Fixture {
    base: Vec<u8>,
    plan: Plan,
    data: Vec<u8>,
    writes: Vec<(u64, [u8; 512])>,
}

fn fixture() -> Fixture {
    fixture_on(stock(16 * MIB, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        fs.write_file("keep.bin", &pattern(20_000, 1)).unwrap();
        fs.write_file(&format!("{FOLDER}/old.fit"), &pattern(3000, 2)).unwrap();
    }))
}

/// An append of `new.fit` to the folder of `base`, its writes kept.
fn fixture_on(base: Vec<u8>) -> Fixture {
    let data = pattern(9000, 3);
    let mut v = open_ok(base.clone());
    let dir = append_dir(&mut v, FOLDER);
    let plan =
        block_on(v.plan_append(&dir, "new.fit", 9000, when(), when(), &mut &data[..])).unwrap();
    let mut writes = Vec::new();
    let mut guard = |w: &SectorWrite<'_>| {
        writes.push((w.lba, *w.after));
        true
    };
    block_on(v.append(&plan, &mut &data[..], &mut guard)).unwrap();
    Fixture { base, plan, data, writes }
}

impl Fixture {
    fn base_geometry(&self) -> exfat_append::Geometry {
        *open_ok(self.base.clone()).geometry()
    }

    /// The base with the first `k` writes applied.
    fn after(&self, k: usize) -> Vec<u8> {
        let mut image = self.base.clone();
        for (lba, s) in &self.writes[..k] {
            let o = *lba as usize * 512;
            image[o..o + 512].copy_from_slice(s);
        }
        image
    }

    fn found(&self, image: Vec<u8>) -> Found {
        block_on(open_ok(image).recover(&self.plan.record())).unwrap()
    }
}

#[test]
fn a_record_round_trips_as_bytes_and_bad_bytes_are_not_one() {
    let f = fixture();
    let r = f.plan.record();
    let b = r.to_bytes();
    assert_eq!(b.len(), RECORD_LEN);
    assert_eq!(Record::from_bytes(&b), Some(r));
    assert_eq!((r.first_cluster(), r.clusters()), (f.plan.first_cluster(), 3));
    assert_eq!(&b[0..4], &f.base_geometry().serial().to_le_bytes());
    assert_eq!(&b[4..8], &f.base_geometry().boot_checksum().to_le_bytes());
    let mut bad = b;
    bad[39] = 2;
    assert_eq!(Record::from_bytes(&bad), None);
    let mut bad = b;
    bad[38] = 2;
    assert_eq!(Record::from_bytes(&bad), None);
}

#[test]
fn a_record_that_names_no_place_in_the_volume_is_refused() {
    let f = fixture();
    let b = f.plan.record().to_bytes();
    let spoil: [(usize, &[u8]); 6] = [
        (12, &0u32.to_le_bytes()),          // no clusters
        (8, &1u32.to_le_bytes()),           // cluster 1 is not in the heap
        (8, &0xFFFF_FF00u32.to_le_bytes()), // past the heap
        (24, &5u64.to_le_bytes()),          // a sector before the heap
        (37, &[2]),                         // a set of two entries
        (36, &[14]),                        // a slot of four from entry 14
    ];
    for (at, bytes) in spoil {
        let mut bad = b;
        bad[at..at + bytes.len()].copy_from_slice(bytes);
        let r = Record::from_bytes(&bad).unwrap();
        assert_eq!(
            block_on(open_ok(f.base.clone()).recover(&r)).map(|_| ()),
            Err(WriteError::InvalidRecord),
            "{at}"
        );
    }
}

#[test]
fn a_bitmap_sector_changed_outside_the_run_is_damage_and_nothing_is_written() {
    let f = fixture();
    // The bitmap went out, then a torn write of it garbled another file's bit.
    let mut image = f.after(1);
    let (bitmap, _) = f.plan.bitmap_sectors();
    image[bitmap as usize * 512 + 300] ^= 0x10;
    let mut v = open_ok(image.clone());
    assert!(matches!(
        block_on(v.recover(&f.plan.record())).unwrap(),
        Found::Damaged(Damage::Bitmap)
    ));
    assert_eq!(v.into_device().data, image);
}

#[test]
fn a_directory_sector_changed_outside_the_slot_is_damage() {
    let f = fixture();
    let mut image = f.after(f.writes.len() - 1);
    let dir = f.plan.directory_sector() as usize * 512;
    // The old file's name, in the same sector, garbled.
    image[dir + 70] ^= 0x20;
    assert!(matches!(f.found(image.clone()), Found::Damaged(Damage::Directory)));
    // FatFs still mounts the volume and reads the files outside the folder.
    let mut fs = FatFs::with_image(image);
    fs.mount().unwrap();
    assert_eq!(fs.read_file("keep.bin", 30_000).unwrap(), pattern(20_000, 1));
}

#[test]
fn a_committed_set_whose_run_is_not_allocated_is_damage() {
    let f = fixture();
    let mut img = Img::new(f.after(f.writes.len()));
    img.set_bit(f.plan.first_cluster() + 2, false);
    assert!(matches!(f.found(img.data), Found::Damaged(Damage::Unallocated)));
}

#[test]
fn a_committed_append_is_found_and_needs_nothing() {
    let f = fixture();
    let image = f.after(f.writes.len());
    let mut v = open_ok(image.clone());
    let Found::Committed(e) = block_on(v.recover(&f.plan.record())).unwrap() else { panic!() };
    assert_eq!(read_all(&mut v, &e, 4096).unwrap(), f.data);
    assert_eq!(v.into_device().data, image);
}

#[test]
fn a_run_whose_first_sector_is_not_the_appends_is_leaked_not_freed() {
    let f = fixture();
    // Everything but the commit went out; then something else wrote the run's first sector,
    // as a PC's checker freeing the clusters and another writer taking them would.
    let mut image = f.after(f.writes.len() - 1);
    let (run, _) = f.plan.data_sectors();
    image[run as usize * 512 + 3] ^= 0xFF;
    let mut v = open_ok(image.clone());
    assert!(matches!(
        block_on(v.recover(&f.plan.record())).unwrap(),
        Found::NotCommitted { leaked: true }
    ));
    assert_eq!(v.into_device().data, image, "nothing written");
    // Only the bitmap out: the run's first sector holds what the free cluster held.
    assert!(matches!(f.found(f.after(1)), Found::NotCommitted { leaked: true }));
    // Nothing out: nothing to do.
    assert!(matches!(f.found(f.after(0)), Found::NotCommitted { leaked: false }));
}

#[test]
fn a_slot_another_writer_filled_is_left_alone() {
    let f = fixture();
    // Everything but the commit went out; then a PC wrote a file whose set took the slot.
    let image = f.after(f.writes.len() - 1);
    let mut fs = FatFs::with_image(image);
    fs.mount().unwrap();
    fs.write_file(&format!("{FOLDER}/pc.txt"), b"pc").unwrap();
    fs.unmount().unwrap();
    let image = fs.image();
    drop(fs);
    let mut v = open_ok(image.clone());
    let found = block_on(v.recover(&f.plan.record())).unwrap();
    // The PC's allocation left the run's bitmap sector changed outside the run, so recovery
    // cannot tell what happened and writes nothing.
    assert!(matches!(found, Found::Damaged(Damage::Bitmap)), "{found:?}");
    assert_eq!(v.into_device().data, image);
}

#[test]
fn an_undo_is_refused_on_another_volume_a_changed_one_or_a_dirty_one() {
    let f = fixture();
    let image = f.after(f.writes.len() - 1);
    let Found::Undo(undo) = f.found(image.clone()) else { panic!("an undo") };
    assert_eq!(undo.releases(), Some((f.plan.first_cluster(), 3)));
    assert!(!undo.repairs_slot());

    let mut img = Img::new(image.clone());
    img.boot_u32(100, 0x0BAD_F00D);
    assert_eq!(block_on(open_ok(img.data).undo(&undo, &mut ())), Err(WriteError::WrongVolume));
    // The same serial number, another boot checksum: a byte of the boot code.
    let mut img = Img::new(image.clone());
    img.boot_byte(200, 0x5A);
    assert_eq!(
        block_on(open_ok(img.data.clone()).undo(&undo, &mut ())),
        Err(WriteError::WrongVolume)
    );
    assert!(matches!(f.found(img.data), Found::OtherVolume));

    let mut img = Img::new(image.clone());
    img.boot_byte(106, 2);
    assert_eq!(block_on(open_ok(img.data).undo(&undo, &mut ())), Err(WriteError::VolumeDirty));
    let mut img = Img::new(image.clone());
    img.boot_byte(106, 4);
    assert_eq!(block_on(open_ok(img.data).undo(&undo, &mut ())), Err(WriteError::MediaFailure));

    let mut img = Img::new(image.clone());
    img.set_bit(f.plan.first_cluster(), false);
    let mut v = open_ok(img.data.clone());
    assert_eq!(block_on(v.undo(&undo, &mut ())), Err(WriteError::Changed));
    assert_eq!(v.into_device().data, img.data);

    // A guard that refuses stops it before the write.
    let mut v = open_ok(image.clone());
    let (lba, _) = undo.write(0).unwrap();
    assert_eq!(
        block_on(v.undo(&undo, &mut |_: &SectorWrite<'_>| false)),
        Err(WriteError::Guard { index: 0, lba })
    );
    assert_eq!(v.into_device().data, image);

    // And it goes through on the volume it was found on: the bitmap as it was.
    let mut v = open_ok(image);
    block_on(v.undo(&undo, &mut ())).unwrap();
    let after = v.into_device().data;
    let (bitmap, n) = f.plan.bitmap_sectors();
    let r = bitmap as usize * 512..(bitmap + n) as usize * 512;
    assert_eq!(&after[r.clone()], &f.base[r]);
}

#[test]
fn a_record_survives_as_bytes_through_a_reset() {
    let f = fixture();
    let bytes = f.plan.record().to_bytes();
    // Only the record's bytes, not the plan, after the reset.
    let r = Record::from_bytes(&bytes).unwrap();
    let Found::Undo(u) = block_on(open_ok(f.after(4)).recover(&r)).unwrap() else { panic!() };
    assert_eq!(u.releases(), Some((r.first_cluster(), r.clusters())));
}

/// A device whose writes do not read back.
struct Flaky(Mem);
impl BlockDevice for Flaky {
    type Error = MemError;
    fn read(
        &mut self,
        lba: u64,
        s: &mut [u8; 512],
    ) -> impl std::future::Future<Output = Result<(), MemError>> {
        self.0.read(lba, s)
    }
}
impl BlockDeviceWrite for Flaky {
    async fn write(&mut self, lba: u64, s: &[u8; 512]) -> Result<(), MemError> {
        let mut s = *s;
        s[511] ^= 1;
        self.0.write(lba, &s).await
    }
}

#[test]
fn a_torn_commit_over_a_run_it_cannot_prove_is_repaired_and_leaked() {
    let f = fixture();
    let mut image = f.after(f.writes.len() - 1);
    // The commit torn after the file entry and part of the stream entry.
    let (lba, commit) = f.writes.last().unwrap();
    let at = usize::from(f.plan.slot().0) * 32 + 40;
    image[*lba as usize * 512..][..at].copy_from_slice(&commit[..at]);
    // And the run's first sector is not what the append wrote there.
    let (run, _) = f.plan.data_sectors();
    image[run as usize * 512] ^= 0xFF;
    let Found::Undo(undo) = f.found(image.clone()) else { panic!("an undo") };
    assert!(undo.repairs_slot());
    assert_eq!(undo.releases(), None);
    assert!(undo.leaves_leak());
    assert_eq!(undo.writes(), 1);

    // A write that does not read back stops the undo with an error.
    let mut v = block_on(Volume::open_partition(Flaky(Mem::new(image.clone())), 0)).unwrap();
    assert_eq!(block_on(v.undo(&undo, &mut ())), Err(WriteError::ReadBack { lba: *lba }));

    // On a sound device the slot is free again and the run stays allocated.
    let mut v = open_ok(image);
    block_on(v.undo(&undo, &mut ())).unwrap();
    let image = v.into_device().data;
    assert!(matches!(f.found(image.clone()), Found::NotCommitted { leaked: true }));
    let mut fs = FatFs::with_image(image);
    fs.mount().unwrap();
    assert_eq!(fs.read_file(&format!("{FOLDER}/old.fit"), 1 << 20).unwrap(), pattern(3000, 2));
}

#[test]
fn an_undo_leaves_a_slot_that_holds_a_whole_set_since_recovery() {
    let f = fixture();
    let mut image = f.after(f.writes.len() - 1);
    let (lba, commit) = f.writes.last().unwrap();
    let o = *lba as usize * 512;
    let at = usize::from(f.plan.slot().0) * 32 + 40;
    image[o..o + at].copy_from_slice(&commit[..at]);
    let (run, _) = f.plan.data_sectors();
    image[run as usize * 512] ^= 0xFF;
    let Found::Undo(undo) = f.found(image.clone()) else { panic!("an undo") };
    assert!(undo.repairs_slot());

    // Before the undo, the slot is written whole: it holds a valid set, no longer a torn one.
    image[o..o + 512].copy_from_slice(commit);
    let mut v = open_ok(image.clone());
    assert_eq!(block_on(v.undo(&undo, &mut ())), Err(WriteError::Changed));
    assert_eq!(v.into_device().data, image);
}

/// The folder holding a file for each of `files`, its name that many characters long.
fn folder_of(files: &[usize]) -> Vec<u8> {
    stock(16 * MIB, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        for (i, &n) in files.iter().enumerate() {
            fs.write_file(&format!("{FOLDER}/{i}{}", "x".repeat(n - 1)), b"x").unwrap();
        }
    })
}

/// What recovery and its undo leave of the image after the append was cut before its directory
/// writes and a PC then made the empty file `name` in the folder.
fn a_pc_file_after_a_cut(f: &Fixture, name: &str) -> Vec<u8> {
    let directory_writes = if f.plan.padding().is_some() { 2 } else { 1 };
    let mut fs = FatFs::with_image(f.after(f.writes.len() - directory_writes));
    fs.mount().unwrap();
    fs.write_file(&format!("{FOLDER}/{name}"), b"").unwrap();
    fs.unmount().unwrap();
    let image = fs.image();
    drop(fs);
    let Found::Undo(undo) = f.found(image.clone()) else { panic!("an undo of the run") };
    assert!(!undo.repairs_slot(), "the PC's entries are not a torn commit");
    let mut v = open_ok(image);
    block_on(v.undo(&undo, &mut ())).unwrap();
    v.into_device().data
}

fn lists(image: Vec<u8>, name: &str) -> bool {
    let mut v = open_ok(image);
    let d = find(&mut v, FOLDER).dir().unwrap();
    list(&mut v, d).unwrap().iter().any(|e| ascii(e) == name)
}

#[test]
fn a_set_another_writer_ran_into_the_slot_from_the_sector_before_is_left() {
    // Five sets of three: the end is the first sector's last entry, so the slot is the next
    // sector's start, padded first. The PC's set takes that entry and the slot's first two.
    let f = fixture_on(folder_of(&[5; 5]));
    assert!(f.plan.slot().0 == 0 && f.plan.padding().is_some());
    let image = a_pc_file_after_a_cut(&f, "pc.fit");
    assert!(lists(image, "pc.fit"));
}

#[test]
fn a_set_another_writer_ran_from_the_slot_on_past_it_is_left() {
    // Three sets of three and one of four: the slot is the first sector's last three entries.
    // The PC's set of five takes them and the next sector's first two.
    let f = fixture_on(folder_of(&[5, 5, 5, 16]));
    assert_eq!(f.plan.slot(), (13, 3));
    let long = "a-name-well-over-thirty-characters-long.fit";
    let image = a_pc_file_after_a_cut(&f, long);
    assert!(lists(image, long));
}

#[test]
fn the_undos_verifier_refuses_to_free_a_slot_that_is_no_longer_torn() {
    let f = fixture();
    let mut image = f.after(f.writes.len() - 1);
    let (lba, commit) = f.writes.last().unwrap();
    let o = *lba as usize * 512;
    let at = usize::from(f.plan.slot().0) * 32 + 40;
    image[o..o + at].copy_from_slice(&commit[..at]);
    let Found::Undo(undo) = f.found(image.clone()) else { panic!("an undo") };
    let torn: [u8; 512] = image[o..o + 512].try_into().unwrap();
    let mut v = open_ok(image);
    block_on(v.undo(&undo, &mut ())).unwrap();
    let freed: [u8; 512] = v.into_device().data[o..o + 512].try_into().unwrap();
    // A board's guard from below, shown the slot written whole since.
    assert_eq!(undo.verifier().check(*lba, Some(commit), &freed), Err(Violation::NotTorn));
    assert_eq!(undo.verifier().check(*lba, Some(&torn), &freed), Ok(WriteKind::Directory));
}
