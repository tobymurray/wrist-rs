//! The verifier admits a plan's writes in order and refuses every other write: every byte of
//! every sector changed in turn, before and after, and every sector out of turn.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::many_single_char_names)]

mod common;

use common::*;
use exfat_append::{Found, Plan, SectorWrite, Timestamp, Verifier, Violation, WriteKind};

const MIB: usize = 2048;
const FOLDER: &str = "wrist-rs/Activity";

fn when() -> Timestamp {
    Timestamp::new(2026, 12, 13, 8, 0, 0).unwrap()
}

/// A volume, a plan on it, and the plan's writes with what each sector held just before.
struct Fixture {
    base: Vec<u8>,
    plan: Plan,
    writes: Vec<(u64, WriteKind, [u8; 512], [u8; 512])>,
}

fn fixture(au: u32, pad: bool) -> Fixture {
    let base = formatted(16 * MIB, true, au, |fs| {
        fs.mkdir("wrist-rs").unwrap();
        fs.mkdir(FOLDER).unwrap();
        fs.write_file("x.bin", &pattern(10_000, 1)).unwrap();
        // Five sets of three leave one entry in the folder's first sector, so a set pads it;
        // three leave seven, so a set fits.
        for i in 0..if pad { 5 } else { 3 } {
            fs.write_file(&format!("{FOLDER}/f{i}"), &[i]).unwrap();
        }
    });
    let data = pattern(3 * au as usize + 5, 2);
    let mut v = open_ok(base.clone());
    let dir = find(&mut v, FOLDER).dir().unwrap();
    let plan =
        block_on(v.plan_append(dir, "new.fit", data.len() as u64, when(), when(), &mut &data[..]))
            .unwrap();
    assert_eq!(plan.padding().is_some(), pad);
    let mut image = base.clone();
    let mut writes = Vec::new();
    let mut v = open_ok(base.clone());
    let mut guard = |w: &SectorWrite<'_>| {
        let o = w.lba as usize * 512;
        let before: [u8; 512] = image[o..o + 512].try_into().unwrap();
        if let Some(b) = w.before {
            assert_eq!(b, &before);
        }
        writes.push((w.lba, w.kind, before, *w.after));
        image[o..o + 512].copy_from_slice(w.after);
        true
    };
    block_on(v.append(&plan, &mut &data[..], &mut guard)).unwrap();
    Fixture { base, plan, writes }
}

#[test]
fn the_plans_own_writes_are_admitted_in_order_and_nothing_after() {
    for (au, pad) in [(512, false), (4096, false), (4096, true)] {
        let f = fixture(au, pad);
        let mut v = f.plan.verifier();
        for (i, (lba, kind, before, after)) in f.writes.iter().enumerate() {
            assert_eq!(v.next_write(), Some((*lba, *kind)));
            assert_eq!(v.admitted(), i as u64);
            assert_eq!(v.check(*lba, Some(before), after), Ok(*kind));
        }
        assert_eq!(v.next_write(), None);
        let (lba, _, before, after) = f.writes[0];
        assert_eq!(v.check(lba, Some(&before), &after), Err(Violation::Finished));
        assert_eq!(f.writes.len() as u64, f.plan.writes());
    }
}

/// A verifier that has admitted the first `n` writes.
fn at(f: &Fixture, n: usize) -> Verifier<'_> {
    let mut v = f.plan.verifier();
    for (lba, _, before, after) in &f.writes[..n] {
        v.check(*lba, Some(before), after).unwrap();
    }
    v
}

#[test]
fn every_changed_byte_of_a_bitmap_or_directory_write_is_refused() {
    for pad in [false, true] {
        let f = fixture(4096, pad);
        for (n, (lba, kind, before, after)) in f.writes.iter().enumerate() {
            if *kind == WriteKind::Data {
                // Data may hold anything, but only in its own sector.
                let mut v = at(&f, n);
                let mut other = *after;
                other[7] ^= 0xFF;
                assert_eq!(v.check(*lba, None, &other), Ok(WriteKind::Data));
                continue;
            }
            for byte in 0..512 {
                for flip in [0x01u8, 0x80, 0xFF] {
                    let mut v = at(&f, n);
                    let mut wrong = *after;
                    wrong[byte] ^= flip;
                    let r = v.check(*lba, Some(before), &wrong);
                    assert!(r.is_err(), "write {n} ({kind:?}) byte {byte} ^ {flip:#x} admitted");
                    assert_eq!(v.admitted(), n as u64, "a refusal does not move on");
                    // What the sector held before, changed the same way, with the right after.
                    let mut v = at(&f, n);
                    let mut wrong_before = *before;
                    wrong_before[byte] ^= flip;
                    let r = v.check(*lba, Some(&wrong_before), after);
                    // Only a change inside the slot's bytes to another unused entry's bytes, or
                    // a change of a run bit's before that the after still sets, is harmless;
                    // everything else is refused.
                    if r.is_ok() {
                        assert_eq!(*kind, WriteKind::Directory, "write {n} byte {byte}");
                        let (slot, entries) = if n + 1 == f.writes.len() {
                            f.plan.slot()
                        } else {
                            let (_, from) = f.plan.padding().unwrap();
                            (from, 16 - from)
                        };
                        let r = usize::from(slot) * 32..usize::from(slot + entries) * 32;
                        assert!(r.contains(&byte), "write {n} byte {byte}");
                        assert!(
                            byte % 32 != 0 || wrong_before[byte] & 0x80 == 0,
                            "write {n} byte {byte}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn each_violation_by_name() {
    let f = fixture(512, false);
    let nb = f.plan.bitmap_sectors().1 as usize;
    let (lba, _, before, after) = f.writes[0];
    let run_bit = (f.plan.first_cluster() - 2) as usize;
    let (run_byte, run_mask) = (run_bit % 4096 / 8, 1u8 << (run_bit % 8));

    // Out of turn: a data sector first, the directory first, a sector of no plan's.
    let (data_lba, _, _, data) = f.writes[nb];
    let mut v = f.plan.verifier();
    assert_eq!(
        v.check(data_lba, None, &data),
        Err(Violation::WrongSector { expected: lba, got: data_lba })
    );
    assert_eq!(
        v.check(0, Some(&before), &after),
        Err(Violation::WrongSector { expected: lba, got: 0 })
    );
    // A bitmap write without its before.
    assert_eq!(v.check(lba, None, &after), Err(Violation::NoBefore));
    // A bit outside the run.
    let mut wrong = after;
    wrong[(run_byte + 3) % 512] ^= 0x10;
    assert!(matches!(v.check(lba, Some(&before), &wrong), Err(Violation::OtherBits { .. })));
    // The run's bit left clear, or already set before.
    let mut wrong = after;
    wrong[run_byte] &= !run_mask;
    assert_eq!(
        v.check(lba, Some(&before), &wrong),
        Err(Violation::RunBits { at: run_byte as u16 })
    );
    let mut set_before = before;
    set_before[run_byte] |= run_mask;
    assert_eq!(
        v.check(lba, Some(&set_before), &after),
        Err(Violation::RunBits { at: run_byte as u16 })
    );
    assert_eq!(v.check(lba, Some(&before), &after), Ok(WriteKind::Bitmap));
    // A data sector past the run.
    let mut v = at(&f, f.writes.len() - 2);
    let past = data_lba + f.plan.data_sectors().1;
    let (dir_lba, _, dir_before, dir_after) = *f.writes.last().unwrap();
    assert_eq!(
        v.check(past, None, &data),
        Err(Violation::WrongSector { expected: f.writes[f.writes.len() - 2].0, got: past })
    );
    let mut v = at(&f, f.writes.len() - 1);
    assert_eq!(v.check(dir_lba, None, &dir_after), Err(Violation::NoBefore));
    // A directory byte outside the slot, the slot in use before, the slot not the set.
    let (slot, n) = f.plan.slot();
    let outside = if slot > 0 { 0 } else { usize::from(n) * 32 };
    let mut wrong = dir_after;
    wrong[outside + 5] ^= 1;
    assert_eq!(
        v.check(dir_lba, Some(&dir_before), &wrong),
        Err(Violation::OutsideSlot { at: outside as u16 + 5 })
    );
    let mut used = dir_before;
    used[usize::from(slot) * 32 + 32] = 0xC1;
    let mut used_after = dir_after;
    used_after.copy_from_slice(&dir_after);
    assert_eq!(
        v.check(dir_lba, Some(&used), &used_after),
        Err(Violation::SlotInUse { entry: slot + 1 })
    );
    let mut wrong = dir_after;
    wrong[usize::from(slot) * 32 + 40] ^= 1;
    assert_eq!(
        v.check(dir_lba, Some(&dir_before), &wrong),
        Err(Violation::SlotContent { at: u16::from(slot) * 32 + 40 })
    );
    assert_eq!(v.check(dir_lba, Some(&dir_before), &dir_after), Ok(WriteKind::Directory));
    assert_eq!(f.base.len(), 16 * MIB * 512);
}

#[test]
fn an_undos_verifier_admits_only_freeing_the_run_and_the_slot() {
    let f = fixture(4096, false);
    let record = f.plan.record();
    // The bitmap and the data out, and the commit torn after its first entry.
    let mut image = f.base.clone();
    for (lba, _, _, after) in &f.writes[..f.writes.len() - 1] {
        let o = *lba as usize * 512;
        image[o..o + 512].copy_from_slice(after);
    }
    let (dir_lba, _, _, dir_after) = *f.writes.last().unwrap();
    let (slot, _) = f.plan.slot();
    let o = dir_lba as usize * 512;
    let cut = usize::from(slot) * 32 + 32;
    image[o..o + cut].copy_from_slice(&dir_after[..cut]);
    let mut v = open_ok(image.clone());
    let Found::Undo(undo) = block_on(v.recover(&record)).unwrap() else { panic!("an undo") };
    assert!(undo.repairs_slot());
    assert_eq!(undo.releases(), Some((f.plan.first_cluster(), f.plan.clusters())));
    assert!(!undo.leaves_leak());
    assert_eq!(undo.writes(), 2);
    let mut seen = Vec::new();
    let mut guard = |w: &SectorWrite<'_>| {
        seen.push((w.lba, w.kind, *w.before.unwrap(), *w.after));
        true
    };
    block_on(v.undo(&undo, &mut guard)).unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!((seen[0].0, seen[0].1), (dir_lba, WriteKind::Directory));
    assert_eq!(seen[1].1, WriteKind::Bitmap);
    // The undo's own writes pass its verifier; every byte changed is refused.
    for (n, (lba, kind, before, after)) in seen.iter().enumerate() {
        let mut v = undo.verifier();
        for (l, _, b, a) in &seen[..n] {
            v.check(*l, Some(b), a).unwrap();
        }
        for byte in 0..512 {
            let mut v2 = v.clone();
            let mut wrong = *after;
            wrong[byte] ^= 0x41;
            assert!(v2.check(*lba, Some(before), &wrong).is_err(), "undo write {n} byte {byte}");
        }
        assert_eq!(v.check(*lba, Some(before), after), Ok(*kind));
    }
    // The freed slot is zeros again, as the plan found it.
    let image = v.into_device().data;
    assert_eq!(&image[o..o + 512], &f.base[o..o + 512]);
    let mut v = open_ok(image);
    assert!(matches!(block_on(v.recover(&record)).unwrap(), Found::NotCommitted { leaked: false }));
}
