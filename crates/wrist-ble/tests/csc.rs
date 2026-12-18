//! The CSC Measurement against the CSCS 1.0 field layout, and rates from its running totals.

use wrist_ble::profiles::csc::{crank_estimator, wheel_estimator, Crank, Measurement, Wheel, MAX_LEN};
use wrist_ble::profiles::revolutions::{Estimator, Turning};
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

fn ms(t: u64) -> Instant {
    Instant(t)
}

/// Feeds one crank measurement a second from `t0` s; returns the last answer.
fn crank(e: &mut Estimator, t0: u64, readings: &[(u16, u16)]) -> Turning {
    let mut last = Turning::Unknown;
    for (i, &(revs, event)) in readings.iter().enumerate() {
        last = e.update(u32::from(revs), event, ms((t0 + i as u64) * 1000));
    }
    last
}

fn rpm(t: Turning) -> Option<u16> {
    match t {
        Turning::Rate(r) => Some(r.rpm()),
        _ => None,
    }
}

#[test]
fn cadence_needs_two_revolutions_seen_to_end() {
    let mut e = crank_estimator();
    // The first measurement's revolution ended at an unknown time; the next one times nothing.
    assert_eq!(crank(&mut e, 0, &[(10, 1000), (11, 1768)]), Turning::Unknown);
    // One revolution in 0.75 s (768 ticks) is 80 rpm; three in 2 s is 90.
    assert_eq!(rpm(crank(&mut e, 2, &[(12, 2536)])), Some(80));
    assert_eq!(rpm(crank(&mut e, 3, &[(15, 2536 + 2048)])), Some(90));
    // 5 revolutions in 3670 ticks is 83.7 rpm.
    assert_eq!(rpm(crank(&mut e, 4, &[(20, 4584 + 3670)])), Some(84));
}

#[test]
fn cadence_across_both_wraps() {
    let mut e = crank_estimator();
    crank(&mut e, 0, &[(0xFFFE, 0xFE00), (0xFFFF, 0xFF00)]);
    // Two revolutions later and 1.5 s on: count 1, time wrapped past zero.
    assert_eq!(rpm(crank(&mut e, 2, &[(1, 0xFF00u16.wrapping_add(1536))])), Some(80));
}

#[test]
fn the_rate_holds_between_revolutions_then_stops() {
    let mut e = crank_estimator();
    crank(&mut e, 0, &[(10, 0), (11, 1024), (12, 2048)]);
    // A stopped crank repeats its last measurement: the rate holds, then is a stop.
    assert_eq!(rpm(crank(&mut e, 3, &[(12, 2048), (12, 2048), (12, 2048)])), Some(60));
    assert_eq!(crank(&mut e, 6, &[(12, 2048)]), Turning::Stopped);
}

#[test]
fn a_sensor_silent_at_rest_reads_stopped() {
    let mut e = crank_estimator();
    crank(&mut e, 0, &[(10, 0), (11, 1024), (12, 2048)]);
    assert_eq!(rpm(e.at(ms(5999))), Some(60));
    assert_eq!(e.at(ms(6000)), Turning::Stopped);
}

#[test]
fn a_slow_steady_crank_is_not_stopped() {
    // 16 rpm is a revolution every 3840 ticks, seen 3 or 4 s apart by a sensor that sends
    // each second.
    let mut e = crank_estimator();
    for i in 0..60u16 {
        let n = (i * 4 + 3) / 15;
        let t = crank(&mut e, u64::from(i), &[(100 + n, n * 3840)]);
        assert!(i < 7 || rpm(t) == Some(16), "{i} s: {t:?}");
    }
}

#[test]
fn lost_measurements_still_give_a_rate() {
    let mut e = crank_estimator();
    crank(&mut e, 0, &[(100, 0), (102, 1365)]);
    // 90 rpm, with the measurements between 3 and 7 s lost.
    assert_eq!(rpm(crank(&mut e, 2, &[(103, 2048)])), Some(90));
    assert_eq!(rpm(crank(&mut e, 8, &[(112, 8192)])), Some(90));
}

#[test]
fn a_restart_stays_stopped_until_its_second_revolution() {
    let mut e = crank_estimator();
    crank(&mut e, 0, &[(10, 0), (11, 683), (12, 1366)]);
    assert_eq!(crank(&mut e, 7, &[(12, 1366)]), Turning::Stopped);
    // The first revolution after 11 s of rest is no rate, however often it is sent.
    assert_eq!(crank(&mut e, 13, &[(13, 13654), (13, 13654)]), Turning::Stopped);
    assert_eq!(rpm(crank(&mut e, 15, &[(14, 15702)])), Some(30));
}

#[test]
fn a_stop_longer_than_a_wrap_gives_no_false_rate() {
    let mut e = crank_estimator();
    crank(&mut e, 0, &[(499, 9000), (500, 10000)]);
    // 70 s at a light, then a revolution 0.8 s after setting off: its event time has wrapped
    // to 6944 ticks after the last, which as a pair would read 9 rpm.
    let stopped = [(500, 10000); 70];
    assert_eq!(crank(&mut e, 2, &stopped), Turning::Stopped);
    let after = u16::try_from((10_000 + 70 * 1024 + 800) % 0x1_0000).unwrap();
    assert_eq!(crank(&mut e, 72, &[(501, after)]), Turning::Stopped);
    assert_eq!(rpm(crank(&mut e, 73, &[(502, after + 768)])), Some(80));
    // A stop just past one wrap would read as a fast revolution.
    let mut e = crank_estimator();
    crank(&mut e, 0, &[(499, 9000), (500, 10000)]);
    assert_eq!(crank(&mut e, 66, &[(501, 10000 + 1536)]), Turning::Stopped);
}

#[test]
fn an_idle_sensor_found_mid_wrap_gives_no_false_rate() {
    let mut e = crank_estimator();
    // Its last revolution ended minutes before the link; pedalling starts at once.
    assert_eq!(crank(&mut e, 0, &[(500, 10000), (501, 30000)]), Turning::Unknown);
    assert_eq!(rpm(crank(&mut e, 2, &[(502, 30768)])), Some(80));
    // Found at rest, it reads stopped, and stays so through its first revolution.
    let mut e = crank_estimator();
    assert_eq!(crank(&mut e, 0, &[(500, 10000); 5]), Turning::Stopped);
    assert_eq!(crank(&mut e, 5, &[(501, 30000)]), Turning::Stopped);
}

#[test]
fn speed_from_the_wheel() {
    // A 2105 mm wheel, 4 revolutions in 1 s: 8420 mm/s.
    let mut w = wheel_estimator();
    w.update(96, 0xFC00, ms(0));
    w.update(100, 0, ms(1000));
    let Turning::Rate(r) = w.update(104, 1024, ms(2000)) else { panic!() };
    assert_eq!(r.mm_per_s(2105), 8420);
    // 3 revolutions in 0.5 s.
    let Turning::Rate(r) = w.update(107, 1536, ms(2500)) else { panic!() };
    assert_eq!(r.mm_per_s(2105), 12_630);
}

#[test]
fn a_wheel_total_set_mid_ride_counts_on_from_the_new_one() {
    let mut w = wheel_estimator();
    w.update(98, 0, ms(0));
    w.update(100, 1024, ms(1000));
    // Set Cumulative Value, which moves the total and no event time.
    assert_eq!(w.update(50_000, 1024, ms(1500)), Turning::Unknown);
    let Turning::Rate(r) = w.update(50_002, 2048, ms(2000)) else { panic!() };
    assert_eq!(r.mm_per_s(2105), 4210);
}

#[test]
fn a_jump_or_a_wheel_rolled_back_gives_no_rate() {
    let mut w = wheel_estimator();
    for (revs, event, t) in [(100, 0, 0), (101, 1024, 1000), (102, 2048, 2000)] {
        w.update(revs, event, ms(t));
    }
    assert_eq!(w.update(100, 3072, ms(3000)), Turning::Unknown);
    assert_eq!(w.update(100, 3072, ms(3500)), Turning::Unknown);
    let Turning::Rate(r) = w.update(101, 4096, ms(4000)) else { panic!() };
    assert_eq!(r.mm_per_s(2105), 2105);
    // A total that jumps forward with a revolution is no rate either.
    assert_eq!(w.update(60_000, 4608, ms(4500)), Turning::Unknown);
    let Turning::Rate(r) = w.update(60_001, 5632, ms(5500)) else { panic!() };
    assert_eq!(r.mm_per_s(2105), 2105);
}

#[test]
fn one_revolution_in_exactly_the_stall_is_turning() {
    let mut e = crank_estimator();
    crank(&mut e, 0, &[(10, 0)]);
    assert_eq!(e.update(11, 4096, ms(4000)), Turning::Stopped);
    assert_eq!(rpm(e.update(12, 8192, ms(8000))), Some(15));
    assert_eq!(e.update(13, 12_289, ms(12_000)), Turning::Stopped);
}

#[test]
fn a_coast_ended_by_two_revolutions_at_once_is_a_stop() {
    let mut e = crank_estimator();
    crank(&mut e, 0, &[(10, 0), (11, 683), (12, 1366)]);
    // Coasting with the crank still, then two revolutions in one measurement: averaged over
    // the coast they read 22 rpm.
    assert_eq!(crank(&mut e, 3, &[(12, 1366); 4]), Turning::Stopped);
    assert_eq!(crank(&mut e, 7, &[(14, 7066)]), Turning::Stopped);
    assert_eq!(rpm(crank(&mut e, 8, &[(16, 8432)])), Some(90));
}

#[test]
fn a_late_measurement_is_no_stop_when_its_revolution_was_not() {
    let mut e = crank_estimator();
    e.update(10, 0, ms(0));
    e.update(11, 3413, ms(3500));
    assert_eq!(rpm(e.update(12, 6826, ms(7000))), Some(18));
    // A measurement taken before the next revolution ended, delivered late.
    assert_eq!(e.update(12, 6826, ms(11_000)), Turning::Stopped);
    assert_eq!(rpm(e.update(13, 10_240, ms(11_100))), Some(18));
    // Two revolutions in one measurement, long after the stop.
    assert_eq!(rpm(e.update(15, 17_066, ms(17_900))), Some(18));
}

#[test]
fn a_late_measurement_then_two_revolutions_is_no_stop() {
    let mut e = crank_estimator();
    e.update(10, 0, ms(0));
    e.update(11, 1536, ms(1600));
    assert_eq!(rpm(e.update(12, 3072, ms(3100))), Some(40));
    // A measurement delayed past the stall, then two revolutions in 3 s: no room for a stop.
    assert_eq!(e.update(12, 3072, ms(7150)), Turning::Stopped);
    assert_eq!(rpm(e.update(14, 6144, ms(7160))), Some(40));
}

#[test]
fn a_slow_crank_with_lost_measurements_is_no_stop() {
    let mut e = crank_estimator();
    e.update(10, 0, ms(0));
    e.update(11, 3072, ms(3100));
    assert_eq!(rpm(e.update(12, 6144, ms(6100))), Some(20));
    e.update(12, 6144, ms(7100));
    // 20 rpm, with the measurements after 7 s lost.
    assert_eq!(rpm(e.update(14, 12_288, ms(12_100))), Some(20));
}

#[test]
fn a_pair_whose_event_time_may_have_wrapped_is_no_rate() {
    let mut e = crank_estimator();
    // A revolution that ended at 8 s, received at 40 s.
    e.update(100, 0, ms(0));
    e.update(101, 8192, ms(40_000));
    // Two revolutions 64.5 s of event time later, received 32.5 s on: wrapped, they read 240 rpm.
    assert!(!matches!(e.update(103, 8704, ms(72_500)), Turning::Rate(_)));
}

#[test]
fn a_crank_faster_than_any_rider_is_a_jump() {
    let mut e = crank_estimator();
    e.update(0, 0, ms(0));
    e.update(100, 3072, ms(3000));
    // 100 revolutions in 3 s is 2000 rpm; one more is a jump.
    assert_eq!(rpm(e.update(200, 6144, ms(6000))), Some(2000));
    assert_eq!(e.update(301, 9216, ms(9000)), Turning::Unknown);
}

#[test]
fn a_trainer_roller_gives_a_speed() {
    // A 94 mm roller turning 88 times a second, 5280 rpm.
    let mut w = wheel_estimator();
    w.update(0, 0, ms(0));
    w.update(88, 1024, ms(1000));
    let Turning::Rate(r) = w.update(176, 2048, ms(2000)) else { panic!() };
    assert_eq!(r.mm_per_s(94), 8272);
}
