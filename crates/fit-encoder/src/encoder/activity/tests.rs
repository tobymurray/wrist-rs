use super::super::{plan, write, Counter, OnePass, Options, State, WriteError};
use super::*;
use crate::types::Manufacturer;
use crate::SliceSink;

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
    assert_eq!(one.finish().map(|_| ()), Err(WriteError::Source(Error::Unfinished)));
}

#[test]
fn a_start_refused_writes_nothing() {
    run(|w| {
        let long = watch().product_name("0123456789abcdefghij");
        assert_eq!(w.start(T, &long), Err(Error::StringTooLong));
        assert_eq!(w.start(T, &watch().serial_number(0)), Err(Error::OutOfRange));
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
            r.altitude_meters(-500.2),
            r.altitude_meters(12_606.9),
            r.altitude_meters(f64::INFINITY),
            r.power_watts(u16::MAX),
            r.cadence_rpm(u8::MAX),
            r.temperature_celsius(i8::MAX),
        ] {
            assert_eq!(w.record(&bad), Err(Error::OutOfRange), "{bad:?}");
        }
        for good in [
            r.distance_meters(42_949_672.94),
            r.distance_meters(0.0),
            r.speed_meters_per_second(65.534),
            r.altitude_meters(-500.0),
            r.altitude_meters(12_606.8),
            r.power_watts(u16::MAX - 1),
            r.cadence_rpm(u8::MAX - 1),
            r.temperature_celsius(i8::MIN),
        ] {
            assert_eq!(w.record(&good), Ok(()), "{good:?}");
        }
    });
}
