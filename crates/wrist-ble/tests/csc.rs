//! The CSC Measurement against the CSCS 1.0 field layout, and rates from two of them.

use wrist_ble::profiles::csc::{Crank, Measurement, Wheel, MAX_LEN};

#[test]
fn crank_alone() {
    // Flags 0x02: crank data; 291 revolutions; last at 0x8000 / 1024 s = 32 s.
    let m = Measurement::decode(&[0x02, 0x23, 0x01, 0x00, 0x80]).unwrap();
    assert_eq!(m.wheel, None);
    assert_eq!(m.crank, Some(Crank { revolutions: 291, last_event: 0x8000 }));
}

#[test]
fn wheel_and_crank() {
    // Flags 0x03: 70000 wheel revolutions at 0x0400, then 12 crank revolutions at 0x0200.
    let b = [0x03, 0x70, 0x11, 0x01, 0x00, 0x00, 0x04, 0x0C, 0x00, 0x00, 0x02];
    let m = Measurement::decode(&b).unwrap();
    assert_eq!(m.wheel, Some(Wheel { revolutions: 70_000, last_event: 0x0400 }));
    assert_eq!(m.crank, Some(Crank { revolutions: 12, last_event: 0x0200 }));
}

#[test]
fn too_short_for_its_flags_is_refused() {
    assert_eq!(Measurement::decode(&[]), None);
    assert_eq!(Measurement::decode(&[0x01, 1, 2, 3, 4, 5]), None);
    assert_eq!(Measurement::decode(&[0x02, 1, 2, 3]), None);
    assert_eq!(Measurement::decode(&[0x03, 1, 2, 3, 4, 5, 6, 7, 8, 9]), None);
    // Nothing flagged is a measurement with nothing in it, and trailing bytes are ignored.
    assert_eq!(Measurement::decode(&[0x00]), Some(Measurement { wheel: None, crank: None }));
    assert!(Measurement::decode(&[0x02, 1, 0, 0, 4, 0xFF]).unwrap().crank.is_some());
}

#[test]
fn encode_round_trips() {
    let mut out = [0u8; MAX_LEN];
    for b in [
        &[0x02, 0x23, 0x01, 0x00, 0x80][..],
        &[0x01, 0x70, 0x11, 0x01, 0x00, 0x00, 0x04],
        &[0x03, 0x70, 0x11, 0x01, 0x00, 0x00, 0x04, 0x0C, 0x00, 0x00, 0x02],
        &[0x00],
    ] {
        let n = Measurement::decode(b).unwrap().encode(&mut out);
        assert_eq!(&out[..n], b);
    }
    let both = Measurement::decode(&[0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(both.encode(&mut [0u8; MAX_LEN - 1]), 0);
}

#[test]
fn cadence_from_two_measurements() {
    // One revolution in 0.75 s (768 ticks) is 80 rpm; three in 2 s is 90.
    let a = Crank { revolutions: 10, last_event: 1000 };
    assert_eq!(Crank { revolutions: 11, last_event: 1768 }.rpm_since(a), Some(80));
    assert_eq!(Crank { revolutions: 13, last_event: 3048 }.rpm_since(a), Some(90));
    // 7 revolutions in 5 s is 84 exactly; in 5.01 s it rounds to 84 too.
    assert_eq!(Crank { revolutions: 17, last_event: 1000 + 5 * 1024 }.rpm_since(a), Some(84));
    assert_eq!(Crank { revolutions: 17, last_event: 1000 + 5130 }.rpm_since(a), Some(84));
}

#[test]
fn cadence_across_both_wraps() {
    let a = Crank { revolutions: 0xFFFF, last_event: 0xFF00 };
    // Two revolutions later and 1.5 s on: count 1, time wrapped past zero.
    let b = Crank { revolutions: 1, last_event: 0xFF00u16.wrapping_add(1536) };
    assert_eq!(b.rpm_since(a), Some(80));
}

#[test]
fn no_new_revolution_gives_no_cadence() {
    let a = Crank { revolutions: 40, last_event: 5000 };
    // A stopped crank repeats its last event.
    assert_eq!(a.rpm_since(a), None);
    // A count that moved with no time, or time with no count, is no reading either.
    assert_eq!(Crank { revolutions: 41, last_event: 5000 }.rpm_since(a), None);
    assert_eq!(Crank { revolutions: 40, last_event: 6000 }.rpm_since(a), None);
}

#[test]
fn speed_from_two_measurements() {
    // A 2105 mm wheel (700x25c), 4 revolutions in 1 s: 8420 mm/s, 30.3 km/h.
    let a = Wheel { revolutions: 100, last_event: 0 };
    assert_eq!(Wheel { revolutions: 104, last_event: 1024 }.mm_per_s_since(a, 2105), Some(8420));
    // Across the count's wrap, 3 revolutions in 0.5 s.
    let w = Wheel { revolutions: u32::MAX - 1, last_event: 0xFE00 };
    assert_eq!(Wheel { revolutions: 1, last_event: 0xFE00u16.wrapping_add(512) }.mm_per_s_since(w, 2105), Some(12_630));
    assert_eq!(a.mm_per_s_since(a, 2105), None);
}
