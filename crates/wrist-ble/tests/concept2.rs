//! PM5 multiplexed notifications against Concept2's Bluetooth field layouts.

use wrist_ble::policy::profile::{self, Contact, Kind, CONCEPT2};
use wrist_ble::profiles::concept2::{Measurement, MULTIPLEXED, SERVICE};
use wrist_ble::BluetoothUuid;

#[test]
fn recognizes_pm5_advertising_and_its_separate_scan_response() {
    use wrist_ble::profiles::concept2::advertised;
    assert!(advertised(Some(b"PM5 431337826 Row"), core::iter::empty()));
    assert!(advertised(
        None,
        core::iter::once(0xCE06_0000_43E5_11E4_916C_0800_200C_9A66_u128.to_le_bytes())
    ));
    assert!(advertised(
        None,
        core::iter::once(0xCE06_0030_43E5_11E4_916C_0800_200C_9A66_u128.to_le_bytes())
    ));
    assert!(!advertised(Some(b"PM50 headphones"), core::iter::empty()));
    assert!(!advertised(None, core::iter::once([0; 16])));
}

#[test]
fn discovers_the_rowing_service_and_multiplexed_characteristic() {
    assert_eq!(SERVICE, BluetoothUuid::from_u128(0xCE06_0030_43E5_11E4_916C_0800_200C_9A66));
    assert_eq!(MULTIPLEXED, BluetoothUuid::from_u128(0xCE06_0080_43E5_11E4_916C_0800_200C_9A66));
    assert_eq!(profile::of(Kind::Concept2).unwrap().subscribe, &[MULTIPLEXED]);
}

#[test]
fn elapsed_and_distance_keep_all_three_bytes_and_their_units() {
    let b = [0x31, 0x56, 0x34, 0x12, 0x98, 0x76, 0x54, 3, 255, 1, 1, 4, 0, 0, 0, 0, 0, 0, 0, 120];
    assert_eq!(
        Measurement::decode(&b),
        Some(Measurement::Status {
            elapsed_cs: 0x12_3456,
            distance_dm: 0x54_7698,
            workout_state: 1,
            rowing_state: 1,
            drag: 120,
        })
    );
    for len in 0..b.len() {
        assert_eq!(Measurement::decode(&b[..len]), None);
    }
}

#[test]
fn pace_contains_average_power_and_optional_heart_rate() {
    // 123.45 seconds, 4 m/s, 24 strokes/min, 150 bpm, 125 s/500m, 180 W average.
    let mut b =
        [0x32, 0x39, 0x30, 0, 0xA0, 0x0F, 24, 150, 0xD4, 0x30, 0, 0, 0, 0, 0, 0, 0, 180, 0, 0];
    assert_eq!(
        Measurement::decode(&b),
        Some(Measurement::Pace {
            elapsed_cs: 12_345,
            speed_mm_s: 4000,
            strokes_min: 24,
            heart_rate: Some(150),
            pace_cs: 12_500,
            average_watts: 180,
        })
    );
    let reading = (CONCEPT2.parse)(&b).unwrap();
    assert_eq!((reading.value, reading.contact), (24, Contact::Unsupported));
    b[7] = 255;
    assert!(matches!(Measurement::decode(&b), Some(Measurement::Pace { heart_rate: None, .. })));
    // Without the final machine type.
    assert_eq!(Measurement::decode(&b[..19]), Measurement::decode(&b));
    for len in 0..19 {
        assert_eq!(Measurement::decode(&b[..len]), None);
    }
}

#[test]
fn per_stroke_power_is_distinct_from_average_power() {
    let b = [0x36, 0x39, 0x30, 0, 0x2C, 1, 0, 0, 0x34, 0x12, 0, 0, 0, 0, 0, 0, 0x10, 0x27];
    assert_eq!(
        Measurement::decode(&b),
        Some(Measurement::Stroke { elapsed_cs: 12_345, watts: 300, count: 0x1234 })
    );
    assert_eq!(Measurement::decode(&b[..16]), Measurement::decode(&b));
    assert_eq!((CONCEPT2.parse)(&b), None);
    for len in 0..16 {
        assert_eq!(Measurement::decode(&b[..len]), None);
    }
    assert_eq!(Measurement::decode(&[0x80; 20]), None);
}

#[test]
fn real_pm5_packets_include_a_stopped_row_with_its_last_stroke_rate() {
    // Captured from a PM5 still sending its last stroke rate after rowing stopped.
    let stopped = [0x31, 0xDD, 0x0D, 0, 0x9A, 4, 0, 1, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0x80, 0x99];
    assert_eq!(
        Measurement::decode(&stopped),
        Some(Measurement::Status {
            elapsed_cs: 3549,
            distance_dm: 1178,
            workout_state: 1,
            rowing_state: 0,
            drag: 153,
        })
    );
    let pace = [
        0x32, 0xDD, 0x0D, 0, 0x1E, 0x0E, 0x1B, 255, 0x39, 0x36, 0xDE, 0x3A, 0, 0, 0, 0, 0, 0x66, 0,
        0,
    ];
    assert_eq!(
        Measurement::decode(&pace),
        Some(Measurement::Pace {
            elapsed_cs: 3549,
            speed_mm_s: 3614,
            strokes_min: 27,
            heart_rate: None,
            pace_cs: 13881,
            average_watts: 102,
        })
    );
    let stroke = [0x36, 0x5D, 3, 0, 0x70, 0, 0xAC, 2, 4, 0, 0, 0, 0, 3, 0x18, 0, 0x6D, 0x0A];
    assert_eq!(
        Measurement::decode(&stroke),
        Some(Measurement::Stroke { elapsed_cs: 861, watts: 112, count: 4 })
    );
}

fn status(t: u32, distance_dm: u32, rowing_state: u8) -> Measurement {
    Measurement::Status { elapsed_cs: t, distance_dm, workout_state: 1, rowing_state, drag: 120 }
}

fn pace(t: u32) -> Measurement {
    Measurement::Pace {
        elapsed_cs: t,
        speed_mm_s: 4000,
        strokes_min: 24,
        heart_rate: Some(150),
        pace_cs: 12500,
        average_watts: 180,
    }
}

#[test]
fn held_idle_values_are_zeroed_and_a_silent_link_is_missing() {
    use wrist_ble::profiles::concept2::Stream;
    let mut stream = Stream::EMPTY;
    stream.observe(1000, status(3500, 1178, 1));
    stream.observe(1000, pace(3500));
    stream.observe(1000, Measurement::Stroke { elapsed_cs: 3500, watts: 200, count: 12 });
    let active = stream.sample(2000).unwrap();
    assert_eq!(
        (active.speed_mm_s, active.strokes_min, active.watts),
        (Some(4000), Some(24), Some(200))
    );
    stream.observe(2000, status(3500, 1178, 0));
    // Receiving the same nonzero pace again must not mean rowing resumed.
    stream.observe(2000, pace(3500));
    let idle = stream.sample(3000).unwrap();
    assert_eq!(
        (idle.distance_dm, idle.speed_mm_s, idle.strokes_min, idle.watts, idle.heart_rate),
        (1178, Some(0), Some(0), Some(0), Some(150))
    );
    assert_eq!(stream.sample(7001), None);
}

#[test]
fn a_new_pm5_workout_cannot_reuse_previous_pace_or_power() {
    use wrist_ble::profiles::concept2::Stream;
    let mut stream = Stream::EMPTY;
    stream.observe(1000, status(600, 20, 1));
    stream.observe(1000, pace(600));
    stream.observe(1000, Measurement::Stroke { elapsed_cs: 600, watts: 200, count: 2 });
    stream.observe(2000, status(0, 0, 1));
    let reset = stream.sample(2000).unwrap();
    assert_eq!(
        (reset.distance_dm, reset.speed_mm_s, reset.strokes_min, reset.watts),
        (0, None, None, None)
    );
}

#[test]
fn repeated_status_time_keeps_current_pace_and_power() {
    use wrist_ble::profiles::concept2::{Sample, Stream};
    let mut stream = Stream::EMPTY;
    stream.observe(1000, status(600, 20, 1));
    stream.observe(1000, pace(600));
    stream.observe(1000, Measurement::Stroke { elapsed_cs: 600, watts: 200, count: 2 });
    stream.observe(2000, status(600, 20, 1));
    assert_eq!(
        stream.sample(2000),
        Some(Sample {
            elapsed_cs: 600,
            distance_dm: 20,
            speed_mm_s: Some(4000),
            strokes_min: Some(24),
            watts: Some(200),
            heart_rate: Some(150),
        })
    );
}

#[test]
fn pace_and_power_require_both_recent_reception_and_matching_workout_time() {
    use wrist_ble::profiles::concept2::{Sample, Stream};
    // Neither a fresh reception nor a matching workout time revives a reading the other rules out.
    for (now, received, pace_time, stroke_time, valid) in [
        (10_000, 5_000, 10_500, 10_800, true),
        (10_000, 10_000, 9_500, 9_200, true),
        (10_000, 10_000, 10_501, 10_801, false),
        (10_000, 10_000, 9_499, 9_199, false),
    ] {
        let mut stream = Stream::EMPTY;
        stream.observe(now, status(10_000, 100, 1));
        stream.observe(received, pace(pace_time));
        stream.observe(
            received,
            Measurement::Stroke { elapsed_cs: stroke_time, watts: 200, count: 2 },
        );
        assert_eq!(
            stream.sample(now),
            Some(Sample {
                elapsed_cs: 10_000,
                distance_dm: 100,
                speed_mm_s: valid.then_some(4000),
                strokes_min: valid.then_some(24),
                watts: valid.then_some(200),
                heart_rate: valid.then_some(150),
            })
        );
    }
    let mut stream = Stream::EMPTY;
    stream.observe(0, pace(10_000));
    stream.observe(0, Measurement::Stroke { elapsed_cs: 10_000, watts: 200, count: 2 });
    for (now, pace_valid, power_valid) in
        [(5_000, true, true), (5_001, false, true), (8_000, false, true), (8_001, false, false)]
    {
        stream.observe(now, status(10_000, 100, 1));
        assert_eq!(
            stream.sample(now),
            Some(Sample {
                elapsed_cs: 10_000,
                distance_dm: 100,
                speed_mm_s: pace_valid.then_some(4000),
                strokes_min: pace_valid.then_some(24),
                watts: power_valid.then_some(200),
                heart_rate: pace_valid.then_some(150),
            })
        );
    }
}
