use wrist_flash::nor::fake::{FakeError, FakeFlash, Tear};
use wrist_flash::plan::crc32;
use wrist_logic::pages::Kind;
use wrist_logic::screens::Chosen;
use wrist_logic::workout::{screen_word, Activity};
use wrist_logic::tuning::{Change, Scope, Setting, Tuning};
use wrist_logic::wear::WearOrientation;
use wrist_settings::{Error, Preferences, Store, Strap, RECORD_QUADS, SLOTS, VERSION};

const QUADS: usize = RECORD_QUADS as usize;

fn recover(f: &mut FakeFlash) -> Store {
    Store::recover(f, Preferences::default())
}

fn save(s: &mut Store, f: &mut FakeFlash, p: Preferences) -> Result<(), Error<FakeError>> {
    if let Some(mut w) = s.begin(p) {
        while !w.step(s, f)? {}
    }
    Ok(())
}

fn preference(n: u16) -> Preferences {
    Preferences {
        radio: n.is_multiple_of(2),
        strap: Some(Strap { addr: [n.to_le_bytes()[0], n.to_le_bytes()[1], 3, 4, 5, 6], random: true }),
        wear: WearOrientation::LeftWrist,
        table: u32::from(n) << 16 | 0xA5,
        tuning: {
            let mut t = Tuning::default();
            t.apply(Change::Set(Scope::Sport(Kind::Cardio), Setting::Horizon, u8::try_from(n % 5).unwrap()));
            t.apply(Change::Set(Scope::Every, Setting::Signal, u8::try_from(n / 5 % 5).unwrap()));
            t
        },
    }
}

#[test]
fn a_blank_journal_is_defaults_and_writes_nothing_until_a_change() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    assert_eq!(s.value(), Preferences::default());
    save(&mut s, &mut f, Preferences::default()).unwrap();
    assert_eq!(f.ops(), 0);
    save(&mut s, &mut f, preference(1)).unwrap();
    save(&mut s, &mut f, Preferences::default()).unwrap();
    assert_eq!(recover(&mut f).value(), Preferences::default());
}

#[test]
fn no_op_neither_programs_nor_erases_even_after_recovery() {
    let mut f = FakeFlash::new(2, 1);
    let p = preference(1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, p).unwrap();
    let ops = f.ops();
    for _ in 0..20 {
        save(&mut s, &mut f, p).unwrap();
        s = recover(&mut f);
    }
    assert_eq!(f.ops(), ops);
}

fn interruptions(base: &FakeFlash, append: bool) {
    let new = preference(1400);
    let operations = u64::from(RECORD_QUADS) + u64::from(!append);
    for tear in [Tear::Clean, Tear::Partial, Tear::Blank] {
        for boundary in 1..=operations + 1 {
            let mut f = base.clone();
            let mut s = recover(&mut f);
            if append {
                // Establish a known erased append tail in this boot.
                save(&mut s, &mut f, preference(1398)).unwrap();
            }
            let before = s.value();
            f.tear_after(boundary, tear);
            let result = save(&mut s, &mut f, new);
            f.power_cycle();
            let mut got = recover(&mut f);
            if boundary <= operations {
                assert!(result.is_err());
                assert_eq!(s.value(), before, "RAM follows acknowledgements");
                assert_eq!(got.value(), before, "boundary {boundary}, tear {tear:?}");
            } else {
                assert!(result.is_ok());
                assert_eq!(got.value(), new);
            }
            save(&mut got, &mut f, preference(1401)).unwrap();
            assert_eq!(recover(&mut f).value(), preference(1401));
            assert_eq!(f.reprograms(), 0);
        }
    }
}

#[test]
fn every_program_boundary_and_recovered_page_erase_preserves_last_commit() {
    for seed in 1..=8 {
        let mut f = FakeFlash::new(2, seed);
        interruptions(&f, false);
        let mut s = recover(&mut f);
        save(&mut s, &mut f, preference(1)).unwrap();
        interruptions(&f, true);
        interruptions(&f, false);
    }
}

#[test]
fn every_rollover_boundary_including_a_partial_erase_of_old_records() {
    let mut f = FakeFlash::new(2, 81);
    let mut s = recover(&mut f);
    for n in 0..2 * SLOTS {
        save(&mut s, &mut f, preference(n)).unwrap();
    }
    assert_eq!(s.selected().unwrap().slot, SLOTS - 1);
    assert_eq!(s.selected().unwrap().page, 1);
    interruptions(&f, false);
    // Without a restart, a full page rolls over by the same steps.
    let old = s.value();
    for tear in [Tear::Clean, Tear::Partial, Tear::Blank] {
        for boundary in 1..=u64::from(RECORD_QUADS) + 1 {
            let mut flash = f.clone();
            let mut live = recover(&mut flash);
            flash.tear_after(boundary, tear);
            assert!(save(&mut live, &mut flash, preference(1400)).is_err());
            flash.power_cycle();
            assert_eq!(recover(&mut flash).value(), old);
        }
    }
}

fn rewrite(f: &mut FakeFlash, page: u16, slot: u16, mutate: impl FnOnce(&mut [u8; QUADS * 16])) {
    let mut b = [0; QUADS * 16];
    for (q, quad) in (0..RECORD_QUADS).zip(b.as_chunks_mut::<16>().0) {
        quad.copy_from_slice(f.raw(page, slot * RECORD_QUADS + q).unwrap());
    }
    mutate(&mut b);
    let summed = b.len() - 16;
    let crc = crc32(&b[..summed]);
    b[summed + 8..summed + 12].copy_from_slice(&crc.to_le_bytes());
    b[summed + 12..].copy_from_slice(&(!crc).to_le_bytes());
    for (q, quad) in (0..RECORD_QUADS).zip(b.as_chunks::<16>().0) {
        f.raw(page, slot * RECORD_QUADS + q).unwrap().copy_from_slice(quad);
    }
}

#[test]
fn corruption_or_ecc_in_each_quad_recovers_previous_record() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, preference(1)).unwrap();
    save(&mut s, &mut f, preference(2)).unwrap();
    for q in 0..RECORD_QUADS {
        let mut corrupt = f.clone();
        corrupt.raw(0, RECORD_QUADS + q).unwrap()[0] ^= 0x80;
        assert_eq!(recover(&mut corrupt).value(), preference(1));
        let mut ecc = f.clone();
        ecc.make_unreadable(0, RECORD_QUADS + q);
        assert_eq!(recover(&mut ecc).value(), preference(1));
        assert_eq!(recover(&mut ecc).damaged(), 1);
    }
}

#[test]
fn a_journal_with_no_usable_record_is_defaults_and_stays_writable() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, preference(1)).unwrap();
    let mut unknown = f.clone();
    rewrite(&mut unknown, 0, 0, |b| b[4..8].copy_from_slice(&42u32.to_le_bytes()));
    f.make_unreadable(0, 0);
    for flash in [&mut f, &mut unknown] {
        let mut s = recover(flash);
        assert_eq!(s.value(), Preferences::default());
        assert_eq!(s.damaged(), 1);
        save(&mut s, flash, preference(8)).unwrap();
        assert_eq!(recover(flash).value(), preference(8));
        assert_eq!(flash.reprograms(), 0);
    }
}

#[test]
fn invalid_fields_with_valid_crc_are_rejected() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, preference(1)).unwrap();
    for (offset, byte) in [(16, 2), (17, 3), (24, 3), (25, 1), (30, 1), (31, 1)] {
        let mut bad = f.clone();
        rewrite(&mut bad, 0, 0, |b| b[offset] = byte);
        assert_eq!(recover(&mut bad).damaged(), 1, "byte {offset}");
    }
}

/// A later image may give a sport other screens than the one that wrote the record.
#[test]
fn a_list_of_screens_the_sport_has_not_costs_nothing_else() {
    let kept = |list: [u8; 4]| {
        let mut f = FakeFlash::new(2, 1);
        let mut s = recover(&mut f);
        let mut p = preference(1);
        p.tuning.apply(Change::Screens(Kind::Cardio, Chosen::named(Kind::Cardio, ["clock", "lap"].into_iter()).unwrap()));
        save(&mut s, &mut f, p).unwrap();
        assert_eq!(f.raw(0, 3).unwrap()[8], 0x26, "Cardio's");
        rewrite(&mut f, 0, 0, |b| b[56..60].copy_from_slice(&list));
        let s = recover(&mut f);
        assert_eq!((s.damaged(), s.value().strap), (0, p.strap));
        assert_eq!(s.value().tuning.value(Scope::Sport(Kind::Cardio), Setting::Horizon), p.tuning.value(Scope::Sport(Kind::Cardio), Setting::Horizon));
        s.value().tuning.screens().shown(Kind::Cardio).to_vec()
    };
    let own = Activity::screens(Kind::Cardio);
    let number = |word| own.iter().find(|&&id| screen_word(id) == word).unwrap().0.to_le_bytes()[0];
    let (clock, lap) = (number("clock"), number("lap"));
    assert_eq!(kept([lap << 4 | clock, 15, 0, 0]).iter().map(|&id| screen_word(id)).collect::<Vec<_>>(), ["clock", "lap"]);
    let mut whole = [0; 4];
    for (at, id) in own.iter().enumerate() {
        whole[at / 2] |= id.0.to_le_bytes()[0] << (4 * (at % 2));
    }
    assert_eq!(kept(whole), own);
}

#[test]
fn every_wear_survives_a_restart_and_only_a_change_writes() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    for wear in WearOrientation::ALL.into_iter().rev() {
        let p = Preferences { wear, ..preference(1) };
        save(&mut s, &mut f, p).unwrap();
        let ops = f.ops();
        save(&mut s, &mut f, p).unwrap();
        assert_eq!(f.ops(), ops, "{wear:?}");
        s = recover(&mut f);
        assert_eq!(s.value(), p);
    }
}

#[test]
fn the_gatt_table_told_survives_a_restart() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    let p = Preferences { table: 0xDEAD_BEEF, ..Preferences::default() };
    save(&mut s, &mut f, p).unwrap();
    assert_eq!(recover(&mut f).value(), p);
}

#[test]
fn the_highest_sequence_wins_and_a_failed_write_never_reuses_one() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, preference(1)).unwrap();
    save(&mut s, &mut f, preference(2)).unwrap();
    let mut older = f.clone();
    rewrite(&mut older, 0, 1, |b| b[8..16].copy_from_slice(&0u64.to_le_bytes()));
    rewrite(&mut older, 0, 0, |b| b[8..16].copy_from_slice(&1u64.to_le_bytes()));
    assert_eq!(recover(&mut older).value(), preference(1));

    // Unreadable sequence 2 is skipped, and a write that fails still consumes a number.
    save(&mut s, &mut f, preference(3)).unwrap();
    f.make_unreadable(0, 2 * RECORD_QUADS);
    let mut s = recover(&mut f);
    assert_eq!(s.value(), preference(2));
    let mut w = s.begin(preference(4)).unwrap();
    f.fail_after(1);
    assert!(w.step(&mut s, &mut f).is_err());
    save(&mut s, &mut f, preference(4)).unwrap();
    assert_eq!(s.selected().unwrap().sequence, 4);
}

#[test]
fn a_flash_error_fails_only_that_write() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, preference(1)).unwrap();
    for boundary in 1..=u64::from(RECORD_QUADS) {
        let mut flash = f.clone();
        let mut store = recover(&mut flash);
        save(&mut store, &mut flash, preference(2)).unwrap();
        flash.fail_after(boundary);
        assert!(save(&mut store, &mut flash, preference(3)).is_err());
        assert_eq!(store.value(), preference(2));
        save(&mut store, &mut flash, preference(3)).unwrap();
        assert_eq!(recover(&mut flash).value(), preference(3));
        assert_eq!(flash.reprograms(), 0);
    }
}

#[test]
fn golden_record_has_a_stable_byte_envelope() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    let mut tuning = Tuning::default();
    tuning.apply(Change::Set(Scope::Every, Setting::Route, 1));
    tuning.apply(Change::Set(Scope::Sport(Kind::Cardio), Setting::Horizon, 0));
    tuning.apply(Change::Set(Scope::Sport(Kind::Running), Setting::AutoLap, 1));
    tuning.apply(Change::Screens(Kind::Cardio, Chosen::named(Kind::Cardio, ["clock", "lap"].into_iter()).unwrap()));
    save(&mut s, &mut f, Preferences { radio: true, tuning, ..Preferences::default() }).unwrap();
    assert_eq!(f.raw(0, 0).unwrap(), b"WRST\x08\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    assert_eq!(f.raw(0, 1).unwrap(), b"\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    // GPS on for every sport, the horizon's first choice for Cardio, and a run lapping itself; then
    // Cardio's screens, its clock (6) and its lap (2).
    assert_eq!(f.raw(0, 2).unwrap(), b"\x02\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x02\x00\x00\x00\x00");
    assert_eq!(f.raw(0, 3).unwrap(), b"\x00\x00\x00\x00\x00\x00\x00\x00\x26\x00\x00\x00\x00\x00\x00\x00");
    assert_eq!(f.raw(0, 4).unwrap(), &[0; 16]);
    assert_eq!(f.raw(0, 5).unwrap(), &[0; 16]);
    let crc = crc32(&[0, 1, 2, 3, 4, 5].map(|q| *f.raw(0, q).unwrap()).concat());
    let mut tail = *b"SETDONE!\0\0\0\0\0\0\0\0";
    tail[8..12].copy_from_slice(&crc.to_le_bytes());
    tail[12..].copy_from_slice(&(!crc).to_le_bytes());
    assert_eq!(f.raw(0, 6).unwrap(), &tail);
}

#[test]
fn reset_after_commit_before_acknowledgement_recovers_the_complete_new_value() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, preference(1)).unwrap();
    let mut w = s.begin(preference(2)).unwrap();
    for _ in 0..RECORD_QUADS {
        assert!(!w.step(&mut s, &mut f).unwrap());
    }
    assert_eq!(s.value(), preference(1));
    assert_eq!(recover(&mut f).value(), preference(2));
}

#[test]
fn actual_live_full_page_rollover_survives_every_boundary() {
    let operations = u64::from(RECORD_QUADS) + 1;
    for seed in 1..=4 {
        for tear in [Tear::Clean, Tear::Partial, Tear::Blank] {
            for boundary in 1..=operations + 1 {
                let mut f = FakeFlash::new(2, seed);
                let mut s = recover(&mut f);
                for n in 0..2 * SLOTS {
                    save(&mut s, &mut f, preference(n)).unwrap();
                }
                let old = s.value();
                f.tear_after(boundary, tear);
                let result = save(&mut s, &mut f, preference(1400));
                f.power_cycle();
                let got = recover(&mut f);
                if boundary <= operations {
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
    let mut s = recover(&mut f);
    save(&mut s, &mut f, preference(1)).unwrap();
    let mut w = s.begin(preference(2)).unwrap();
    for _ in 0..RECORD_QUADS {
        assert!(!w.step(&mut s, &mut f).unwrap());
    }
    f.make_unreadable(0, RECORD_QUADS);
    assert_eq!(w.step(&mut s, &mut f), Err(Error::Verify));
    assert_eq!(s.value(), preference(1));
    assert_eq!(recover(&mut f).value(), preference(1));

    let mut s = recover(&mut f);
    let mut w = s.begin(preference(3)).unwrap();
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
    assert_eq!(recover(&mut f).value(), preference(1));
}

#[test]
fn a_write_that_committed_but_failed_readback_is_not_assumed_lost() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, preference(1)).unwrap();
    let mut w = s.begin(preference(2)).unwrap();
    for _ in 0..RECORD_QUADS {
        assert!(!w.step(&mut s, &mut f).unwrap());
    }
    // One readback flips a bit; the record itself is intact.
    f.raw(0, RECORD_QUADS).unwrap()[0] ^= 1;
    assert_eq!(w.step(&mut s, &mut f), Err(Error::Verify));
    f.raw(0, RECORD_QUADS).unwrap()[0] ^= 1;
    save(&mut s, &mut f, preference(1)).unwrap();
    assert_eq!(recover(&mut f).value(), preference(1));
}

#[test]
fn a_record_unreadable_at_one_boot_never_outranks_a_later_write() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, preference(1)).unwrap();
    save(&mut s, &mut f, preference(2)).unwrap();
    let saved = *f.raw(0, RECORD_QUADS).unwrap();
    f.raw(0, RECORD_QUADS).unwrap()[0] ^= 1;
    let mut s = recover(&mut f);
    assert_eq!(s.value(), preference(1));
    f.raw(0, RECORD_QUADS).unwrap().copy_from_slice(&saved);
    save(&mut s, &mut f, preference(3)).unwrap();
    assert_eq!(recover(&mut f).value(), preference(3));
}

#[test]
fn reaffirming_the_value_recovered_past_an_unreadable_slot_writes_it() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, preference(1)).unwrap();
    save(&mut s, &mut f, preference(2)).unwrap();
    f.raw(0, RECORD_QUADS).unwrap()[0] ^= 1;
    let mut s = recover(&mut f);
    f.raw(0, RECORD_QUADS).unwrap()[0] ^= 1;
    save(&mut s, &mut f, preference(1)).unwrap();
    assert_eq!(recover(&mut f).value(), preference(1));
}

#[test]
fn a_write_over_an_unreadable_journal_outranks_the_record_it_could_not_read() {
    let mut f = FakeFlash::new(2, 1);
    save(&mut recover(&mut f), &mut f, preference(1)).unwrap();
    let mut s = recover(&mut f);
    f.fail_after(1);
    assert!(save(&mut s, &mut f, preference(2)).is_err());
    save(&mut s, &mut f, preference(2)).unwrap();
    assert_eq!(s.selected().unwrap().sequence, 2);
    // A reset just after the next write erased page 0 leaves page 1 the only record.
    let mut s = recover(&mut f);
    let mut w = s.begin(preference(3)).unwrap();
    assert!(!w.step(&mut s, &mut f).unwrap());
    f.raw(1, 0).unwrap()[0] ^= 1;
    let mut s = recover(&mut f);
    assert_eq!(s.selected(), None);
    f.raw(1, 0).unwrap()[0] ^= 1;
    save(&mut s, &mut f, preference(4)).unwrap();
    assert_eq!(recover(&mut f).value(), preference(4));
}

#[test]
fn a_radio_noted_on_outlives_a_new_format_and_is_written_only_when_asked() {
    let noted = Preferences { radio: true, ..Preferences::default() };
    let mut old = FakeFlash::new(2, 1);
    save(&mut recover(&mut old), &mut old, preference(1)).unwrap();
    rewrite(&mut old, 0, 0, |b| b[4..8].copy_from_slice(&u32::MAX.to_le_bytes()));
    for mut f in [old, FakeFlash::new(2, 1)] {
        let ops = f.ops();
        let mut s = Store::recover(&mut f, noted);
        assert_eq!((s.value(), f.ops()), (noted, ops));
        save(&mut s, &mut f, noted).unwrap();
        assert_eq!(recover(&mut f).value(), noted);
    }
}

#[test]
fn a_record_this_version_reads_wins_over_the_note() {
    let mut f = FakeFlash::new(2, 1);
    save(&mut recover(&mut f), &mut f, preference(1)).unwrap();
    let noted = Preferences { radio: true, ..Preferences::default() };
    assert_eq!(Store::recover(&mut f, noted).value(), preference(1));
}

#[test]
fn a_sport_lapping_itself_is_kept() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    let laps = |s: &Store| [Kind::Running, Kind::Walking].map(|k| s.value().tuning.plan(k, true).auto_lap());
    assert_eq!(laps(&s), [false, false]);
    for (kind, on, kept) in [(Kind::Running, 1, [true, false]), (Kind::Walking, 1, [true, true]), (Kind::Running, 0, [false, true])] {
        let mut p = s.value();
        p.tuning.apply(Change::Set(Scope::Sport(kind), Setting::AutoLap, on));
        save(&mut s, &mut f, p).unwrap();
        s = recover(&mut f);
        assert_eq!(laps(&s), kept, "{kind:?} {on}");
    }
}

/// A record keeps a setting, its choice, a sport and a screen by their numbers, so any change to
/// these needs a new [`VERSION`], but for what is added after the others.
#[test]
fn a_saved_choice_is_still_the_one_it_was() {
    let mut places = Setting::ALL;
    places.sort_by_key(|s| *s as usize);
    let words: Vec<_> = places.iter().map(|s| s.definition().choices.iter().map(|c| c.word).collect::<Vec<_>>().join(" ")).collect();
    assert_eq!((VERSION, words.join("; ").as_str()), (8, "off on; foot faster; L1+L5 L1; 0 5 10 15 20; 9 15 20 25 30; off on; 150 155 160 165 170 175 180 185 190 195 200 205 210 215 220; rail horizon swiss; dark white; coral distinct; normal large"));
    let mut sports = Kind::ALL.map(|k| (k as usize, k.word()));
    sports.sort_unstable();
    assert_eq!(sports, [(0, "cardio"), (1, "run"), (2, "squash"), (3, "volleyball"), (4, "row"), (5, "walk")]);
    let mut screens: Vec<_> = Kind::ALL.iter().flat_map(|&k| Activity::screens(k)).map(|&id| (id.0, screen_word(id))).collect();
    screens.sort_unstable();
    screens.dedup();
    assert_eq!(screens, [(1, "overview"), (2, "lap"), (3, "pace"), (4, "heart"), (5, "distance"), (6, "clock"), (7, "laps"), (8, "route")]);
}
