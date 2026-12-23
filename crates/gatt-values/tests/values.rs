use gatt_values::battery::{self, Level};
use gatt_values::current_time::{
    AdjustReason, CurrentTime, DateTime, DstOffset, Invalid, LocalTimeInformation, TimeZone,
    Weekday,
};
use proptest::prelude::*;

/// Days since 1970-01-01 (Hinnant, "chrono-Compatible Low-Level Date Algorithms").
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// 1 Monday to 7 Sunday; 1970-01-01 was a Thursday.
fn weekday_of(year: u16, month: u8, day: u8) -> u8 {
    let d = days_from_civil(year.into(), month.into(), day.into());
    u8::try_from((d + 3).rem_euclid(7) + 1).unwrap()
}

fn exists(year: u16, month: u8, day: u8) -> bool {
    (1..=12).contains(&month) && day >= 1 && {
        let (y, m, d) = civil_from_days(days_from_civil(year.into(), month.into(), day.into()));
        (y, m, d) == (year.into(), month.into(), day.into())
    }
}

#[test]
fn a_level_is_at_most_a_hundred_percent() {
    for byte in 0..=u8::MAX {
        let level = Level::try_from(&[byte][..]);
        if byte <= 100 {
            assert_eq!(level.map(<[u8; 1]>::from), Ok([byte]));
        } else {
            assert_eq!(level, Err(battery::Invalid::OutOfRange));
        }
        assert_eq!(Level::new(byte).map(Level::percent), (byte <= 100).then_some(byte));
    }
    assert_eq!(Level::try_from(&[][..]), Err(battery::Invalid::Length));
    assert_eq!(Level::try_from(&[50, 0][..]), Err(battery::Invalid::Length));
}

#[test]
fn local_time_information_takes_the_values_cts_defines_and_gives_them_back() {
    for zone in i8::MIN..=i8::MAX {
        for dst in 0..=u8::MAX {
            let bytes = [zone.to_le_bytes()[0], dst];
            let zone_ok = zone == -128 || (-48..=56).contains(&zone);
            let dst_ok = matches!(dst, 0 | 2 | 4 | 8 | 255);
            match LocalTimeInformation::try_from(&bytes[..]) {
                Ok(l) => {
                    assert!(zone_ok && dst_ok, "{bytes:?}");
                    assert_eq!(<[u8; 2]>::from(l), bytes);
                    assert_eq!(l.zone.map(TimeZone::quarter_hours), (zone != -128).then_some(zone));
                    assert_eq!(l.dst.map(|d| d as u8), (dst != 255).then_some(dst));
                }
                Err(e) => assert!(!(zone_ok && dst_ok) && e == Invalid::Field, "{bytes:?}"),
            }
        }
    }
    assert_eq!(LocalTimeInformation::try_from(&[0][..]), Err(Invalid::Length));
    assert_eq!(LocalTimeInformation::try_from(&[0, 0, 0][..]), Err(Invalid::Length));
}

#[test]
fn the_offset_from_utc_adds_daylight_saving_to_the_zone() {
    let local = |zone, dst| LocalTimeInformation { zone: TimeZone::new(zone), dst };
    assert_eq!(local(-20, Some(DstOffset::Daylight)).utc_offset_minutes(), Some(-240));
    assert_eq!(local(22, Some(DstOffset::HalfHour)).utc_offset_minutes(), Some(360));
    assert_eq!(local(56, Some(DstOffset::DoubleDaylight)).utc_offset_minutes(), Some(960));
    assert_eq!(local(0, None).utc_offset_minutes(), None);
    assert_eq!(
        LocalTimeInformation { zone: None, dst: Some(DstOffset::Standard) }.utc_offset_minutes(),
        None
    );
}

#[test]
fn every_day_from_1582_to_9999_has_its_weekday() {
    let mut day = days_from_civil(1582, 1, 1);
    while let (y @ ..=9999, m, d) = civil_from_days(day) {
        let (y, m, d) =
            (u16::try_from(y).unwrap(), u8::try_from(m).unwrap(), u8::try_from(d).unwrap());
        let time = DateTime::new(y, m, d, 0, 0, 0).unwrap();
        assert_eq!(time.weekday() as u8, weekday_of(y, m, d), "{y}-{m}-{d}");
        day += 1;
    }
}

#[test]
fn a_date_is_taken_only_if_it_exists() {
    for year in 1570..10010 {
        for month in 0..=13 {
            for day in 0..=32 {
                let valid = (1582..=9999).contains(&year) && exists(year, month, day);
                assert_eq!(
                    DateTime::new(year, month, day, 0, 0, 0).is_some(),
                    valid,
                    "{year}-{month}-{day}"
                );
            }
        }
    }
}

#[test]
fn reasons_combine_and_reserved_bits_are_dropped() {
    let both = AdjustReason::MANUAL | AdjustReason::TIME_ZONE;
    assert_eq!(both.bits(), 0x05);
    assert!(both.contains(AdjustReason::MANUAL) && both.contains(AdjustReason::TIME_ZONE));
    assert!(!both.contains(AdjustReason::DST));
    assert!(both.contains(AdjustReason::NONE));
    assert_eq!(AdjustReason::DST | AdjustReason::DST, AdjustReason::DST);
    assert_eq!(AdjustReason::from_bits_truncate(0xFF).bits(), 0x0F);
    assert_eq!(AdjustReason::default(), AdjustReason::NONE);
}

#[test]
fn a_weekday_written_is_unknown_or_the_dates_own() {
    let on = |weekday| {
        CurrentTime::try_from(&[0xEA, 0x07, 12, 25, 8, 0, 0, weekday, 0, 0][..])
            .map(|c| c.time.weekday())
    };
    assert_eq!(on(0), Ok(Weekday::Friday));
    assert_eq!(on(Weekday::Friday as u8), Ok(Weekday::Friday));
    for wrong in (1..=8).filter(|&w| w != Weekday::Friday as u8) {
        assert_eq!(on(wrong), Err(Invalid::Field));
    }
}

#[test]
fn a_known_date_falls_on_its_weekday() {
    let christmas = DateTime::new(2026, 12, 25, 0, 0, 0).unwrap();
    assert_eq!(christmas.weekday(), Weekday::Friday);
    assert_eq!(DateTime::new(2000, 2, 29, 0, 0, 0).map(DateTime::weekday), Some(Weekday::Tuesday));
    assert_eq!(DateTime::new(1900, 2, 29, 0, 0, 0), None);
}

#[test]
fn a_time_is_taken_only_if_it_exists() {
    for hour in 0..=25 {
        for minute in 0..=61 {
            for second in 0..=61 {
                let valid = hour < 24 && minute < 60 && second < 60;
                let time = DateTime::new(2026, 12, 23, hour, minute, second);
                assert_eq!(
                    time.map(|t| (t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second())),
                    valid.then_some((2026, 12, 23, hour, minute, second)),
                    "{hour}:{minute}:{second}"
                );
            }
        }
    }
}

#[test]
fn a_date_not_known_is_told_from_one_out_of_range() {
    assert_eq!(CurrentTime::try_from(&CurrentTime::UNKNOWN_BYTES[..]), Err(Invalid::Unknown));
    for [lo, hi, month, day] in [[0, 0, 2, 29], [0xEA, 0x07, 0, 31], [0xEA, 0x07, 2, 0]] {
        let bytes = [lo, hi, month, day, 23, 59, 59, 7, 0, 0];
        assert_eq!(CurrentTime::try_from(&bytes[..]), Err(Invalid::Unknown), "{bytes:?}");
    }
    for [lo, hi, month, day, hour, minute, second, weekday] in
        [[0, 0, 2, 30, 0, 0, 0, 0], [0, 0, 0, 0, 0, 0, 0, 8]]
    {
        let bytes = [lo, hi, month, day, hour, minute, second, weekday, 0, 0];
        assert_eq!(CurrentTime::try_from(&bytes[..]), Err(Invalid::Field), "{bytes:?}");
    }
}

proptest! {
    #[test]
    fn current_time_is_read_back_as_written_with_its_weekday(
        year in prop_oneof![1 => Just(0u16), 9 => 1570u16..10010],
        month in 0u8..=13,
        day in 0u8..=32,
        hour in 0u8..=25,
        minute in 0u8..=61,
        second in 0u8..=61,
        weekday in 0u8..=8,
        known in any::<bool>(),
        fractions256 in any::<u8>(),
        reason in any::<u8>(),
    ) {
        let unknown = year == 0 || month == 0 || day == 0;
        let (y, m, d) = (if year == 0 { 2000 } else { year }, month.max(1), day.max(1));
        let in_range = (1582..=9999).contains(&y)
            && exists(y, m, d)
            && hour < 24
            && minute < 60
            && second < 60;
        let weekday = if in_range && !unknown && known { weekday_of(year, month, day) } else { weekday };
        let [lo, hi] = year.to_le_bytes();
        let bytes = [lo, hi, month, day, hour, minute, second, weekday, fractions256, reason];
        let expected = if !in_range || weekday > 7 {
            Err(Invalid::Field)
        } else if unknown {
            Err(Invalid::Unknown)
        } else if weekday == 0 || weekday == weekday_of(year, month, day) {
            let mut expected = bytes;
            expected[7] = weekday_of(year, month, day);
            expected[9] &= 0x0F;
            Ok(expected)
        } else {
            Err(Invalid::Field)
        };
        prop_assert_eq!(CurrentTime::try_from(&bytes[..]).map(<[u8; 10]>::from), expected);
    }

    #[test]
    fn current_time_is_ten_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..20)) {
        prop_assume!(bytes.len() != 10);
        prop_assert_eq!(CurrentTime::try_from(&bytes[..]), Err(Invalid::Length));
    }
}

#[test]
fn a_refused_write_is_answered_as_cts_answers_it() {
    assert_eq!(Invalid::Length.att_error(), 0x0D);
    assert_eq!(Invalid::Field.att_error(), 0x80);
    assert_eq!(Invalid::Unknown.att_error(), 0x80);
}

#[test]
fn each_refusal_says_why() {
    assert_eq!(Invalid::Length.to_string(), "not the characteristic's length");
    assert_eq!(Invalid::Field.to_string(), "a field CTS does not allow");
    assert_eq!(Invalid::Unknown.to_string(), "the date is not known");
    assert_eq!(battery::Invalid::Length.to_string(), "a Battery Level is one byte");
    assert_eq!(battery::Invalid::OutOfRange.to_string(), "a Battery Level is at most 100%");
}
