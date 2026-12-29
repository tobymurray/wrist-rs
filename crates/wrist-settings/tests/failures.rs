use std::fmt::Write as _;

use wrist_flash::nor::fake::{FakeError, FakeFlash, Tear};
use wrist_flash::plan::crc32;
use wrist_settings::failures::{Failures, Store, Text, RECORD_QUADS, SLOTS, TEXT};
use wrist_settings::Error;

const BYTES: usize = RECORD_QUADS as usize * 16;

fn text(s: &str) -> Text {
    let mut t = Text::EMPTY;
    t.write_str(s).unwrap();
    t
}

fn add(s: &mut Store, f: &mut FakeFlash, count: u32, last: &str) -> Result<(), Error<FakeError>> {
    let mut w = s.begin(count, 1_798_000_000, text(last));
    while !w.step(s, f)? {}
    Ok(())
}

fn read(f: &mut FakeFlash) -> (u32, String) {
    let s = Store::recover(f);
    (s.value().count, s.value().last.as_str().to_owned())
}

/// Record 0 of page 0 with `change` made to it, under a CRC that is right.
fn rewritten(f: &FakeFlash, change: impl FnOnce(&mut [u8; BYTES])) -> FakeFlash {
    let mut f = f.clone();
    let mut b = [0; BYTES];
    for (q, quad) in (0..RECORD_QUADS).zip(b.as_chunks_mut::<16>().0) {
        quad.copy_from_slice(f.raw(0, q).unwrap());
    }
    change(&mut b);
    let crc = crc32(&b[..BYTES - 16]);
    b[BYTES - 8..BYTES - 4].copy_from_slice(&crc.to_le_bytes());
    b[BYTES - 4..].copy_from_slice(&(!crc).to_le_bytes());
    for (q, quad) in (0..RECORD_QUADS).zip(b.as_chunks::<16>().0) {
        f.raw(0, q).unwrap().copy_from_slice(quad);
    }
    f
}

#[test]
fn the_count_goes_on_and_the_last_is_kept_over_restarts_and_rollovers() {
    let mut f = FakeFlash::new(2, 1);
    assert_eq!(*Store::recover(&mut f).value(), Failures::NONE);
    assert_eq!(f.ops(), 0);
    let mut s = Store::recover(&mut f);
    for n in 1..=u32::from(SLOTS) * 3 {
        add(&mut s, &mut f, 2, &format!("workout {n} not kept")).unwrap();
        assert_eq!(read(&mut f), (2 * n, format!("workout {n} not kept")));
        if n % 50 == 0 {
            s = Store::recover(&mut f);
        }
    }
    assert_eq!(s.value().at, 1_798_000_000);
    assert_eq!(f.reprograms(), 0);
}

#[test]
fn what_is_in_the_way_and_the_failures_are_kept_apart() {
    let mut f = FakeFlash::new(2, 1);
    let mut s = Store::recover(&mut f);
    for at in [Some(0), Some(204_799), None] {
        add(&mut s, &mut f, 1, "one").unwrap();
        let count = s.value().count;
        let mut w = s.begin_in_the_way(at);
        while !w.step(&mut s, &mut f).unwrap() {}
        add(&mut s, &mut f, 1, "two").unwrap();
        s = Store::recover(&mut f);
        assert_eq!((s.value().in_the_way, s.value().count), (at, count + 1));
        assert_eq!((s.value().last.as_str(), s.value().at), ("two", 1_798_000_000));
    }
}

#[test]
fn a_cut_at_any_step_keeps_the_record_before() {
    let mut f = FakeFlash::new(2, 3);
    add(&mut Store::recover(&mut f), &mut f, 1, "one").unwrap();
    for tear in [Tear::Clean, Tear::Partial, Tear::Blank] {
        for boundary in 1..=u64::from(RECORD_QUADS) + 1 {
            let mut f = f.clone();
            let mut s = Store::recover(&mut f);
            f.tear_after(boundary, tear);
            assert!(add(&mut s, &mut f, 1, "two").is_err());
            assert_eq!(s.value().count, 2, "told until a restart");
            f.power_cycle();
            assert_eq!(read(&mut f), (1, "one".to_owned()), "boundary {boundary}, tear {tear:?}");
            add(&mut Store::recover(&mut f), &mut f, 1, "three").unwrap();
            assert_eq!(read(&mut f), (2, "three".to_owned()));
        }
    }
}

#[test]
fn what_something_else_left_there_is_no_record() {
    let mut f = FakeFlash::new(2, 1);
    add(&mut Store::recover(&mut f), &mut f, 1, "one").unwrap();
    assert_eq!(read(&mut rewritten(&f, |_| {})), (1, "one".to_owned()));
    for (at, byte) in [(0, b'X'), (4, 9), (32, 0x1B), (33, b'\n'), (33, 0xFF)] {
        assert_eq!(read(&mut rewritten(&f, |b| b[at] = byte)), (0, String::new()), "byte {at}");
    }
    // Past the text's end nothing is told.
    assert_eq!(read(&mut rewritten(&f, |b| b[36] = 0x1B)), (1, "one".to_owned()));
    f.raw(0, 2).unwrap()[0] ^= 1;
    for page in 0..2 {
        for quad in RECORD_QUADS..wrist_flash::nor::QUADS_PER_PAGE {
            *f.raw(page, quad).unwrap() = [quad.to_le_bytes()[0]; 16];
        }
    }
    let mut s = Store::recover(&mut f);
    assert_eq!(*s.value(), Failures::NONE);
    add(&mut s, &mut f, 1, "first").unwrap();
    assert_eq!(read(&mut f), (1, "first".to_owned()));
}

#[test]
fn a_text_is_cut_to_fit_and_printable() {
    let mut t = text("caf\u{e9}\n");
    write!(t, "{}", "x".repeat(TEXT)).unwrap();
    assert_eq!(t.as_str(), format!("caf??{}", "x".repeat(TEXT - 5)));
    let mut f = FakeFlash::new(2, 1);
    add(&mut Store::recover(&mut f), &mut f, 1, t.as_str()).unwrap();
    assert_eq!(read(&mut f).1, t.as_str());
}
