use wrist_flash::nor::fake::{FakeError, FakeFlash, Tear};
use wrist_flash::plan::crc32;
use wrist_logic::time::{
    alarm::{Alarm, Found},
    backup::{Flags, Strap},
    zone::Zone,
};
use wrist_settings::{
    AlarmPreference, Blocked, Error, Preferences, Recovery, Store, RECORD_QUADS, SLOTS,
};

fn recover(f: &mut FakeFlash, legacy: Preferences) -> Store {
    let mut r = Recovery::new();
    while !r.step(f) {}
    r.finish(legacy)
}

fn save(s: &mut Store, f: &mut FakeFlash, p: Preferences) -> Result<(), Error<FakeError>> {
    if let Some(mut w) = s.begin(p)? {
        while !w.step(s, f)? {}
    }
    Ok(())
}

fn preference(n: u16) -> Preferences {
    Preferences {
        radio: n.is_multiple_of(2),
        strap: Some(Strap { addr: [1, 2, 3, 4, 5, 6], random: true }),
        alarm: Some(AlarmPreference { at: n % 1440, on: true }),
        zone: Zone::parse("-300 2000000000 -240 2100000000 -300"),
    }
}

#[test]
fn migration_and_clear_are_authoritative_even_over_a_rollback_s_backup_values() {
    let a = Alarm { spent: true, missed: true, ..Alarm::new(7, 0).unwrap() };
    let p = preference(420);
    let flags = Flags { radio: p.radio, strap: p.strap, source: 2 };
    let imported = Preferences::legacy(flags.encode(), a.encode(), p.zone.unwrap().encode());
    assert_eq!(imported, p);
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f, imported);
    assert_eq!(s.value(), p);
    assert_eq!(f.ops(), 0);
    save(&mut s, &mut f, p).unwrap();
    let clear = Preferences::default();
    save(&mut s, &mut f, clear).unwrap();
    assert_eq!(recover(&mut f, imported).value(), clear);
    // A PMIC reset loses every backup register, but not the chosen preference set.
    save(&mut s, &mut f, p).unwrap();
    assert_eq!(recover(&mut f, Preferences::legacy([0; 2], 0, [0; 5])).value(), p);
    assert_eq!(Preferences::legacy([0; 2], 0, [0; 5]), clear);
}

#[test]
fn no_op_neither_programs_nor_erases_even_after_recovery() {
    let mut f = FakeFlash::new(2, 1);
    let p = preference(1);
    let mut s = recover(&mut f, p);
    save(&mut s, &mut f, p).unwrap();
    let ops = f.ops();
    for _ in 0..20 {
        save(&mut s, &mut f, p).unwrap();
        s = recover(&mut f, Preferences::default());
    }
    assert_eq!(f.ops(), ops);
}

fn interruptions(base: &FakeFlash, append: bool) {
    let old = recover(&mut base.clone(), Preferences::default()).value();
    let new = preference(1400);
    for tear in [Tear::Clean, Tear::Partial, Tear::Blank] {
        let operations = if append { 5 } else { 6 };
        for boundary in 1..=operations + 1 {
            let mut f = base.clone();
            let mut s = recover(&mut f, Preferences::default());
            if append {
                // Establish a known erased append tail in this boot.
                save(&mut s, &mut f, preference(1398)).unwrap();
            }
            let before = s.value();
            f.tear_after(boundary, tear);
            let result = save(&mut s, &mut f, new);
            f.power_cycle();
            let got = recover(&mut f, preference(999));
            if boundary <= operations {
                assert!(result.is_err());
                assert_eq!(s.value(), before, "RAM follows acknowledgements");
                assert_eq!(got.value(), before, "boundary {boundary}, tear {tear:?}, old {old:?}");
            } else {
                assert!(result.is_ok());
                assert_eq!(got.value(), new);
            }
            let mut got = got;
            save(&mut got, &mut f, preference(1401)).unwrap();
            assert_eq!(f.reprograms(), 0);
        }
    }
}

#[test]
fn every_program_boundary_and_recovered_page_erase_preserves_last_commit() {
    for seed in 1..=8 {
        let mut f = FakeFlash::new(2, seed);
        let mut s = recover(&mut f, Preferences::default());
        save(&mut s, &mut f, preference(1)).unwrap();
        interruptions(&f, true);
        interruptions(&f, false);
    }
}

#[test]
fn every_rollover_boundary_including_a_partial_erase_of_old_records() {
    let mut f = FakeFlash::new(2, 81);
    let mut s = recover(&mut f, Preferences::default());
    for n in 0..2 * SLOTS {
        save(&mut s, &mut f, preference(n)).unwrap();
    }
    assert_eq!(s.selected().unwrap().slot, SLOTS - 1);
    assert_eq!(s.selected().unwrap().page, 1);
    interruptions(&f, false);
    // Without a restart, a full page rolls over by the same steps.
    let old = s.value();
    for tear in [Tear::Clean, Tear::Partial, Tear::Blank] {
        for boundary in 1..=6 {
            let mut flash = f.clone();
            let mut live = recover(&mut flash, Preferences::default());
            flash.tear_after(boundary, tear);
            assert!(save(&mut live, &mut flash, preference(1400)).is_err());
            flash.power_cycle();
            assert_eq!(recover(&mut flash, Preferences::default()).value(), old);
        }
    }
}

#[test]
fn every_first_import_boundary_can_retry_without_reprogramming_ecc() {
    let p = preference(5);
    for tear in [Tear::Clean, Tear::Partial, Tear::Blank] {
        for boundary in 1..=6 {
            let mut f = FakeFlash::new(2, boundary);
            let mut s = recover(&mut f, p);
            f.tear_after(boundary, tear);
            assert!(save(&mut s, &mut f, p).is_err());
            f.power_cycle();
            let mut got = recover(&mut f, p);
            if got.blocked().is_none() {
                save(&mut got, &mut f, p).unwrap();
            }
            assert_eq!(f.reprograms(), 0);
            // Torn nonblank import with no commit fails closed and does not re-import legacy.
            if got.blocked().is_some() {
                assert_eq!(got.value(), Preferences::default());
            }
        }
    }
}

fn rewrite(f: &mut FakeFlash, page: u16, slot: u16, mutate: impl FnOnce(&mut [u8; 80])) {
    let mut b = [0; 80];
    for q in 0..5 {
        b[usize::from(q) * 16..usize::from(q + 1) * 16]
            .copy_from_slice(f.raw(page, slot * RECORD_QUADS + q).unwrap());
    }
    mutate(&mut b);
    let crc = crc32(&b[..64]);
    b[72..76].copy_from_slice(&crc.to_le_bytes());
    b[76..80].copy_from_slice(&(!crc).to_le_bytes());
    for q in 0..5 {
        f.raw(page, slot * RECORD_QUADS + q)
            .unwrap()
            .copy_from_slice(&b[usize::from(q) * 16..usize::from(q + 1) * 16]);
    }
}

#[test]
fn corruption_or_ecc_in_each_quad_recovers_previous_record() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f, Preferences::default());
    save(&mut s, &mut f, preference(1)).unwrap();
    save(&mut s, &mut f, preference(2)).unwrap();
    for q in 0..5 {
        let mut corrupt = f.clone();
        corrupt.raw(0, 5 + q).unwrap()[0] ^= 0x80;
        assert_eq!(recover(&mut corrupt, preference(99)).value(), preference(1));
        let mut ecc = f.clone();
        ecc.make_unreadable(0, 5 + q);
        assert_eq!(recover(&mut ecc, preference(99)).value(), preference(1));
    }
    f.make_unreadable(0, 0);
    f.make_unreadable(0, 5);
    let mut lost = recover(&mut f, preference(99));
    assert_eq!(lost.blocked(), Some(Blocked::Corrupt));
    assert_eq!(lost.value(), Preferences::default());
    assert!(save(&mut lost, &mut f, preference(99)).is_err());
}

#[test]
fn readable_unsupported_version_anywhere_blocks_all_writes_without_erase() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f, Preferences::default());
    save(&mut s, &mut f, preference(1)).unwrap();
    save(&mut s, &mut f, preference(2)).unwrap();
    for slot in 0..2 {
        let mut unknown = f.clone();
        rewrite(&mut unknown, 0, slot, |b| b[4..6].copy_from_slice(&42u16.to_le_bytes()));
        let ops = unknown.ops();
        let mut recovered = recover(&mut unknown, preference(99));
        assert_eq!(recovered.blocked(), Some(Blocked::Unsupported(42)));
        assert!(save(&mut recovered, &mut unknown, preference(8)).is_err());
        assert_eq!(unknown.ops(), ops);
    }
}

#[test]
fn invalid_fields_with_valid_crc_are_rejected() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f, Preferences::default());
    save(&mut s, &mut f, preference(1)).unwrap();
    for (offset, byte) in [(16, 2), (17, 3), (24, 2), (25, 2), (27, 255), (28, 2), (29, 1), (52, 1)]
    {
        let mut bad = f.clone();
        rewrite(&mut bad, 0, 0, |b| b[offset] = byte);
        assert_eq!(
            recover(&mut bad, preference(99)).blocked(),
            Some(Blocked::Corrupt),
            "byte {offset}"
        );
    }
    assert!(s
        .begin::<()>(Preferences {
            alarm: Some(AlarmPreference { at: 1440, on: true }),
            ..preference(1)
        })
        .is_err());
}

#[test]
fn sequence_wrap_and_conflicting_or_half_range_sequences() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f, Preferences::default());
    save(&mut s, &mut f, preference(1)).unwrap();
    rewrite(&mut f, 0, 0, |b| b[8..16].copy_from_slice(&u64::MAX.to_le_bytes()));
    let mut s = recover(&mut f, Preferences::default());
    save(&mut s, &mut f, preference(2)).unwrap();
    assert_eq!(s.selected().unwrap().sequence, 0);
    assert_eq!(recover(&mut f, Preferences::default()).value(), preference(2));
    for sequence in [u64::MAX, u64::MAX.wrapping_sub(1 << 63)] {
        let mut ambiguous = f.clone();
        rewrite(&mut ambiguous, 1, 0, |b| b[8..16].copy_from_slice(&sequence.to_le_bytes()));
        assert_eq!(
            recover(&mut ambiguous, Preferences::default()).blocked(),
            Some(Blocked::Ambiguous)
        );
    }
}

#[test]
fn reported_flash_errors_leave_ram_at_last_acknowledged_value_and_require_recovery() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f, Preferences::default());
    save(&mut s, &mut f, preference(1)).unwrap();
    for boundary in 1..=5 {
        let mut flash = f.clone();
        let mut store = recover(&mut flash, Preferences::default());
        save(&mut store, &mut flash, preference(2)).unwrap();
        flash.fail_after(boundary);
        assert!(save(&mut store, &mut flash, preference(3)).is_err());
        assert_eq!(store.value(), preference(2));
        assert!(store.blocked().is_some());
        assert_eq!(recover(&mut flash, Preferences::default()).value(), preference(2));
    }
}

#[test]
fn alarm_and_zone_restore_live_state_without_a_second_ring_or_repeated_transition() {
    let p = preference(420);
    let a = Alarm { spent: true, missed: false, ..Alarm::new(7, 0).unwrap() };
    let restored = p.live_alarm(Some(a), Some(421)).unwrap();
    assert_eq!(restored, a);
    assert_eq!(restored.check(421, 0).0, Found::Nothing);
    assert_eq!(p.live_alarm(None, Some(421)).unwrap().check(421, 0).0, Found::Nothing);
    assert!(p.live_alarm(None, None).unwrap().spent);
    let saved = p.zone.unwrap();
    let (_, after) = saved.due(2_000_000_000 + i64::from(saved.offset) * 60).unwrap();
    assert_eq!(p.live_zone(Some(after)), Some(after));
    let (_, last) = after.due(2_100_000_000 + i64::from(after.offset) * 60).unwrap();
    assert_eq!(p.live_zone(Some(last)), Some(last));
    assert_eq!(p.live_zone(None), Some(saved));
    assert_eq!(p.live_zone(Zone::parse("0")), Some(saved));
    assert_eq!(Preferences::default().live_zone(Some(saved)), None);
}

#[test]
fn golden_empty_record_has_a_stable_byte_envelope() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f, Preferences::default());
    save(&mut s, &mut f, Preferences::default()).unwrap();
    assert_eq!(f.raw(0, 0).unwrap(), b"WRST\x01\x00\x50\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    for q in 1..4 {
        assert_eq!(f.raw(0, q).unwrap(), &[0; 16]);
    }
    // CRC checked independently with zlib.crc32 over the first 64 bytes.
    assert_eq!(f.raw(0, 4).unwrap(), b"SETDONE!\x4d\x8c\x26\xd3\xb2\x73\xd9\x2c");
}

#[test]
fn reset_after_commit_before_acknowledgement_recovers_the_complete_new_value() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f, Preferences::default());
    save(&mut s, &mut f, preference(1)).unwrap();
    let mut w = s.begin::<FakeError>(preference(2)).unwrap().unwrap();
    for _ in 0..5 {
        assert!(!w.step(&mut s, &mut f).unwrap());
    }
    assert_eq!(s.value(), preference(1));
    assert_eq!(recover(&mut f, Preferences::default()).value(), preference(2));
}

#[test]
fn actual_live_full_page_rollover_survives_every_boundary() {
    for seed in 1..=4 {
        for tear in [Tear::Clean, Tear::Partial, Tear::Blank] {
            for boundary in 1..=7 {
                let mut f = FakeFlash::new(2, seed);
                let mut s = recover(&mut f, Preferences::default());
                for n in 0..2 * SLOTS {
                    save(&mut s, &mut f, preference(n)).unwrap();
                }
                let old = s.value();
                f.tear_after(boundary, tear);
                let result = save(&mut s, &mut f, preference(1400));
                f.power_cycle();
                let got = recover(&mut f, preference(999));
                if boundary <= 6 {
                    assert!(result.is_err());
                    assert_eq!(got.value(), old);
                } else {
                    assert!(result.is_ok());
                    assert_eq!(got.value(), preference(1400));
                }
                assert_eq!(f.reprograms(), 0);
            }
        }
    }
}

#[test]
fn failed_readback_never_publishes_unverified_ram_state() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f, Preferences::default());
    save(&mut s, &mut f, preference(1)).unwrap();
    let mut w = s.begin::<FakeError>(preference(2)).unwrap().unwrap();
    for _ in 0..5 {
        assert!(!w.step(&mut s, &mut f).unwrap());
    }
    f.make_unreadable(0, 5);
    assert_eq!(w.step(&mut s, &mut f), Err(Error::Verify));
    assert_eq!(s.value(), preference(1));
    assert_eq!(s.blocked(), Some(Blocked::Corrupt));
    assert_eq!(recover(&mut f, Preferences::default()).value(), preference(1));

    let mut s = recover(&mut f, Preferences::default());
    let mut w = s.begin::<FakeError>(preference(3)).unwrap().unwrap();
    assert!(!w.step(&mut s, &mut f).unwrap()); // Erase the other page.
    f.make_unreadable(1, 200);
    loop {
        match w.step(&mut s, &mut f) {
            Ok(false) => {}
            Err(Error::Verify) => break,
            other => panic!("unexpected erase verification: {other:?}"),
        }
    }
    assert_eq!(s.value(), preference(1));
    assert_eq!(recover(&mut f, Preferences::default()).value(), preference(1));
}
