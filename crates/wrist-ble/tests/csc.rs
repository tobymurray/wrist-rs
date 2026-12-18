//! The CSC Measurement against the CSCS 1.0 field layout, and rates from its running totals.

use wrist_ble::profiles::csc::{crank_counter, wheel_counter, Crank, Measurement, Wheel, MAX_LEN};
use wrist_ble::profiles::revolutions::{Counter, Turning};
use wrist_ble::Instant;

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

fn secs(s: u64) -> Instant {
    Instant(s * 1000)
}

/// Feeds one crank measurement a second from `t0`; returns the last answer.
fn crank(c: &mut Counter, t0: u64, readings: &[(u16, u16)]) -> Turning {
    let mut last = Turning::Unknown;
    for (i, &(revs, event)) in readings.iter().enumerate() {
        last = c.update(u32::from(revs), event, secs(t0 + i as u64));
    }
    last
}

fn rpm(t: Turning) -> Option<u16> {
    match t {
        Turning::Rate(r) => r.rpm(),
        _ => None,
    }
}

#[test]
fn cadence_needs_two_revolutions_seen_to_end() {
    let mut c = crank_counter();
    // The first measurement's revolution ended at an unknown time; the next one times nothing.
    assert_eq!(crank(&mut c, 0, &[(10, 1000), (11, 1768)]), Turning::Unknown);
    // One revolution in 0.75 s (768 ticks) is 80 rpm; three in 2 s is 90.
    assert_eq!(rpm(crank(&mut c, 2, &[(12, 2536)])), Some(80));
    assert_eq!(rpm(crank(&mut c, 3, &[(15, 2536 + 2048)])), Some(90));
    // 7 revolutions in 5.01 s rounds to 84; in 5 s it is 84 exactly.
    assert_eq!(rpm(crank(&mut c, 4, &[(22, 4584 + 5130)])), Some(84));
    assert_eq!(rpm(crank(&mut c, 5, &[(29, 4584 + 5130 + 5 * 1024)])), Some(84));
}

#[test]
fn cadence_across_both_wraps() {
    let mut c = crank_counter();
    crank(&mut c, 0, &[(0xFFFE, 0xFE00), (0xFFFF, 0xFF00)]);
    // Two revolutions later and 1.5 s on: count 1, time wrapped past zero.
    assert_eq!(rpm(crank(&mut c, 2, &[(1, 0xFF00u16.wrapping_add(1536))])), Some(80));
}

#[test]
fn the_rate_holds_between_revolutions_then_stops() {
    let mut c = crank_counter();
    crank(&mut c, 0, &[(10, 0), (11, 1024), (12, 2048)]);
    // A stopped crank repeats its last measurement: the rate holds, then is a stop.
    assert_eq!(rpm(crank(&mut c, 3, &[(12, 2048), (12, 2048), (12, 2048)])), Some(60));
    assert_eq!(crank(&mut c, 6, &[(12, 2048)]), Turning::Stopped);
    // A count that moved with no time is no revolution.
    assert_eq!(crank(&mut c, 7, &[(13, 2048)]), Turning::Stopped);
}

#[test]
fn a_stop_longer_than_a_wrap_gives_no_false_rate() {
    let mut c = crank_counter();
    crank(&mut c, 0, &[(499, 9000), (500, 10000)]);
    // 70 s at a light, then a revolution 0.8 s after setting off: its event time has wrapped
    // to 7040 ticks after the last, which as a pair would read 9 rpm.
    let stopped = [(500, 10000); 70];
    assert_eq!(crank(&mut c, 2, &stopped), Turning::Stopped);
    let after = u16::try_from((10_000 + 70 * 1024 + 800) % 0x1_0000).unwrap();
    assert_eq!(crank(&mut c, 72, &[(501, after)]), Turning::Stopped);
    assert_eq!(rpm(crank(&mut c, 73, &[(502, after + 768)])), Some(80));
}

#[test]
fn an_idle_sensor_found_mid_wrap_gives_no_false_rate() {
    let mut c = crank_counter();
    // Its last revolution ended minutes before the link; pedalling starts at once.
    assert_eq!(crank(&mut c, 0, &[(500, 10000), (501, 30000)]), Turning::Unknown);
    assert_eq!(rpm(crank(&mut c, 2, &[(502, 30768)])), Some(80));
}

#[test]
fn speed_from_the_wheel() {
    // A 2105 mm wheel, 4 revolutions in 1 s: 8420 mm/s.
    let mut w = wheel_counter();
    w.update(99, 0xFE00 - 1024, secs(0));
    w.update(u32::MAX - 1, 0xFE00, secs(1));
    let Turning::Rate(r) = w.update(1, 0xFE00u16.wrapping_add(512), secs(2)) else { panic!() };
    // Across the count's wrap, 3 revolutions in 0.5 s.
    assert_eq!(r.mm_per_s(2105), Some(12_630));
    let mut w = wheel_counter();
    w.update(96, 0xFC00, secs(0));
    w.update(100, 0, secs(1));
    let Turning::Rate(r) = w.update(104, 1024, secs(2)) else { panic!() };
    assert_eq!(r.mm_per_s(2105), Some(8420));
}
