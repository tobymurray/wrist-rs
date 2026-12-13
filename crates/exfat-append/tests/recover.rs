//! Recovery's other answers: it finds a commit whatever else was written since, writes only a
//! sector it can prove as planned, leaks what it cannot prove its own, and its records and
//! undos are refused on any other volume or state.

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
    writes: Vec<(u32, [u8; 512])>,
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

    /// What recovery finds on `image`, which it must leave as it was.
    fn found_unwritten(&self, image: &[u8]) -> Found {
        let mut v = open_ok(image.to_vec());
        let found = block_on(v.recover(&self.plan.record())).unwrap();
        assert_eq!(v.into_device().data, image, "recovery wrote nothing");
        found
    }

    /// Plans and makes the append again on `image`, then FatFs reads it and every file in
    /// `files`.
    fn append_again(&self, image: Vec<u8>, files: &[(&str, Vec<u8>)]) {
        let mut v = open_ok(image);
        let dir = append_dir(&mut v, FOLDER);
        let data = &self.data;
        let plan =
            block_on(v.plan_append(&dir, "new.fit", 9000, when(), when(), &mut &data[..])).unwrap();
        block_on(v.append(&plan, &mut &data[..], &mut ())).unwrap();
        let mut fs = FatFs::with_image(v.into_device().data);
        fs.mount().unwrap();
        assert_eq!(fs.read_file(&format!("{FOLDER}/new.fit"), 1 << 20).unwrap(), self.data);
        for (path, want) in files {
            assert_eq!(&fs.read_file(path, 1 << 20).unwrap(), want, "{path}");
        }
    }
}

/// `image` after FatFs, standing in for stock or a PC, has done `write` to it.
fn fatfs_writes(image: Vec<u8>, write: impl FnOnce(&mut FatFs)) -> Vec<u8> {
    let mut fs = FatFs::with_image(image);
    fs.mount().unwrap();
    write(&mut fs);
    fs.unmount().unwrap();
    fs.image()
}

/// Grows the folder's `old.fit`, whose set is in the slot's sector, by a cluster's worth.
fn grow_old(fs: &mut FatFs) {
    fs.open(0, &format!("{FOLDER}/old.fit"), fatfs_oracle::OPEN_APPEND | fatfs_oracle::WRITE)
        .unwrap();
    fs.write(0, &pattern(5000, 4)).unwrap();
    fs.close(0).unwrap();
}

fn old_grown() -> Vec<u8> {
    [pattern(3000, 2), pattern(5000, 4)].concat()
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
    bad[45] = 2;
    assert_eq!(Record::from_bytes(&bad), None);
    let mut bad = b;
    bad[44] = 2;
    assert_eq!(Record::from_bytes(&bad), None);
}

#[test]
fn a_record_that_names_no_place_in_the_volume_is_refused() {
    let f = fixture();
    let b = f.plan.record().to_bytes();
    let g = *open_ok(f.base.clone()).geometry();
    let heap_end = u64::from(g.cluster_heap_offset())
        + u64::from(g.cluster_count()) * u64::from(g.cluster_size() / 512);
    let spoil: [(usize, &[u8]); 8] = [
        (12, &0u32.to_le_bytes()),          // no clusters
        (8, &1u32.to_le_bytes()),           // cluster 1 is not in the heap
        (8, &0xFFFF_FF00u32.to_le_bytes()), // past the heap
        (24, &5u64.to_le_bytes()),          // a sector before the heap
        (24, &heap_end.to_le_bytes()),      // the sector after the heap
        (24, &u32::MAX.to_le_bytes()),      // past the device's end
        (43, &[2]),                         // a set of two entries
        (42, &[14]),                        // a slot of four from entry 14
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
fn a_run_whose_bitmap_sector_changed_outside_it_is_leaked_and_nothing_is_written() {
    let f = fixture();
    // Everything but the commit went out, then another bit in the run's bitmap sector changed.
    let mut image = f.after(f.writes.len() - 1);
    let (bitmap, _) = f.plan.bitmap_sectors();
    image[bitmap as usize * 512 + 300] ^= 0x10;
    assert!(matches!(f.found_unwritten(&image), Found::NotCommitted { leaked: true }));
}

#[test]
fn a_run_whose_directory_sector_changed_outside_the_slot_is_leaked_and_nothing_is_written() {
    let f = fixture();
    let mut image = f.after(f.writes.len() - 1);
    let dir = f.plan.directory_sector() as usize * 512;
    // The old file's name, in the same sector, changed.
    image[dir + 70] ^= 0x20;
    assert!(matches!(f.found_unwritten(&image), Found::NotCommitted { leaked: true }));
}

#[test]
fn a_committed_file_another_writer_renamed_or_moved_keeps_its_run() {
    let f = fixture();
    let committed = f.after(f.writes.len());
    let (new, long) = (format!("{FOLDER}/new.fit"), format!("{FOLDER}/a-much-longer-name.fit"));
    // FatFs writes the set anew and marks the old entries unused, in the same sector or in
    // another folder; the run's bitmap sector and its first sector are as the append left them.
    for to in [long.as_str(), "wrist-rs/moved.fit"] {
        let image = fatfs_writes(committed.clone(), |fs| fs.rename(&new, to).unwrap());
        let (bitmap, _) = f.plan.bitmap_sectors();
        let b = bitmap as usize * 512;
        assert_eq!(image[b..b + 512], committed[b..b + 512], "{to}");
        // The slot no longer holds the commit, but its entries are not as planned either:
        // the run may be named elsewhere, so it is left allocated.
        assert!(matches!(f.found_unwritten(&image), Found::NotCommitted { leaked: true }), "{to}");
        // So archiving again takes another run, and the moved file reads whole.
        f.append_again(image, &[(to, f.data.clone())]);
    }
}

#[test]
fn a_committed_file_another_writer_grew_keeps_its_run() {
    // The clusters after the run are taken, so the growth goes to another bitmap sector.
    let f = fixture_on(stock(64 * MIB, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        fs.write_file(&format!("{FOLDER}/old.fit"), &pattern(3000, 2)).unwrap();
        fs.write_file("hole.bin", &pattern(9000, 1)).unwrap();
        fs.write_file("filler.bin", &pattern(20 << 20, 6)).unwrap();
        fs.unlink("hole.bin").unwrap();
    }));
    let committed = f.after(f.writes.len());
    let grown = [f.data.clone(), pattern(6000, 7)].concat();
    let image = fatfs_writes(committed.clone(), |fs| {
        let path = format!("{FOLDER}/new.fit");
        fs.open(0, &path, fatfs_oracle::OPEN_APPEND | fatfs_oracle::WRITE).unwrap();
        fs.write(0, &grown[9000..]).unwrap();
        fs.close(0).unwrap();
    });
    let (bitmap, _) = f.plan.bitmap_sectors();
    let b = bitmap as usize * 512;
    assert_eq!(image[b..b + 512], committed[b..b + 512], "the run's bitmap sector unchanged");
    // The slot holds a set over the run's first cluster, of another length: not the commit,
    // and not freed.
    assert!(matches!(f.found_unwritten(&image), Found::NotCommitted { leaked: true }));
    let mut fs = FatFs::with_image(image);
    fs.mount().unwrap();
    assert_eq!(fs.read_file(&format!("{FOLDER}/new.fit"), 1 << 20).unwrap(), grown);
}

#[test]
fn a_committed_set_in_a_folder_whose_cluster_is_free_is_not_the_commit() {
    let f = fixture();
    let mut img = Img::new(f.after(f.writes.len()));
    let mut v = open_ok(img.data.clone());
    let folder = find(&mut v, FOLDER).first_cluster();
    assert_ne!(folder, f.plan.first_cluster());
    img.set_bit(folder, false);
    // The set and every bit of its run are there, but the folder is not.
    assert!(matches!(f.found_unwritten(&img.data), Found::NotCommitted { leaked: true }));
}

#[test]
fn a_commit_is_found_after_another_writer_adds_a_file_in_its_directory_sector() {
    let f = fixture();
    let image = fatfs_writes(f.after(f.writes.len()), |fs| {
        fs.write_file(&format!("{FOLDER}/pc.txt"), b"").unwrap();
    });
    let dir = f.plan.directory_sector() as usize * 512;
    assert_ne!(image[dir..dir + 512], f.after(f.writes.len())[dir..dir + 512], "same sector");
    let Found::Committed(e) = f.found_unwritten(&image) else { panic!("committed") };
    let mut v = open_ok(image);
    assert_eq!(read_all(&mut v, &e, 4096).unwrap(), f.data);
}

#[test]
fn a_commit_is_found_after_another_writer_allocates_in_its_bitmap_sector() {
    let f = fixture();
    let image = fatfs_writes(f.after(f.writes.len()), |fs| {
        fs.write_file("pc.bin", &pattern(30_000, 5)).unwrap();
    });
    let (bitmap, _) = f.plan.bitmap_sectors();
    let b = bitmap as usize * 512;
    assert_ne!(image[b..b + 512], f.after(f.writes.len())[b..b + 512], "same sector");
    assert!(matches!(f.found_unwritten(&image), Found::Committed(_)));
    // And both at once: a grown file in the folder's sector, its new cluster in the bitmap's.
    let image = fatfs_writes(f.after(f.writes.len()), grow_old);
    assert!(matches!(f.found_unwritten(&image), Found::Committed(_)));
}

#[test]
fn another_writers_file_that_took_the_slot_and_the_run_is_not_the_commit() {
    let f = fixture();
    // Cut before any write; then a PC's file of the same length class takes the first free
    // run and the first free entries, which are the append's.
    let pc = pattern(8500, 6);
    let image = fatfs_writes(f.after(0), |fs| {
        fs.write_file(&format!("{FOLDER}/pc.fit"), &pc).unwrap();
    });
    let mut v = open_ok(image.clone());
    let e = find(&mut v, &format!("{FOLDER}/pc.fit"));
    assert_eq!(e.first_cluster(), f.plan.first_cluster(), "the PC's file took the run");
    let dir = f.plan.directory_sector() as usize * 512;
    let slot = usize::from(f.plan.slot().0) * 32;
    assert_eq!(image[dir + slot], 0x85, "and the slot");
    // It names the run, its bits all set, but neither its name nor its first sector is the
    // append's; and the slot is not as planned, so the run is not freed.
    assert!(matches!(f.found_unwritten(&image), Found::NotCommitted { leaked: true }));
    f.append_again(image, &[(&format!("{FOLDER}/pc.fit"), pc)]);
}

#[test]
fn another_writers_file_allocated_over_the_appends_own_bytes_is_not_the_commit() {
    let f = fixture();
    // Cut before the commit, and undone: the run is free again, the file's bytes still in it.
    let image = f.after(f.writes.len() - 1);
    let Found::Undo(undo) = f.found(image.clone()) else { panic!("an undo") };
    let mut v = open_ok(image);
    block_on(v.undo(&undo, &mut ())).unwrap();
    // Planned again, the same run, slot and first sector, and cut before its first write.
    let dir = append_dir(&mut v, FOLDER);
    let data = &f.data;
    let again =
        block_on(v.plan_append(&dir, "new.fit", 9000, when(), when(), &mut &data[..])).unwrap();
    assert_eq!(again.first_cluster(), f.plan.first_cluster());
    // A PC allocates a file of the same length there without writing it: the run's first
    // sector still holds the append's bytes.
    let image = fatfs_writes(v.into_device().data, |fs| {
        let path = format!("{FOLDER}/pc.bin");
        fs.open(0, &path, fatfs_oracle::CREATE_ALWAYS | fatfs_oracle::WRITE).unwrap();
        fs.expand(0, 9000).unwrap();
        fs.close(0).unwrap();
    });
    let mut v = open_ok(image.clone());
    assert_eq!(find(&mut v, &format!("{FOLDER}/pc.bin")).first_cluster(), again.first_cluster());
    let found = block_on(v.recover(&again.record())).unwrap();
    assert!(matches!(found, Found::NotCommitted { leaked: true }), "{found:?}");
    assert_eq!(v.into_device().data, image);
}

#[test]
fn a_record_finds_its_volume_at_another_start() {
    // A volume with no partition table, whose PartitionOffset is 0, so it may lie anywhere.
    let base = formatted(16 * MIB, false, STOCK_AU, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        fs.write_file(&format!("{FOLDER}/old.fit"), &pattern(3000, 2)).unwrap();
    });
    let data = pattern(9000, 3);
    let mut v = block_on(Volume::open(Mem::new(base), 0)).unwrap();
    let dir = append_dir(&mut v, FOLDER);
    let plan =
        block_on(v.plan_append(&dir, "new.fit", 9000, when(), when(), &mut &data[..])).unwrap();
    block_on(v.append(&plan, &mut &data[..], &mut ())).unwrap();
    // The same bytes 100 sectors further on.
    let moved = [vec![0; 100 * 512], v.into_device().data].concat();
    let mut v = block_on(Volume::open(Mem::new(moved), 100)).unwrap();
    let Found::Committed(e) = block_on(v.recover(&plan.record())).unwrap() else {
        panic!("committed")
    };
    assert_eq!(read_all(&mut v, &e, 4096).unwrap(), data);
}

#[test]
fn an_append_cut_before_its_commit_is_forgotten_after_another_writer_and_made_again() {
    let f = fixture();
    let keep = ("keep.bin", pattern(20_000, 1));
    let commit = f.writes.len() - 1;
    // The run's bits and data out; then another writer grows the old file, in the slot's
    // sector, onto a cluster in the run's bitmap sector.
    let image = fatfs_writes(f.after(commit), grow_old);
    assert!(matches!(f.found_unwritten(&image), Found::NotCommitted { leaked: true }));
    let old = (&*format!("{FOLDER}/old.fit"), old_grown());
    f.append_again(image, &[keep.clone(), old.clone()]);
    // Only the bitmap out; then a file of the other writer's elsewhere.
    let image =
        fatfs_writes(f.after(1), |fs| fs.write_file("pc.bin", &pattern(30_000, 5)).unwrap());
    assert!(matches!(f.found_unwritten(&image), Found::NotCommitted { leaked: true }));
    f.append_again(image, &[keep.clone(), ("pc.bin", pattern(30_000, 5))]);
    // Nothing out; the other writer may take the run's clusters for its own file.
    let image =
        fatfs_writes(f.after(0), |fs| fs.write_file("pc.bin", &pattern(30_000, 5)).unwrap());
    let Found::NotCommitted { .. } = f.found_unwritten(&image) else { panic!("not committed") };
    f.append_again(image, &[keep, ("pc.bin", pattern(30_000, 5))]);
}

/// The fixture with everything but its commit out, and the commit torn after the file entry
/// and part of the stream entry.
fn torn_commit(f: &Fixture) -> Vec<u8> {
    let mut image = f.after(f.writes.len() - 1);
    let (lba, commit) = f.writes.last().unwrap();
    let at = usize::from(f.plan.slot().0) * 32 + 40;
    image[*lba as usize * 512..][..at].copy_from_slice(&commit[..at]);
    image
}

#[test]
fn a_torn_commit_with_nothing_else_changed_is_undone_whole() {
    let f = fixture();
    let image = torn_commit(&f);
    let Found::Undo(undo) = f.found_unwritten(&image) else { panic!("an undo") };
    assert!(undo.repairs_slot());
    assert_eq!(undo.releases(), Some((f.plan.first_cluster(), 3)));
    assert!(!undo.leaves_leak());
    let mut v = open_ok(image);
    block_on(v.undo(&undo, &mut ())).unwrap();
    let image = v.into_device().data;
    assert!(matches!(f.found(image.clone()), Found::NotCommitted { leaked: false }));
    f.append_again(image, &[(&format!("{FOLDER}/old.fit"), pattern(3000, 2))]);
}

#[test]
fn a_torn_commit_beside_another_writers_change_in_its_sector_is_damage_and_left_unwritten() {
    let f = fixture();
    // The other writer finds the old file before the torn slot, and grows it.
    let image = fatfs_writes(torn_commit(&f), grow_old);
    let dir = f.plan.directory_sector() as usize * 512;
    assert_ne!(image[dir..dir + 512], torn_commit(&f)[dir..dir + 512], "same sector");
    assert!(matches!(f.found_unwritten(&image), Found::Damaged(Damage::TornSlot)));
    // Only the directory sector changed around the slot, the run's bitmap sector as planned:
    // the same.
    let mut image = torn_commit(&f);
    image[dir + 70] ^= 0x20;
    assert!(matches!(f.found_unwritten(&image), Found::Damaged(Damage::TornSlot)));
}

#[test]
fn a_volume_formatted_again_with_the_same_serial_is_another_or_holds_nothing_of_the_append() {
    let f = fixture();
    let committed = f.after(f.writes.len());
    let serial = f.base_geometry().serial();
    // Another layout, given the serial number: the boot checksum tells them apart.
    let mut fs = FatFs::with_image(committed.clone());
    fs.format(true, 512).unwrap();
    let mut img = Img::new(fs.image());
    drop(fs);
    img.boot_u32(100, serial);
    assert_eq!(open_ok(img.data.clone()).geometry().serial(), serial);
    assert!(matches!(f.found_unwritten(&img.data), Found::OtherVolume));
    // The same layout: FatFs's format here is the same boot region byte for byte, so the
    // record is this volume's. The folder's old sector still holds the set, but its cluster
    // is free in the new bitmap, so the folder is gone and recovery writes nothing.
    let mut fs = FatFs::with_image(committed);
    fs.format(true, STOCK_AU).unwrap();
    let image = fs.image();
    drop(fs);
    let g = *open_ok(image.clone()).geometry();
    assert_eq!((g.serial(), g.boot_checksum()), (serial, f.base_geometry().boot_checksum()));
    let dir = f.plan.directory_sector() as usize * 512;
    assert_eq!(image[dir..dir + 512], f.after(f.writes.len())[dir..dir + 512]);
    assert!(matches!(f.found_unwritten(&image), Found::NotCommitted { leaked: false }));
    // Cut before the commit, the same.
    let mut fs = FatFs::with_image(torn_commit(&f));
    fs.format(true, STOCK_AU).unwrap();
    let image = fs.image();
    drop(fs);
    assert!(matches!(f.found_unwritten(&image), Found::NotCommitted { leaked: false }));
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
fn a_run_only_partly_allocated_is_leaked_even_when_its_first_sector_is_the_appends() {
    let f = fixture();
    // Everything but the commit went out, then one of the run's bits was cleared: the run is
    // not all the append's, so none of it is freed, though its data is the append's.
    let mut img = Img::new(f.after(f.writes.len() - 1));
    img.set_bit(f.plan.first_cluster() + f.plan.clusters() - 1, false);
    let mut v = open_ok(img.data.clone());
    let found = block_on(v.recover(&f.plan.record())).unwrap();
    assert!(matches!(found, Found::NotCommitted { leaked: true }), "{found:?}");
    assert_eq!(v.into_device().data, img.data, "nothing written");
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
    // The PC's allocation left the run's bitmap sector changed outside the run, so recovery
    // cannot prove the run its own, and writes nothing.
    let found = f.found_unwritten(&image);
    assert!(matches!(found, Found::NotCommitted { leaked: true }), "{found:?}");
    f.append_again(image, &[(&format!("{FOLDER}/pc.txt"), b"pc".to_vec())]);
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

    // The slot, or its sector around it, changed since recovery: a set may name the run now.
    let dir = f.plan.directory_sector() as usize * 512;
    for at in [usize::from(f.plan.slot().0) * 32, 70] {
        let mut changed = image.clone();
        changed[dir + at] ^= 0x01;
        let mut v = open_ok(changed.clone());
        assert_eq!(block_on(v.undo(&undo, &mut ())), Err(WriteError::Changed), "{at}");
        assert_eq!(v.into_device().data, changed);
    }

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

/// The image after the append was cut before its directory writes and a PC then made the empty
/// file `name` in the folder, which recovery leaves as it is.
fn a_pc_file_after_a_cut(f: &Fixture, name: &str) -> Vec<u8> {
    let directory_writes = if f.plan.padding().is_some() { 2 } else { 1 };
    let mut fs = FatFs::with_image(f.after(f.writes.len() - directory_writes));
    fs.mount().unwrap();
    fs.write_file(&format!("{FOLDER}/{name}"), b"").unwrap();
    fs.unmount().unwrap();
    let image = fs.image();
    drop(fs);
    // The PC's entries are not a torn commit, and the slot is no longer as planned, so the run
    // stays allocated.
    assert!(matches!(f.found_unwritten(&image), Found::NotCommitted { leaked: true }));
    image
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

/// A volume's image placed at `base`, the device reading zeros before it.
struct Placed {
    image: Vec<u8>,
    base: u64,
}

#[derive(Debug, PartialEq)]
struct PastEnd;

impl BlockDevice for Placed {
    type Error = PastEnd;
    fn read(
        &mut self,
        lba: u64,
        s: &mut [u8; 512],
    ) -> impl std::future::Future<Output = Result<(), PastEnd>> {
        let at = lba.checked_sub(self.base).map(|i| usize::try_from(i * 512).unwrap_or(usize::MAX));
        let found = match at {
            None => {
                s.fill(0);
                Ok(())
            }
            Some(i) => self
                .image
                .get(i..i.saturating_add(512))
                .map(|b| s.copy_from_slice(b))
                .ok_or(PastEnd),
        };
        std::future::ready(found)
    }
}

#[test]
fn a_record_whose_directory_is_the_last_sector_of_a_volume_ending_at_2_to_the_32_is_its_own() {
    // The volume's length cut to its heap's end, so the heap's last sector is the volume's.
    let mut img = Img::new(formatted(16 * MIB, false, 4096, |fs| fs.mkdir("d").unwrap()));
    let g = *block_on(Volume::open(Mem::new(img.data.clone()), 0)).unwrap().geometry();
    let len = u64::from(g.cluster_heap_offset())
        + u64::from(g.cluster_count()) * u64::from(g.cluster_size() / 512);
    for region in [0u64, 12] {
        let at = img.sector(region) + 72;
        img.put_u64(at, len);
    }
    img.fix_boot();
    let base = (1u64 << 32) - len;
    let mut v = block_on(Volume::open(Placed { image: img.data, base }, base)).unwrap();
    let (serial, checksum) = (v.geometry().serial(), v.geometry().boot_checksum());
    let record = |dir_sector: u64| {
        let mut b = [0u8; RECORD_LEN];
        b[0..4].copy_from_slice(&serial.to_le_bytes());
        b[4..8].copy_from_slice(&checksum.to_le_bytes());
        b[8..12].copy_from_slice(&(g.cluster_count() + 1).to_le_bytes());
        b[12..16].copy_from_slice(&1u32.to_le_bytes());
        b[24..32].copy_from_slice(&dir_sector.to_le_bytes());
        b[43] = 3;
        b[45] = 1;
        Record::from_bytes(&b)
    };
    // Each directory sector in the heap is read: a free cluster, no folder there.
    for dir_lba in [(1u64 << 32) - 2, (1 << 32) - 1] {
        let found = block_on(v.recover(&record(dir_lba - base).unwrap()));
        assert!(matches!(found, Ok(Found::NotCommitted { leaked: false })), "{dir_lba}: {found:?}");
    }
    // Past it, the device sector cannot be named.
    let past = block_on(v.recover(&record(len).unwrap()));
    assert!(matches!(past, Err(WriteError::InvalidRecord)), "{past:?}");
    assert_eq!(record(1 << 32), None);
}
