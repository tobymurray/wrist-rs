//! Stored activities rendered as FIT and read back by `fitparser` and `rustyfit`.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]

use std::collections::BTreeMap;
use std::convert::Infallible;

use fit_encoder::{Sink, WriteError, DURATION_SECONDS_MAX, FIT_EPOCH_UNIX, LAPS_MAX};
use fitparser::{FitDataRecord, Value};
use proptest::prelude::*;
use rustyfit::profile::{mesgdef, typedef};
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{software_version, write_fit, Anchor, Creator, FitOptions, RenderError};
use wrist_workout::record::{Kind, LapBy, Plan};
use wrist_workout::{Channels, Error, Flash, Log, Nonce, Start, Summary, WorkoutId};

const START_UTC: u32 = 1_764_590_400;
const PRODUCT: u16 = 1;

const CREATOR: Creator<'static> =
    Creator { serial_number: Some(0x5EED_0001), ..Creator::una_watch(Some(12)) };

fn start(zone: Option<i8>) -> Start {
    Start {
        utc: START_UTC,
        sport: 4,
        sub_sport: 26,
        channels: Channels::HEART_RATE,
        zone_quarters: zone,
    }
}

#[derive(Default)]
struct VecSink {
    bytes: Vec<u8>,
    announced: Option<u32>,
}

impl Sink for VecSink {
    type Error = Infallible;
    fn begin(&mut self, size: u32) -> Result<(), Infallible> {
        self.announced = Some(size);
        Ok(())
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), Infallible> {
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

fn render(log: &mut Log<FakeFlash>, id: WorkoutId, o: &FitOptions<'_>) -> Vec<u8> {
    let sink = write_fit(log.flash(), id, o, VecSink::default()).unwrap();
    assert_eq!(sink.announced, Some(sink.bytes.len() as u32), "the length told is the file's");
    sink.bytes
}

/// Why activity `id` does not render, before the sink is told a length.
fn refused(log: &mut Log<FakeFlash>, id: WorkoutId, o: &FitOptions<'_>) -> RenderError {
    let mut sink = VecSink::default();
    let r = write_fit(log.flash(), id, o, &mut sink).map(|_| ());
    assert_eq!((sink.announced, sink.bytes.len()), (None, 0));
    match r {
        Err(WriteError::Source(e)) => e,
        r => panic!("{r:?}"),
    }
}

/// What the test recorded, to hold the file to.
#[derive(Debug, Default)]
struct Want {
    records: Vec<(u32, u8)>,
    /// Timer events: (elapsed, 0 start, 1 stop, 2 stop all).
    events: Vec<(u32, u8)>,
    lap_ends: Vec<u32>,
    end: u32,
    timer: u32,
}

/// Records at 1 Hz with readings missing and a strap's zeros, two laps, a pause, a clock step
/// and a gap.
fn record(log: &mut Log<FakeFlash>, zone: Option<i8>) -> (WorkoutId, Want) {
    let id = log.begin(start(zone)).unwrap();
    let mut w = Want { events: vec![(0, 0)], ..Want::default() };
    let mut t = 0;
    let run = |log: &mut Log<FakeFlash>, t: &mut u32, n: u32, w: &mut Want| {
        for _ in 0..n {
            let bpm = match *t % 11 {
                3 => None,
                7 => Some(0),
                _ => Some(100 + (*t * 13 % 70) as u8),
            };
            log.heart_rate(*t, bpm).unwrap();
            if let Some(b) = bpm.filter(|&b| b != 0) {
                w.records.push((*t, b));
            }
            *t += 1;
        }
    };
    run(log, &mut t, 300, &mut w);
    log.lap(t, LapBy::Wearer).unwrap();
    w.lap_ends.push(t);
    run(log, &mut t, 200, &mut w);
    log.pause(t).unwrap();
    w.events.push((t, 1));
    let running = t;
    t += 120;
    log.clock_step(t, -1800).unwrap();
    log.resume(t).unwrap();
    w.events.push((t, 0));
    let resumed = t;
    run(log, &mut t, 100, &mut w);
    t += 20;
    run(log, &mut t, 50, &mut w);
    log.lap(t, LapBy::Wearer).unwrap();
    w.lap_ends.push(t);
    run(log, &mut t, 10, &mut w);
    log.stop(t).unwrap();
    w.events.push((t, 2));
    w.lap_ends.push(t);
    w.end = t;
    w.timer = running + (t - resumed);
    (id, w)
}

fn of_kind<'a>(recs: &'a [FitDataRecord], kind: &str) -> Vec<BTreeMap<String, &'a Value>> {
    recs.iter()
        .filter(|r| r.kind().to_string() == kind)
        .map(|r| r.fields().iter().map(|f| (f.name().to_owned(), f.value())).collect())
        .collect()
}

#[test]
fn a_volleyball_recording_has_a_volleyball_fit_session() {
    let (mut log, _) = Log::mount(FakeFlash::new(4, 7)).unwrap();
    let id = log.begin(Plan::from(Kind::Volleyball).start(START_UTC, None)).unwrap();
    log.heart_rate(0, Some(125)).unwrap();
    log.stop(1).unwrap();

    let bytes = render(&mut log, id, &FitOptions::new(CREATOR));
    let recs = fitparser::from_bytes(&bytes).unwrap();
    let sessions = of_kind(&recs, "session");
    let [session] = sessions.as_slice() else { panic!("expected one session: {sessions:?}") };
    assert_eq!(text(session["sport"]), "volleyball");
    assert_eq!(text(session["sub_sport"]), "generic");
    assert_eq!(uint(session["avg_heart_rate"]), 125);
}

fn time(v: &Value) -> i64 {
    match v {
        Value::Timestamp(t) => t.timestamp(),
        v => panic!("not a time: {v:?}"),
    }
}

fn uint(v: &Value) -> u64 {
    match *v {
        Value::UInt8(x) | Value::UInt8z(x) | Value::Byte(x) | Value::Enum(x) => u64::from(x),
        Value::UInt16(x) | Value::UInt16z(x) => u64::from(x),
        Value::UInt32(x) | Value::UInt32z(x) => u64::from(x),
        ref v => panic!("not an unsigned integer: {v:?}"),
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        v => panic!("not text: {v:?}"),
    }
}

fn secs(v: &Value) -> f64 {
    match *v {
        Value::Float64(x) => x,
        Value::Float32(x) => f64::from(x),
        ref v => panic!("not a scaled value: {v:?}"),
    }
}

fn check(bytes: &[u8], w: &Want, s: &Summary, anchor: i64) {
    let recs = fitparser::from_bytes(bytes).expect("fitparser decodes it");
    let id = &of_kind(&recs, "file_id")[0];
    assert_eq!(text(id["manufacturer"]), "una_watch");
    assert_eq!(uint(id["product"]), u64::from(PRODUCT));
    let info = &of_kind(&recs, "device_info")[0];
    assert_eq!(text(info["manufacturer"]), "una_watch");
    assert_eq!(text(info["product_name"]), "UNA Watch");
    assert_eq!(uint(info["serial_number"]), 0x5EED_0001);
    assert!((secs(info["software_version"]) - 0.12).abs() < 1e-6);
    assert_eq!(time(id["time_created"]), anchor);
    let records: Vec<(i64, u64)> = of_kind(&recs, "record")
        .iter()
        .map(|r| (time(r["timestamp"]), uint(r["heart_rate"])))
        .collect();
    let want: Vec<(i64, u64)> =
        w.records.iter().map(|&(t, b)| (anchor + i64::from(t), u64::from(b))).collect();
    assert_eq!(records, want);
    let laps = of_kind(&recs, "lap");
    let ends: Vec<i64> = laps.iter().map(|l| time(l["timestamp"])).collect();
    assert_eq!(ends, w.lap_ends.iter().map(|&t| anchor + i64::from(t)).collect::<Vec<_>>());
    let session = &of_kind(&recs, "session")[0];
    assert_eq!(time(session["start_time"]), anchor);
    assert!((secs(session["total_elapsed_time"]) - f64::from(w.end)).abs() < 1e-6);
    assert!((secs(session["total_timer_time"]) - f64::from(w.timer)).abs() < 1e-6);
    assert_eq!(text(session["sport"]), "fitness_equipment");
    assert_eq!(text(session["sub_sport"]), "cardio_training");
    let (avg, max) = s.heart_rate.unwrap();
    assert_eq!(uint(session["avg_heart_rate"]), u64::from(avg));
    assert_eq!(uint(session["max_heart_rate"]), u64::from(max));
    assert_eq!(of_kind(&recs, "activity").len(), 1);

    let fit =
        rustyfit::Decoder::new().decode(bytes).expect("rustyfit decodes it").expect("one file");
    let fit_secs = |t: i64| u32::try_from(t - FIT_EPOCH_UNIX).unwrap();
    let mut events = Vec::new();
    let mut hr = Vec::new();
    for m in &fit.messages {
        match m.num.0 {
            21 => {
                let e = mesgdef::Event::from(m);
                assert_eq!(e.event, typedef::Event::TIMER);
                let ty = match e.event_type {
                    typedef::EventType::START => 0,
                    typedef::EventType::STOP => 1,
                    typedef::EventType::STOP_ALL => 2,
                    other => panic!("{other:?}"),
                };
                events.push((e.timestamp.0, ty));
            }
            20 => {
                let r = mesgdef::Record::from(m);
                hr.push((r.timestamp.0, r.heart_rate));
            }
            0 => {
                let id = mesgdef::FileId::from(m);
                assert_eq!(id.manufacturer, typedef::Manufacturer::UNA_WATCH);
                assert_eq!(id.product, PRODUCT);
            }
            _ => {}
        }
    }
    let want: Vec<(u32, u8)> =
        w.events.iter().map(|&(t, ty)| (fit_secs(anchor + i64::from(t)), ty)).collect();
    assert_eq!(events, want);
    let want: Vec<(u32, u8)> =
        w.records.iter().map(|&(t, b)| (fit_secs(anchor + i64::from(t)), b)).collect();
    assert_eq!(hr, want);
}

#[test]
fn a_stored_workout_renders_and_reads_back() {
    let mut log = Log::mount(FakeFlash::new(4, 1)).unwrap().0;
    let (id, w) = record(&mut log, Some(-20));
    let s = log.find(id).unwrap();
    for compressed in [false, true] {
        let o = FitOptions { compressed_timestamps: compressed, ..FitOptions::new(CREATOR) };
        let bytes = render(&mut log, id, &o);
        // After the clock's step back half an hour.
        check(&bytes, &w, &s, i64::from(START_UTC) - 1800);
        let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
        let activity =
            fit.messages.iter().find(|m| m.num.0 == 34).map(mesgdef::Activity::from).unwrap();
        let zone = i64::from(activity.local_timestamp.0) - i64::from(activity.timestamp.0);
        assert_eq!(zone, -5 * 3600, "the zone");
    }
    let o = FitOptions { anchor: Anchor::Start, ..FitOptions::new(CREATOR) };
    check(&render(&mut log, id, &o), &w, &s, i64::from(START_UTC));
}

/// The file says what the log does of each lap, whatever the track comes to: a position may be lost
/// to a quad-word that does not read.
#[test]
fn a_lap_is_by_what_ended_it() {
    let ended = [LapBy::Distance, LapBy::Wearer, LapBy::Distance];
    let mut log = Log::mount(FakeFlash::new(4, 1)).unwrap().0;
    let id = log.begin(Plan::new(Kind::Running, true).start(START_UTC, None)).unwrap();
    for (n, by) in (1..).zip(ended) {
        log.lap(n * 100, by).unwrap();
    }
    log.stop(360).unwrap();
    let bytes = render(&mut log, id, &FitOptions::new(CREATOR));
    let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
    let laps = fit.messages.iter().filter(|m| m.num == typedef::MesgNum::LAP);
    let by: Vec<_> = laps.map(|m| mesgdef::Lap::from(m).lap_trigger).collect();
    let (distance, manual) = (typedef::LapTrigger::DISTANCE, typedef::LapTrigger::MANUAL);
    assert_eq!(by[..3], [distance, manual, distance]);
}

#[test]
fn a_workout_closed_after_a_reset_renders() {
    let mut log = Log::mount(FakeFlash::new(2, 1)).unwrap().0;
    let id = log.begin(start(None)).unwrap();
    for t in 0..100 {
        log.heart_rate(t, Some(120)).unwrap();
    }
    log.pause(100).unwrap();
    // A reset: the log is dropped and mounted again.
    let mut log = Log::mount(log.into_inner()).unwrap().0;
    let s = log.find(id).unwrap();
    assert_eq!(
        (s.ending, s.duration, s.timer),
        (wrist_workout::Ending::ClosedAfterReset, 100, 100)
    );
    let bytes = render(&mut log, id, &FitOptions::new(CREATOR));
    let recs = fitparser::from_bytes(&bytes).unwrap();
    assert_eq!(of_kind(&recs, "record").len(), 100);
    let session = &of_kind(&recs, "session")[0];
    assert!((secs(session["total_timer_time"]) - 100.0).abs() < 1e-6);
}

/// The samples after a lost resume stand for it: a quad-word that tells of the most there is.
#[test]
fn a_full_quad_word_after_a_lost_resume_renders_whole() {
    let mut log = Log::mount(FakeFlash::new(2, 1)).unwrap().0;
    let id = log.begin(start(None)).unwrap();
    for t in 0..11 {
        log.heart_rate(t, Some(120)).unwrap();
    }
    log.pause(11).unwrap();
    log.resume(11).unwrap();
    for t in 11..22 {
        log.heart_rate(t, Some(120)).unwrap();
    }
    log.stop(22).unwrap();
    let at = log.find(id).unwrap().at;
    log.flash().make_unreadable(at.page, at.quad + 4);
    let bytes = render(&mut log, id, &FitOptions::new(CREATOR));
    assert_eq!(of_kind(&fitparser::from_bytes(&bytes).unwrap(), "record").len(), 22);
}

#[test]
fn refusals() {
    let mut log = Log::mount(FakeFlash::new(2, 1)).unwrap().0;
    let o = FitOptions::new(CREATOR);
    let nobody = WorkoutId { start_utc: 0, nonce: Nonce::new(1).unwrap() };
    assert_eq!(refused(&mut log, nobody, &o), RenderError::NotFound);
    let id = log.begin(Start { utc: 0, ..start(None) }).unwrap();
    log.stop(0).unwrap();
    assert_eq!(refused(&mut log, id, &o), RenderError::NoDate, "the clock was unset");
    assert_eq!(RenderError::NoDate.to_string(), "the activity's times are not dates");
    let fit = RenderError::Fit(fit_encoder::Error::TooLarge);
    assert_eq!(fit.to_string(), fit_encoder::Error::TooLarge.to_string());
    assert!(std::error::Error::source(&fit).is_none(), "the encoder's error is named once");
}

#[test]
fn laps_stop_where_one_session_can_hold_them() {
    let mut log = Log::mount(FakeFlash::new(10, 1)).unwrap().0;
    let id = log.begin(start(None)).unwrap();
    let last = u32::from(LAPS_MAX - 1);
    for t in 1..=last {
        log.lap(t, LapBy::Wearer).unwrap();
    }
    assert_eq!(log.lap(last + 1, LapBy::Wearer), Err(Error::Unsupported));
    log.stop(last + 1).unwrap();
    let bytes = render(&mut log, id, &FitOptions::new(CREATOR));
    let recs = fitparser::from_bytes(&bytes).unwrap();
    assert_eq!(
        of_kind(&recs, "lap").len(),
        usize::from(LAPS_MAX),
        "the session's end writes the last"
    );
}

#[test]
fn times_stop_where_fit_durations_do() {
    let mut log = Log::mount(FakeFlash::new(2, 1)).unwrap().0;
    let o = FitOptions::new(CREATOR);
    let id = log.begin(start(None)).unwrap();
    log.heart_rate(0, Some(90)).unwrap();
    log.lap(DURATION_SECONDS_MAX, LapBy::Wearer).unwrap();
    assert_eq!(log.pause(DURATION_SECONDS_MAX + 1), Err(Error::Unsupported));
    assert_eq!(log.clock_step(DURATION_SECONDS_MAX + 1, 1), Err(Error::Unsupported));
    assert_eq!(log.lap(DURATION_SECONDS_MAX + 1, LapBy::Wearer), Err(Error::Unsupported));
    log.stop(DURATION_SECONDS_MAX + 1).unwrap();
    assert_eq!(
        log.find(id).unwrap().duration,
        DURATION_SECONDS_MAX,
        "a later stop is at the limit"
    );
    let recs = fitparser::from_bytes(&render(&mut log, id, &o)).unwrap();
    let session = &of_kind(&recs, "session")[0];
    assert!((secs(session["total_elapsed_time"]) - f64::from(DURATION_SECONDS_MAX)).abs() < 1e-3);

    let id = log.begin(start(None)).unwrap();
    log.stop(u32::MAX).unwrap();
    assert_eq!(log.find(id).unwrap().duration, DURATION_SECONDS_MAX);
    let recs = fitparser::from_bytes(&render(&mut log, id, &o)).unwrap();
    assert_eq!(of_kind(&recs, "session").len(), 1);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Any recorded activity renders as a file both decoders read, its records the seconds with
    /// a reading at their times.
    #[test]
    fn any_workout_renders(
        steps in prop::collection::vec((0u8..6, 0u16..400, any::<u8>()), 1..40),
    ) {
        let mut log = Log::mount(FakeFlash::new(3, 1)).unwrap().0;
        let id = log.begin(start(Some(4))).unwrap();
        let (mut t, mut running, mut records) = (0u32, true, Vec::new());
        for (op, n, bpm) in steps {
            match op {
                0 | 1 if running => {
                    for _ in 0..n {
                        let b = bpm.wrapping_add(t as u8);
                        log.heart_rate(t, Some(b)).unwrap();
                        if b != 0 && b != 255 {
                            records.push((t, b));
                        }
                        t += 1;
                    }
                }
                2 if running => { t += u32::from(n % 50); log.pause(t).unwrap(); running = false; }
                3 if !running => { t += u32::from(n % 50); log.resume(t).unwrap(); running = true; }
                4 => { t += u32::from(n % 5); log.lap(t, LapBy::Wearer).unwrap(); }
                5 => { t += u32::from(n % 3); log.clock_step(t, i32::from(n) - 200).unwrap(); }
                _ => t += u32::from(n % 7),
            }
        }
        log.stop(t).unwrap();
        let s = log.find(id).unwrap();
        let bytes = render(&mut log, id, &FitOptions::new(CREATOR));
        let recs = fitparser::from_bytes(&bytes).unwrap();
        let anchor = i64::from(START_UTC) + s.clock_steps;
        let got: Vec<(i64, u64)> = of_kind(&recs, "record")
            .iter()
            .map(|r| (time(r["timestamp"]), uint(r["heart_rate"])))
            .collect();
        let want: Vec<(i64, u64)> =
            records.iter().map(|&(t, b)| (anchor + i64::from(t), u64::from(b))).collect();
        prop_assert_eq!(got, want);
        let session = &of_kind(&recs, "session")[0];
        prop_assert!((secs(session["total_elapsed_time"]) - f64::from(s.duration)).abs() < 1e-6);
        prop_assert!((secs(session["total_timer_time"]) - f64::from(s.timer)).abs() < 1e-6);
        prop_assert_eq!(of_kind(&recs, "lap").len() as u32, s.laps + 1);
        rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
    }
}

#[test]
fn unknown_channels_are_not_rendered() {
    use wrist_workout::format::{Entry, MARKS};
    let mut f = FakeFlash::new(2, 1);
    let header = wrist_workout::Header {
        nonce: Nonce::new(1).unwrap(),
        start_utc: START_UTC,
        sport: 4,
        sub_sport: 26,
        channels: Channels::from_bits(8),
        zone_quarters: None,
    };
    let ring = f.pages();
    *f.raw(0, 0).unwrap() = Entry::Page { seq: 1, continuing: None, ring }.encode();
    *f.raw(0, 1).unwrap() = Entry::Activity(header).encode();
    *f.raw(0, 2 + MARKS).unwrap() =
        Entry::Samples { elapsed: 0, count: 4, bytes: [1; 10] }.encode();
    let mut log = Log::mount(f).unwrap().0;
    let s = log.find(header.id()).unwrap();
    assert!(!s.readable());
    assert_eq!(s.duration, 4, "its seconds still count");
    assert_eq!(
        refused(&mut log, s.header.id(), &FitOptions::new(CREATOR)),
        RenderError::Unreadable
    );
}

#[test]
fn a_version_hundredths_cannot_hold_is_not_taken_for_another() {
    for (semver, version) in [
        ("0.6.0", Some(60)),
        ("0.6.9", Some(69)),
        ("1.2.3", Some(123)),
        ("0.9.0", Some(90)),
        ("655.3.5", Some(65_535)),
        ("0.6.10", None),
        ("0.10.0", None),
        ("655.3.6", None),
        ("1.0", None),
        ("1.0.0.1", None),
        ("1.0.0-rc1", None),
        ("", None),
    ] {
        assert_eq!(software_version(semver), version, "{semver}");
    }
}

#[test]
fn a_file_without_a_version_decodes() {
    let mut log = Log::mount(FakeFlash::new(4, 1)).unwrap().0;
    let id = log.begin(start(None)).unwrap();
    log.stop(5).unwrap();
    let options = FitOptions::new(Creator::una_watch(None));
    let recs = fitparser::from_bytes(&render(&mut log, id, &options)).unwrap();
    assert!(!of_kind(&recs, "device_info")[0].contains_key("software_version"));
}
