use super::super::{plan, write, Counter, Locals, OnePass, Options, State, WriteError, LIMIT};
use super::*;
use crate::messages::Altitude;
use crate::types::Manufacturer;
use crate::SliceSink;
use std::vec::Vec;

const T: Timestamp = Timestamp::from_fit(0x1122_3344);

fn at(s: u32) -> Timestamp {
    Timestamp::from_fit(0x1122_3344 + s)
}

fn watch() -> Device<'static> {
    Device::new(Manufacturer::DEVELOPMENT, 1)
}

/// A first pass over `f`, returning its writer's state.
fn run(f: impl FnOnce(&mut Writer<'_>)) -> State {
    let mut st = State::new(Options::new(), None);
    f(&mut Writer { out: &mut Counter, st: &mut st });
    st
}

#[test]
fn nothing_before_the_start() {
    run(|w| {
        let r = Record::new(T);
        assert_eq!(w.session(T, Sport::RUNNING, SubSport::GENERIC), Err(Error::OutOfOrder));
        assert_eq!(w.record(&r), Err(Error::OutOfOrder));
        assert_eq!(w.lap(T), Err(Error::OutOfOrder));
        assert_eq!(w.pause(T), Err(Error::OutOfOrder));
        assert_eq!(w.resume(T), Err(Error::OutOfOrder));
        assert_eq!(w.device(&watch()), Err(Error::OutOfOrder));
        assert_eq!(w.end(T), Err(Error::OutOfOrder));
        assert_eq!(w.st.written, 0);
    });
}

#[test]
fn records_and_laps_need_a_session_and_the_end_needs_one() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        let written = w.st.written;
        assert_eq!(w.start(T, &watch()), Err(Error::OutOfOrder));
        assert_eq!(w.record(&Record::new(T)), Err(Error::OutOfOrder));
        assert_eq!(w.lap(T), Err(Error::OutOfOrder));
        assert_eq!(w.end(T), Err(Error::OutOfOrder));
        assert_eq!(w.st.written, written, "nothing written");
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        w.record(&Record::new(T)).unwrap();
        w.lap(T).unwrap();
        w.end(T).unwrap();
        assert!(w.st.act.ended());
    });
}

#[test]
fn nothing_after_the_end() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        w.end(at(1)).unwrap();
        let written = w.st.written;
        assert_eq!(w.record(&Record::new(at(1))), Err(Error::OutOfOrder));
        assert_eq!(w.session(at(1), Sport::RUNNING, SubSport::GENERIC), Err(Error::OutOfOrder));
        assert_eq!(w.end(at(1)), Err(Error::OutOfOrder));
        assert_eq!(w.start(at(1), &watch()), Err(Error::OutOfOrder));
        assert_eq!(w.st.written, written);
    });
}

#[test]
fn the_timer_pauses_and_resumes_in_turn() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        assert_eq!(w.pause(T), Err(Error::OutOfOrder));
        assert_eq!(w.resume(T), Err(Error::OutOfOrder));
        assert_eq!(w.st.act.timer_at(at(9)), 0, "not before the first session");
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        assert_eq!(w.resume(T), Err(Error::OutOfOrder));
        w.pause(at(1)).unwrap();
        assert_eq!(w.pause(at(1)), Err(Error::OutOfOrder));
        w.resume(at(5)).unwrap();
        assert_eq!(w.st.act.timer_at(at(7)), 3);
        w.pause(at(8)).unwrap();
        assert_eq!(w.st.act.timer_at(at(20)), 4);
    });
}

#[test]
fn time_never_goes_back() {
    run(|w| {
        w.start(at(10), &watch()).unwrap();
        w.session(at(10), Sport::RUNNING, SubSport::GENERIC).unwrap();
        w.record(&Record::new(at(12))).unwrap();
        let written = w.st.written;
        assert_eq!(w.record(&Record::new(at(11))), Err(Error::TimeWentBack));
        assert_eq!(w.lap(at(11)), Err(Error::TimeWentBack));
        assert_eq!(w.pause(at(11)), Err(Error::TimeWentBack));
        assert_eq!(w.session(at(11), Sport::RUNNING, SubSport::GENERIC), Err(Error::TimeWentBack));
        assert_eq!(w.end(at(11)), Err(Error::TimeWentBack));
        assert_eq!(w.st.written, written);
        w.record(&Record::new(at(12))).unwrap();
        w.end(at(12)).unwrap();
    });
}

#[test]
fn a_refused_value_changes_nothing() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        let before = w.st.act;
        let _ = before.phase;
        assert_eq!(w.record(&Record::new(at(1)).heart_rate(255)), Err(Error::OutOfRange));
        assert_eq!(w.st.act.now, before.now);
        let written = w.st.written;
        assert_eq!(w.session(at(2), Sport::new(255), SubSport::GENERIC), Err(Error::OutOfRange));
        assert_eq!(w.session(at(2), Sport::RUNNING, SubSport::new(255)), Err(Error::OutOfRange));
        assert_eq!(w.st.written, written, "the open session is not closed");
        assert_eq!(w.st.act.session.map(|s| s.sport), Some(Sport::RUNNING));
    });
}

#[test]
fn sensors_take_the_next_device_index() {
    let st = run(|w| {
        w.start(T, &watch()).unwrap();
        for _ in 0..254 {
            w.device(&watch()).unwrap();
        }
        assert_eq!(w.device(&watch()), Err(Error::IndexFull));
    });
    assert_eq!(st.act.devices, 254);
}

#[test]
fn summaries() {
    let mut stat = Stat::default();
    assert_eq!(stat.summary(), None);
    assert_eq!(stat.summary_u8(), (None, None));
    for v in [100, 101] {
        stat.add(v);
    }
    assert_eq!(stat.summary(), Some((101, 101)), "100.5 rounds up");
    stat.add(90);
    assert_eq!(stat.summary_u8(), (Some(97), Some(101)));
    stat.add(300);
    assert_eq!(stat.summary_u8(), (Some(148), None), "a maximum too large for its field");
    assert_eq!(stat.summary_u16(), (Some(148), Some(300)));

    let mut t = Temperatures::default();
    assert_eq!((t.average(), t.max), (None, None));
    for v in [-3, -4] {
        t.add(v);
    }
    assert_eq!((t.average(), t.max), (Some(-4), Some(-3)), "-3.5 rounds away from zero");
    t.add(10);
    assert_eq!((t.average(), t.max), (Some(1), Some(10)));
}

#[test]
fn milliseconds_out_of_range_are_none_which_is_refused() {
    assert_eq!(ms(4_294_967), 4_294_967_000);
    assert_eq!(ms(4_294_968), u32::MAX);
}

#[test]
fn an_unended_activity_is_refused() {
    let unended = |w: &mut Writer<'_>| {
        w.start(T, &watch())?;
        w.session(T, Sport::RUNNING, SubSport::GENERIC)
    };
    assert_eq!(
        plan(Options::new(), &mut |w: &mut Writer<'_>| unended(w), true),
        Err(Error::Unfinished)
    );
    assert_eq!(super::super::size(Options::new(), unended), Err(Error::Unfinished));
    let mut buf = [0u8; 256];
    let r = write(SliceSink::new(&mut buf), Options::new(), unended);
    assert_eq!(r.map(|_| ()), Err(WriteError::Source(Error::Unfinished)));
    assert_eq!(buf, [0; 256], "nothing written");
    let mut one = OnePass::new(SliceSink::new(&mut buf), Options::new()).unwrap();
    unended(&mut one.writer()).unwrap();
    let error = one.finish().map(|_| ()).map_err(|e| e.into_parts().0);
    assert_eq!(error, Err(WriteError::Source(Error::Unfinished)));
}

#[test]
fn a_start_refused_writes_nothing() {
    run(|w| {
        let long = watch().product_name("0123456789abcdefghij");
        assert_eq!(w.start(T, &long), Err(Error::StringTooLong));
        assert_eq!(w.start(T, &watch().serial_number(0)), Err(Error::OutOfRange));
        assert_eq!(w.start(T, &watch().product_name("Open\0Water")), Err(Error::OutOfRange));
        assert_eq!(w.st.written, 0, "not even the file_id");
        w.start(T, &watch()).unwrap();
    });
}

#[test]
fn a_span_too_long_for_milliseconds_is_refused_whole() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        // Paused, so only the elapsed times are too long, not the timer's.
        w.pause(at(1)).unwrap();
        let written = w.st.written;
        let too_long = at(4_294_968);
        assert_eq!(w.lap(too_long), Err(Error::OutOfRange));
        assert_eq!(w.end(too_long), Err(Error::OutOfRange));
        assert_eq!(w.session(too_long, Sport::CYCLING, SubSport::GENERIC), Err(Error::OutOfRange));
        assert_eq!(w.st.written, written, "not even the timer's stop");
        w.end(at(4_294_967)).unwrap();
    });
}

#[test]
fn a_call_after_which_the_activity_could_not_end_is_refused() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        w.session(at(3_000_000), Sport::CYCLING, SubSport::GENERIC).unwrap();
        let too_long = at(4_294_968);
        let written = w.st.written;
        assert_eq!(w.record(&Record::new(too_long).heart_rate(90)), Err(Error::OutOfRange));
        assert_eq!(w.pause(too_long), Err(Error::OutOfRange));
        assert_eq!(w.session(too_long, Sport::RUNNING, SubSport::GENERIC), Err(Error::OutOfRange));
        assert_eq!(w.st.written, written);
        w.pause(at(4_000_000)).unwrap();
        assert_eq!(w.resume(at(7_400_000)), Err(Error::OutOfRange));
        w.end(at(4_294_967)).unwrap();
    });
    let mut st = State::new(Options::new().utc_offset(-0x1122_3345), None);
    let mut w = Writer { out: &mut Counter, st: &mut st };
    assert_eq!(w.start(T, &watch()), Err(Error::OutOfRange));
    assert_eq!(w.st.written, 0);
}

#[test]
fn laps_and_sessions_leave_an_index_for_the_end() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        w.st.laps = 0x0FFD;
        w.lap(at(1)).unwrap();
        let written = w.st.written;
        assert_eq!(w.lap(at(2)), Err(Error::IndexFull));
        assert_eq!(w.session(at(2), Sport::CYCLING, SubSport::GENERIC), Err(Error::IndexFull));
        assert_eq!(w.st.written, written);
        w.end(at(2)).unwrap();
    });
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        w.st.sessions = 0x0FFE;
        assert_eq!(w.session(at(1), Sport::CYCLING, SubSport::GENERIC), Err(Error::IndexFull));
        w.end(at(1)).unwrap();
    });
}

/// A record with every field.
fn full(t: Timestamp, metres: f64) -> Record {
    Record::new(t)
        .position(crate::Position::from_degrees(45.0 + metres / 1e4, -75.0).unwrap())
        .altitude(Altitude::barometric_meters(100.0 + metres))
        .heart_rate(140)
        .cadence_rpm(80)
        .distance_advanced_meters(3.0)
        .speed_meters_per_second(3.0 + metres)
        .power_watts(200)
        .temperature_celsius(20)
}

#[test]
fn an_activity_filled_to_the_size_limit_still_ends() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        w.st.written = LIMIT - 2_000;
        let mut refused = None;
        for s in 0..1_000 {
            if let Err(e) = w.record(&full(at(s), 0.0)) {
                refused = Some(e);
                break;
            }
        }
        assert_eq!(refused, Some(Error::TooLarge));
        let written = w.st.written;
        assert_eq!(w.session(at(1_000), Sport::CYCLING, SubSport::GENERIC), Err(Error::TooLarge));
        assert_eq!(w.st.written, written, "not even the lap");
        w.end(at(1_000)).unwrap();
        assert!(w.st.written <= LIMIT);
    });
}

#[test]
fn every_call_leaves_room_for_the_end() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        w.record(&full(T, 0.0)).unwrap();
        let size = w.st.written;
        w.record(&full(at(1), 0.0)).unwrap();
        let size = w.st.written - size;

        w.st.written = LIMIT - 423 - size + 1;
        assert_eq!(w.record(&full(at(2), 0.0)), Err(Error::TooLarge), "one byte short");
        assert_eq!(w.st.written, LIMIT - 423 - size + 1);
        w.st.written = LIMIT - 423 - size;
        w.record(&full(at(2), 0.0)).unwrap();
        assert_eq!(w.st.written, LIMIT - 423, "only the end's bytes left");

        assert_eq!(w.record(&Record::new(at(2))), Err(Error::TooLarge));
        assert_eq!(w.lap(at(2)), Err(Error::TooLarge));
        assert_eq!(w.pause(at(2)), Err(Error::TooLarge));
        assert_eq!(w.device(&watch()), Err(Error::TooLarge));
        assert_eq!(w.session(at(2), Sport::CYCLING, SubSport::GENERIC), Err(Error::TooLarge));
        assert_eq!(w.st.written, LIMIT - 423, "nothing written");
        w.end(at(2)).unwrap();
    });
}

#[test]
fn a_new_session_leaves_room_for_the_end() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        w.st.written = LIMIT - 423 - 356 + 1;
        let written = w.st.written;
        assert_eq!(w.session(at(1), Sport::CYCLING, SubSport::GENERIC), Err(Error::TooLarge));
        assert_eq!(w.st.written, written);
        w.st.written = LIMIT - 423 - 356;
        w.session(at(1), Sport::CYCLING, SubSport::GENERIC).unwrap();
        w.end(at(2)).unwrap();
    });
}

#[test]
fn the_largest_end_takes_exactly_the_bytes_kept_for_it() {
    let mut st = State::new(Options::new().utc_offset(3600), None);
    let mut w = Writer { out: &mut Counter, st: &mut st };
    w.start(T, &watch()).unwrap();
    w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
    for s in 0..4 {
        w.record(&full(at(s), f64::from(s) * 3.0)).unwrap();
    }
    assert_eq!(w.st.act.kept_for_end(), 423);
    w.st.locals = Locals::new();
    w.st.written = LIMIT - 423;
    w.end(at(4)).unwrap();
    assert_eq!(w.st.written, LIMIT);
    assert_eq!(w.st.act.kept_for_end(), 0);
}

/// Where each data message in a file's messages starts, and its global number.
fn data_messages(data: &[u8]) -> Vec<(u32, u16)> {
    let mut layouts = [(0, 0); 16];
    let mut found = Vec::new();
    let mut i = 0;
    while let Some(&h) = data.get(i) {
        if h & 0xC0 == 0x40 {
            let n = usize::from(data[i + 5]);
            let fields = &data[i + 6..i + 6 + 3 * n];
            let size = fields.chunks(3).map(|f| usize::from(f[1])).sum();
            let global = u16::from_le_bytes([data[i + 3], data[i + 4]]);
            layouts[usize::from(h & 0x0F)] = (global, size);
            i += 6 + 3 * n;
        } else {
            let local = if h & 0x80 == 0 { h & 0x0F } else { (h >> 5) & 0x03 };
            let (global, size) = layouts[usize::from(local)];
            found.push((u32::try_from(i).unwrap(), global));
            i += 1 + size;
        }
    }
    found
}

/// What the end and a session ending another write, as [`END`] and [`SWITCH`] count it: a
/// message written here that they do not list fails this.
#[test]
fn the_end_and_a_switch_write_only_what_is_kept_for_them() {
    let mut buf = [0u8; 4096];
    let mut one = OnePass::new(SliceSink::new(&mut buf), Options::new()).unwrap();
    let mut w = one.writer();
    w.start(T, &watch()).unwrap();
    w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
    w.record(&full(at(1), 3.0)).unwrap();
    let switch = w.st.written;
    w.session(at(2), Sport::CYCLING, SubSport::GENERIC).unwrap();
    let end = w.st.written;
    w.end(at(3)).unwrap();
    let len = w.st.written;
    one.finish().unwrap();
    let messages = data_messages(&buf[14..14 + len as usize]);
    let written = |from, to| {
        let range = from..to;
        messages.iter().filter(|(at, _)| range.contains(at)).map(|&(_, g)| g).collect::<Vec<_>>()
    };
    assert_eq!(written(switch, end), [Lap::GLOBAL, Session::GLOBAL]);
    let ended = [Event::GLOBAL, Lap::GLOBAL, Session::GLOBAL, Activity::GLOBAL];
    assert_eq!(written(end, len), ended);
}

#[test]
fn an_end_that_failed_leaves_the_activity_unfinished() {
    let mut pass = 0;
    let source = |w: &mut Writer<'_>| {
        pass += 1;
        w.start(T, &watch())?;
        w.session(T, Sport::RUNNING, SubSport::GENERIC)?;
        w.record(&Record::new(at(1)).heart_rate(100))?;
        if pass == 2 {
            w.record(&Record::new(at(2)).heart_rate(100))?;
        }
        assert_eq!(w.end(at(3)).is_err(), pass == 2);
        Ok(())
    };
    let mut buf = [0u8; 1024];
    let r = write(SliceSink::new(&mut buf), Options::new(), source);
    assert_eq!(r.map(|_| ()), Err(WriteError::Source(Error::Unfinished)));
}

#[test]
fn record_values_out_of_range_are_refused() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        let r = Record::new(at(1));
        for bad in [
            r.distance_meters(-0.01),
            r.distance_meters(f64::NAN),
            r.distance_meters(42_949_672.96),
            r.speed_meters_per_second(65.535),
            r.speed_meters_per_second(-1.0),
            r.altitude(Altitude::smoothed_meters(-500.2)),
            r.altitude(Altitude::smoothed_meters(12_606.9)),
            r.altitude(Altitude::smoothed_meters(f64::INFINITY)),
            r.power_watts(u16::MAX),
            r.cadence_rpm(u8::MAX),
            r.temperature_celsius(i8::MAX),
        ] {
            assert_eq!(w.record(&bad), Err(Error::OutOfRange), "{bad:?}");
        }
        for good in [
            r.distance_meters(0.0),
            r.distance_meters(42_949_672.94),
            r.speed_meters_per_second(65.534),
            r.altitude(Altitude::smoothed_meters(-500.0)),
            r.altitude(Altitude::smoothed_meters(12_606.8)),
            r.power_watts(u16::MAX - 1),
            r.cadence_rpm(u8::MAX - 1),
            r.temperature_celsius(i8::MIN),
        ] {
            assert_eq!(w.record(&good), Ok(()), "{good:?}");
        }
    });
}

#[test]
fn nothing_is_recorded_while_paused() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
        w.pause(at(1)).unwrap();
        let written = w.st.written;
        assert_eq!(w.record(&Record::new(at(2)).heart_rate(90)), Err(Error::Paused));
        assert_eq!(w.st.written, written);
        w.resume(at(3)).unwrap();
        w.record(&Record::new(at(3)).heart_rate(90)).unwrap();
    });
}

#[test]
fn the_encoder_keeps_the_distance() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::ROWING, SubSport::GENERIC).unwrap();
        let r = |s| Record::new(at(s));
        w.record(&r(1).distance_advanced_meters(1000.0)).unwrap();
        assert_eq!(w.st.act.distance, 100_000);
        // A counter that resets gives increments; a total may not go back.
        w.record(&r(2).distance_advanced_meters(400.0)).unwrap();
        assert_eq!(w.st.act.distance, 140_000);
        assert_eq!(w.record(&r(3).distance_meters(1399.99)), Err(Error::DistanceWentBack));
        w.record(&r(3).distance_meters(1400.0)).unwrap();
        w.record(&r(4).distance_meters(1500.0)).unwrap();
        assert_eq!(w.st.act.distance, 150_000);
        assert_eq!(w.record(&r(5).distance_advanced_meters(-1.0)), Err(Error::OutOfRange));
        let huge = r(5).distance_advanced_meters(42_949_672.0);
        assert_eq!(w.record(&huge), Err(Error::OutOfRange), "past the field");
        assert_eq!(w.st.act.distance, 150_000);
        let s = w.st.act.session.unwrap();
        assert_eq!(s.span.seen.totals(5).distance, Some(150_000), "from zero");
    });
}

#[test]
fn increments_keep_their_fractions() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::CYCLING, SubSport::GENERIC).unwrap();
        for s in 0..1000 {
            w.record(&Record::new(at(s)).distance_advanced_meters(1.004)).unwrap();
        }
        assert_eq!(w.st.act.distance, 100_400);
        for s in 1000..1999 {
            w.record(&Record::new(at(s)).distance_advanced_meters(0.004)).unwrap();
        }
        assert_eq!(w.st.act.distance, 100_799, "a total is never rounded up");
    });
}

#[test]
fn ascent_counts_sustained_climbs() {
    let climb = |threshold: f64, metres: &[f64]| {
        let mut act = Act::new();
        let mut total = (0, 0);
        for &m in metres {
            let (up, down) = act.climb_to(Altitude::meters_with_threshold(m, threshold));
            total = (total.0 + up, total.1 + down);
        }
        total
    };
    let dither: std::vec::Vec<f64> = (0..3600).map(|i| 100.0 + f64::from(i % 2) * 0.2).collect();
    assert_eq!(climb(2.0, &dither), (0, 0), "noise is not a climb");
    assert_eq!(climb(0.0, &dither), (1800, 1799), "unless every change counts");
    // A steady climb counts in full once it passes the threshold, and so does the descent.
    assert_eq!(climb(2.0, &[100.0, 101.0, 102.0, 103.0, 101.4, 100.6]), (15, 12));
    // A dip smaller than the threshold does not end the climb.
    assert_eq!(climb(2.0, &[100.0, 103.0, 101.4, 104.0]), (20, 0));
    // Below the threshold either way, nothing; past it, all of it.
    assert_eq!(climb(10.0, &[100.0, 109.0, 92.0, 100.0]), (0, 0));
    assert_eq!(climb(10.0, &[100.0, 109.0, 89.0, 100.0]), (55, 55));
    // A new source starts the filter afresh.
    let mut act = Act::new();
    assert_eq!(act.climb_to(Altitude::barometric_meters(100.0)), (0, 0));
    assert_eq!(act.climb_to(Altitude::gnss_meters(150.0)), (0, 0));
    assert_eq!(act.climb_to(Altitude::gnss_meters(161.0)), (55, 0));
}

#[test]
fn lap_ascents_add_up_to_the_session() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::HIKING, SubSport::GENERIC).unwrap();
        let mut laps = 0;
        for s in 0..100 {
            let m = 100.0 + 0.2 * f64::from(s);
            w.record(&Record::new(at(s)).altitude(Altitude::barometric_meters(m))).unwrap();
            if s % 7 == 6 {
                laps += w.st.act.session.unwrap().lap.seen.totals(1).ascent.unwrap();
                w.lap(at(s)).unwrap();
            }
        }
        let s = w.st.act.session.unwrap();
        laps += s.lap.seen.totals(1).ascent.unwrap();
        assert_eq!(laps, s.span.seen.totals(1).ascent.unwrap());
    });
}

#[test]
fn a_pause_starts_the_ascent_filter_again() {
    run(|w| {
        w.start(T, &watch()).unwrap();
        w.session(T, Sport::HIKING, SubSport::GENERIC).unwrap();
        let alt = |s, m| Record::new(at(s)).altitude(Altitude::barometric_meters(m));
        w.record(&alt(1, 100.0)).unwrap();
        w.pause(at(2)).unwrap();
        w.resume(at(3)).unwrap();
        w.record(&alt(3, 150.0)).unwrap();
        w.record(&alt(4, 153.0)).unwrap();
        let s = w.st.act.session.unwrap();
        assert_eq!(s.span.seen.totals(3).ascent, Some(3), "not the 50 m across the pause");
    });
}

#[test]
fn a_maximum_speed_below_the_average_is_left_out() {
    let mut seen = Seen::new(0);
    let fast = Record::new(T).speed_meters_per_second(5.0);
    let mut moved = Record::new(T);
    moved.distance = Some(10_000);
    seen.add(&fast, None);
    seen.add(&moved, None);
    // 100 m in 10 s is 10 m/s on average, above the 5 m/s sampled.
    assert_eq!((seen.totals(10).avg_speed, seen.totals(10).max_speed), (Some(10_000), None));
    // 100 m in 20 s is 5 m/s: the maximum stands.
    assert_eq!(seen.totals(20).max_speed, Some(5000));
    assert_eq!(Seen::new(0).totals(10).max_speed, None);
}

#[test]
fn a_box_across_the_antimeridian_wraps() {
    let deg = |d: f64| Position::from_degrees(0.0, d).unwrap().semicircles().1;
    let mut longs = Longitudes::new(deg(179.0));
    longs.add(deg(-179.0));
    assert_eq!(longs.west_east(), (deg(179.0), deg(-179.0)), "east of west, across 180");
    let mut longs = Longitudes::new(deg(-10.0));
    longs.add(deg(10.0));
    assert_eq!(longs.west_east(), (deg(-10.0), deg(10.0)));
    let mut longs = Longitudes::new(deg(-170.0));
    longs.add(deg(10.0));
    assert_eq!(longs.west_east(), (deg(-170.0), deg(10.0)), "the narrower is 180 wide");
}

#[test]
fn an_unfinished_file_can_be_ended_and_finished_again() {
    let mut buf = [0u8; 512];
    let mut one = OnePass::new(SliceSink::new(&mut buf), Options::new()).unwrap();
    let mut w = one.writer();
    w.start(T, &watch()).unwrap();
    w.session(T, Sport::RUNNING, SubSport::GENERIC).unwrap();
    let e = one.finish().map(|_| ()).unwrap_err();
    assert_eq!(e.error(), &WriteError::Source(Error::Unfinished));
    assert_eq!(std::format!("{e}"), "the activity was not ended");
    assert_eq!(std::format!("{e:?}"), "FinishError { error: Source(Unfinished), .. }");
    let mut one = e.into_inner();
    one.writer().end(at(1)).unwrap();
    let sink = one.finish().unwrap();
    let mut crc = crate::Crc::new();
    crc.update(sink.written());
    assert_eq!(crc.value(), 0, "a whole file");

    let mut buf = [0u8; 512];
    let one = OnePass::new(SliceSink::new(&mut buf), Options::new()).unwrap();
    assert_eq!(one.into_sink().written().len(), 14);
}
