use wrist_flash::nor::fake::{FakeError, FakeFlash, Tear};
use wrist_flash::nor::QUADS_PER_PAGE;
use wrist_flash::plan::crc32;
use wrist_logic::time::alarms::{Alarm, Alarms, Days, DAY};
use wrist_settings::alarms::{quads, Store};
use wrist_settings::Error;

const TEARS: [Tear; 3] = [Tear::Clean, Tear::Partial, Tear::Blank];

fn recover(f: &mut FakeFlash) -> Store {
    let mut s = Store::new();
    s.recover(f);
    s
}

fn save(s: &mut Store, f: &mut FakeFlash, a: &Alarms) -> Result<(), Error<FakeError>> {
    if let Some(mut w) = s.begin(a) {
        while !w.step(s, f)? {}
    }
    Ok(())
}

/// `count` alarms, different for each `seed`.
fn list(count: u16, seed: u16) -> Alarms {
    let mut a = Alarms::new();
    for i in 0..count {
        let days = Days::from_bits(u8::try_from((i + seed) % 128).unwrap()).unwrap();
        assert!(a.set(Alarm { at: (i * 7 + seed) % DAY, on: (i + seed).is_multiple_of(2), days }));
    }
    a
}

#[test]
fn a_blank_journal_is_no_alarms_and_writes_nothing_until_a_change() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    assert!(s.value().is_empty() && s.selected().is_none());
    save(&mut s, &mut f, &Alarms::new()).unwrap();
    assert_eq!(f.ops(), 0);
    save(&mut s, &mut f, &list(3, 1)).unwrap();
    let ops = f.ops();
    save(&mut s, &mut f, &list(3, 1)).unwrap();
    save(&mut recover(&mut f), &mut f, &list(3, 1)).unwrap();
    assert_eq!(f.ops(), ops);
    save(&mut s, &mut f, &Alarms::new()).unwrap();
    assert!(recover(&mut f).value().is_empty());
}

#[test]
fn lists_of_every_length_survive_restarts_appends_and_rollovers() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    for (seed, count) in (0..).zip((0..20).chain([100, 1439, DAY, 1, 0, DAY, DAY]).chain(core::iter::repeat_n(9, 400))) {
        let value = list(count, seed);
        save(&mut s, &mut f, &value).unwrap();
        assert_eq!(s.value(), &value);
        if seed % 7 == 0 || count > 20 {
            let got = recover(&mut f);
            assert_eq!((got.value(), got.damaged()), (&value, 0), "{count} alarms, {seed}");
        }
        if seed % 50 == 0 {
            s = recover(&mut f);
        }
    }
    assert_eq!(f.reprograms(), 0);
}

/// Every operation of a save from `base`, torn: the old list before the last, the new after it.
fn interruptions(base: &FakeFlash, append: bool, old: &Alarms, new: &Alarms) {
    let count = u16::try_from(new.len()).unwrap();
    let operations = u64::from(quads(count)) + u64::from(!append);
    for tear in TEARS {
        for boundary in 1..=operations + 1 {
            let mut f = base.clone();
            let mut s = recover(&mut f);
            if append {
                // Establish a known erased append tail in this boot.
                save(&mut s, &mut f, &list(2, 9)).unwrap();
                save(&mut s, &mut f, old).unwrap();
            }
            f.tear_after(boundary, tear);
            let result = save(&mut s, &mut f, new);
            f.power_cycle();
            let mut got = recover(&mut f);
            let expect = if boundary <= operations { old } else { new };
            assert_eq!(result.is_ok(), boundary > operations);
            assert_eq!(s.value(), expect, "RAM follows acknowledgements");
            assert_eq!(got.value(), expect, "boundary {boundary}, tear {tear:?}");
            save(&mut got, &mut f, &list(5, 77)).unwrap();
            assert_eq!(recover(&mut f).value(), &list(5, 77));
            assert_eq!(f.reprograms(), 0);
        }
    }
}

#[test]
fn a_power_loss_at_every_write_keeps_the_old_list_or_the_new() {
    for seed in 1..=4 {
        let mut f = FakeFlash::new(2, seed);
        interruptions(&f, false, &Alarms::new(), &list(6, 3));
        let old = list(5, 2);
        save(&mut recover(&mut f), &mut f, &old).unwrap();
        for new in [list(0, 0), list(1, 3), list(8, 3), list(9, 3)] {
            interruptions(&f, true, &old, &new);
            interruptions(&f, false, &old, &new);
        }
    }
}

#[test]
fn a_power_loss_as_a_full_page_rolls_over_keeps_the_old_list_or_the_new() {
    let mut f = FakeFlash::new(2, 81);
    let mut s = recover(&mut f);
    let mut n = 0;
    // Until the next would not fit page 1.
    while s.selected().is_none_or(|at| at.page == 0 || at.quad + 2 * quads(8) <= QUADS_PER_PAGE) {
        save(&mut s, &mut f, &list(8, n)).unwrap();
        n += 1;
    }
    let old = list(8, n - 1);
    let operations = u64::from(quads(8)) + 1;
    let first = f.ops();
    save(&mut s, &mut f, &list(8, n)).unwrap();
    assert_eq!((f.ops() - first, s.selected().unwrap().page), (operations, 0), "the save after it rolls over");
    // The same writes again, each torn on the way over.
    for tear in TEARS {
        for boundary in 1..=operations {
            let mut f = FakeFlash::new(2, boundary);
            let mut s = recover(&mut f);
            for n in 0..n {
                save(&mut s, &mut f, &list(8, n)).unwrap();
            }
            f.tear_after(boundary, tear);
            assert!(save(&mut s, &mut f, &list(8, n)).is_err());
            f.power_cycle();
            assert_eq!(recover(&mut f).value(), &old, "boundary {boundary}, tear {tear:?}");
        }
    }
}

#[test]
fn a_damaged_quad_loses_only_its_own_record() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    for n in 1..=3 {
        save(&mut s, &mut f, &list(6, n)).unwrap();
    }
    for record in 0..3 {
        for q in 0..quads(6) {
            let at = record * quads(6) + q;
            let expect = list(6, if record == 2 { 2 } else { 3 });
            let mut corrupt = f.clone();
            corrupt.raw(0, at).unwrap()[1] ^= 0x40;
            let mut unreadable = f.clone();
            unreadable.make_unreadable(0, at);
            for flash in [&mut corrupt, &mut unreadable] {
                let mut s = recover(flash);
                assert_eq!(s.value(), &expect, "record {record}, quad {q}");
                assert!(s.damaged() > 0);
                // Even the value recovered is written again, over whatever could not be read.
                save(&mut s, flash, &expect).unwrap();
                assert_eq!(recover(flash).value(), &expect);
            }
        }
    }
}

#[test]
fn a_record_unreadable_at_one_boot_never_outranks_a_later_write() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, &list(6, 1)).unwrap();
    save(&mut s, &mut f, &list(6, 2)).unwrap();
    f.raw(0, quads(6)).unwrap()[0] ^= 1;
    let mut s = recover(&mut f);
    assert_eq!(s.value(), &list(6, 1));
    f.raw(0, quads(6)).unwrap()[0] ^= 1;
    save(&mut s, &mut f, &list(6, 3)).unwrap();
    assert_eq!(recover(&mut f).value(), &list(6, 3));
}

#[test]
fn a_flash_error_fails_only_that_write() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = recover(&mut f);
    save(&mut s, &mut f, &list(6, 1)).unwrap();
    for boundary in 1..=u64::from(quads(6)) {
        let mut flash = f.clone();
        let mut s = recover(&mut flash);
        save(&mut s, &mut flash, &list(6, 2)).unwrap();
        flash.fail_after(boundary);
        assert!(save(&mut s, &mut flash, &list(6, 3)).is_err());
        assert_eq!(s.value(), &list(6, 2));
        save(&mut s, &mut flash, &list(6, 3)).unwrap();
        assert_eq!(recover(&mut flash).value(), &list(6, 3));
        assert_eq!(flash.reprograms(), 0);
    }
}

#[test]
fn a_save_fails_if_any_of_its_quad_words_reads_back_wrong() {
    for q in 0..quads(6) {
        let mut f = FakeFlash::new(2, 1);
        let mut s = recover(&mut f);
        save(&mut s, &mut f, &list(6, 1)).unwrap();
        let mut w = s.begin(&list(6, 2)).unwrap();
        for _ in 0..quads(6) {
            assert_eq!(w.step(&mut s, &mut f), Ok(false));
        }
        f.make_unreadable(0, quads(6) + q);
        let failed = (0..quads(6)).find_map(|_| w.step(&mut s, &mut f).err());
        assert_eq!(failed, Some(Error::Verify), "quad {q}");
        assert_eq!(s.value(), &list(6, 1));
    }
}

#[test]
fn a_page_of_someone_else_s_is_no_alarms_and_stays_writable() {
    let mut f = FakeFlash::new(2, 1);
    f.fill(0, 0x5A);
    f.fill(1, 0);
    let mut s = recover(&mut f);
    assert!(s.value().is_empty() && s.selected().is_none());
    save(&mut s, &mut f, &list(4, 1)).unwrap();
    let got = recover(&mut f);
    assert_eq!((got.value(), got.damaged()), (&list(4, 1), 0));
}

/// The record at the start of page 0 with `mutate` applied and its CRC made good.
fn forged(f: &FakeFlash, count: u16, mutate: impl FnOnce(&mut [u8])) -> FakeFlash {
    let mut f = f.clone();
    let body = usize::from(quads(count) - 1) * 16;
    let mut b: Vec<u8> = (0..quads(count)).flat_map(|q| *f.raw(0, q).unwrap()).collect();
    mutate(&mut b[..body]);
    let crc = crc32(&b[..body]);
    b[body + 8..body + 12].copy_from_slice(&crc.to_le_bytes());
    b[body + 12..].copy_from_slice(&(!crc).to_le_bytes());
    for (q, quad) in (0..).zip(b.as_chunks::<16>().0) {
        f.raw(0, q).unwrap().copy_from_slice(quad);
    }
    f
}

#[test]
fn fields_out_of_range_with_a_valid_crc_are_rejected() {
    let mut f = FakeFlash::new(2, 1);
    let mut value = Alarms::new();
    value.set(Alarm::new(6, 30, Days::ONCE).unwrap());
    value.set(Alarm::new(7, 0, Days::WEEKDAYS).unwrap());
    save(&mut recover(&mut f), &mut f, &value).unwrap();
    assert_eq!(recover(&mut forged(&f, 2, |_| {})).value(), &value);
    // Version, count, minute past the day, on, days, out of order, padding.
    for (offset, byte) in [(4, 2), (6, 1), (7, 255), (17, 0xFF), (18, 2), (19, 0x80), (21, 0), (24, 1)] {
        let mut bad = forged(&f, 2, |b| b[offset] = byte);
        assert!(recover(&mut bad).value().is_empty(), "byte {offset}");
    }
}

#[test]
fn golden_record_has_a_stable_byte_envelope() {
    let mut f = FakeFlash::new(2, 1);
    let mut value = Alarms::new();
    value.set(Alarm::new(7, 0, Days::WEEKDAYS).unwrap());
    value.set(Alarm { on: false, ..Alarm::new(6, 30, Days::ONCE).unwrap() });
    save(&mut recover(&mut f), &mut f, &value).unwrap();
    assert_eq!(f.raw(0, 0).unwrap(), b"WRAL\x01\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    assert_eq!(f.raw(0, 1).unwrap(), b"\x86\x01\x00\x00\xA4\x01\x01\x1F\x00\x00\x00\x00\x00\x00\x00\x00");
    let crc = crc32(&[*f.raw(0, 0).unwrap(), *f.raw(0, 1).unwrap()].concat());
    let mut tail = *b"SETDONE!\0\0\0\0\0\0\0\0";
    tail[8..12].copy_from_slice(&crc.to_le_bytes());
    tail[12..].copy_from_slice(&(!crc).to_le_bytes());
    assert_eq!(f.raw(0, 2).unwrap(), &tail);
}
