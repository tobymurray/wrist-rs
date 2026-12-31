//! Workouts recorded from a script, kept, read off the drive by name and decoded by `fitparser`:
//! the file says what was recorded.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

mod common;
mod fat;

use std::collections::BTreeMap;

use chrono::{DateTime, Local, NaiveDate, TimeZone};
use embassy_futures::block_on;
use fat::Reader;
use fitparser::{FitDataRecord, Value};
use wrist_archive::fake::{Alone, FakeCard};
use wrist_archive::{keep, Archive, AreaId, File, Sector};
use wrist_workout::fake::FakeFlash;
use wrist_workout::fit::{Creator, FitOptions};
use wrist_workout::record::{Kind, LapBy, Plan};
use wrist_workout::sample::{Rower, Sample};
use wrist_workout::Log;

const PLACE: u32 = 409_600;
/// 1989-12-31, where FIT counts from.
const FIT_EPOCH: i64 = 631_065_600;
const SERIAL: u32 = 0x5EED_0001;
const CREATOR: Creator<'static> =
    Creator { serial_number: Some(SERIAL), ..Creator::una_watch(Some(70)) };
/// 2026-06-15 10:00:00 UTC.
const MORNING: u32 = 1_781_517_600;

#[derive(Clone, Copy, Debug)]
enum Step {
    Second(u32, Sample),
    Lap(u32),
    Pause(u32),
    Resume(u32),
    Stop(u32),
    /// The watch resets: the log is mounted again.
    Reset,
}

use Step::{Lap, Pause, Reset, Resume, Second, Stop};

#[derive(Clone, Debug)]
struct Script {
    plan: Plan,
    utc: u32,
    zone: Option<i8>,
    steps: Vec<Step>,
}

impl Script {
    fn new(kind: Kind, steps: Vec<Step>) -> Self {
        Self { plan: kind.into(), utc: MORNING, zone: Some(-20), steps }
    }

    fn at(self, utc: u32, zone: Option<i8>) -> Self {
        Self { utc, zone, ..self }
    }
}

fn hr(bpm: u8) -> Sample {
    Sample { heart_rate: Some(bpm), ..Sample::default() }
}

/// A heart rate each second of `seconds`.
fn beats(seconds: std::ops::Range<u32>) -> impl Iterator<Item = Step> {
    seconds.map(|t| Second(t, hr(90 + (t * 7 % 100) as u8)))
}

/// A sport and sub-sport by the FIT profile's names.
fn profile(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Cardio => ("training", "cardio_training"),
        Kind::Squash => ("racket", "squash"),
        Kind::Volleyball => ("volleyball", "generic"),
        Kind::Rowing => ("rowing", "indoor_rowing"),
        Kind::Running => ("running", "generic"),
        Kind::Walking => ("walking", "generic"),
    }
}

struct Bench {
    archive: Archive<FakeCard>,
    log: Option<Log<FakeFlash>>,
    options: FitOptions<'static>,
}

impl Bench {
    fn new(compressed_timestamps: bool) -> Self {
        let shape = common::shape(32, 400);
        let mut card = FakeCard::new(shape.sectors());
        common::claim(&mut card, PLACE, shape, AreaId([7; 16])).unwrap();
        Self {
            archive: common::mount(card, PLACE, shape.sectors()).unwrap(),
            log: Some(Log::mount(FakeFlash::new(16, 1)).unwrap().0),
            options: FitOptions { compressed_timestamps, ..FitOptions::new(CREATOR) },
        }
    }

    /// Records `script` and keeps it: its number in the archive.
    fn keep(&mut self, script: &Script) -> u32 {
        let mut log = self.log.take().unwrap();
        let id = log.begin(script.plan.start(script.utc, script.zone)).unwrap();
        for step in &script.steps {
            match *step {
                Second(t, sample) => log.record(t, sample).unwrap(),
                Lap(t) => log.lap(t, LapBy::Wearer).unwrap(),
                Pause(t) => log.pause(t).unwrap(),
                Resume(t) => log.resume(t).unwrap(),
                Stop(t) => log.stop(t).unwrap(),
                Reset => log = Log::mount(log.into_inner()).unwrap().0,
            }
        }
        let s = log.find(id).unwrap();
        assert!(!s.recording);
        let unit = &mut [Sector::ZERO; 8];
        let kept = block_on(keep(
            &Alone::new(&mut self.archive),
            log.flash(),
            &s,
            &self.options,
            unit,
            async || {},
        ))
        .unwrap();
        self.log = Some(log);
        kept.seq
    }

    /// The drive's files by name.
    fn drive(mut self) -> BTreeMap<String, Vec<u8>> {
        let mut table = [File::default(); 64];
        let volume = common::volume(&mut self.archive, &mut table).unwrap();
        Reader { volume, archive: self.archive }.files().0
    }
}

/// Each `recorded` is on the drive as a file that says what its `said` does, with timestamps
/// whole and compressed.
fn exports(scripts: &[(&Script, &Script)]) {
    for compressed in [false, true] {
        let mut bench = Bench::new(compressed);
        let seqs: Vec<u32> = scripts.iter().map(|(recorded, _)| bench.keep(recorded)).collect();
        let files = bench.drive();
        assert_eq!(files.len(), scripts.len());
        for (seq, (_, said)) in seqs.iter().zip(scripts) {
            let name = name(said, *seq);
            let bytes = files.get(&name).unwrap_or_else(|| panic!("{name} in {:?}", files.keys()));
            check(bytes, said, &name);
        }
    }
}

fn exports_as_recorded(scripts: &[Script]) {
    exports(&scripts.iter().map(|s| (s, s)).collect::<Vec<_>>());
}

/// The file's name: its start by the clock where it was, its sport and its nonce, here
/// `seq`.
fn name(s: &Script, seq: u32) -> String {
    let local = i64::from(s.utc) + i64::from(s.zone.unwrap_or(0)) * 900;
    let date = DateTime::from_timestamp(local, 0).unwrap().format("%Y-%m-%d-%H%M");
    format!("{date}-{}-{seq:08x}.fit", s.plan.kind().word())
}

/// A second as the file has it: no heart rate for a strap's 0, and nothing for nothing.
fn said(sample: Sample) -> Option<Sample> {
    let heart_rate = sample.heart_rate.filter(|&bpm| bpm != 0 && bpm != 255);
    let sample = Sample { heart_rate, ..sample };
    (sample != Sample::default()).then_some(sample)
}

#[derive(Debug, Default)]
struct Span {
    start: u32,
    end: u32,
    timer: u32,
    beats: Vec<u8>,
    /// The distance at its start and its end, in metres.
    distance: (f64, f64),
}

/// What a script amounts to.
#[derive(Debug, Default)]
struct Want {
    /// Records, timer events and laps in the order they happened, each with its second.
    timeline: Vec<(&'static str, u32)>,
    /// A record's fields by its second.
    records: BTreeMap<u32, BTreeMap<&'static str, f64>>,
    laps: Vec<Span>,
    session: Span,
    measures_distance: bool,
}

const EARTH_RADIUS_M: f64 = 6_371_008.8;

fn metres_between(from: (i32, i32), to: (i32, i32)) -> f64 {
    let radians = |e7: i32| (f64::from(e7) / 1e7).to_radians();
    let (lat0, lat1) = (radians(from.0), radians(to.0));
    let (half_lat, half_lon) = ((lat1 - lat0) / 2.0, (radians(to.1) - radians(from.1)) / 2.0);
    let h = half_lat.sin().powi(2) + lat0.cos() * lat1.cos() * half_lon.sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin()
}

fn semicircles(e7: i32) -> f64 {
    f64::from(e7) / 1e7 * (2_147_483_648.0 / 180.0)
}

fn want(s: &Script) -> Want {
    let mut w = Want { timeline: vec![("start", 0)], ..Want::default() };
    let (mut lap, mut session) = (Span::default(), Span::default());
    let mut running = Some(0);
    let (mut distance, mut last_position) = (0.0, None);
    let run_to = |t: u32, running: &mut Option<u32>, lap: &mut Span, session: &mut Span| {
        if let Some(since) = running.replace(t) {
            lap.timer += t - since;
            session.timer += t - since;
        }
    };
    for step in &s.steps {
        match *step {
            Second(t, sample) => {
                let Some(sample) = said(sample) else { continue };
                let mut fields = BTreeMap::from([("timestamp", f64::from(s.utc + t))]);
                if let Some(bpm) = sample.heart_rate {
                    fields.insert("heart_rate", f64::from(bpm));
                    lap.beats.push(bpm);
                    session.beats.push(bpm);
                }
                if let Some(here) = sample.position {
                    distance += last_position.map_or(0.0, |from| metres_between(from, here));
                    last_position = Some(here);
                    fields.insert("position_lat", semicircles(here.0));
                    fields.insert("position_long", semicircles(here.1));
                    fields.insert("distance", distance);
                    w.measures_distance = true;
                }
                let rower = sample.rower;
                if let Some(cm) = rower.distance_cm {
                    distance = f64::from(cm) / 100.0;
                    fields.insert("distance", distance);
                    w.measures_distance = true;
                }
                if let Some(speed) = rower.speed_mm_s {
                    fields.insert("enhanced_speed", f64::from(speed) / 1000.0);
                }
                if let Some(watts) = rower.watts {
                    fields.insert("power", f64::from(watts));
                }
                if let Some(rate) = rower.strokes_min {
                    fields.insert("cadence", f64::from(rate));
                }
                w.timeline.push(("record", t));
                assert!(w.records.insert(t, fields).is_none());
            }
            Lap(t) | Stop(t) => {
                if matches!(step, Stop(_)) {
                    w.timeline.push(("stop_all", t));
                }
                if running.is_some() {
                    run_to(t, &mut running, &mut lap, &mut session);
                }
                w.timeline.push(("lap", t));
                lap.end = t;
                lap.distance.1 = distance;
                let next = Span { start: t, distance: (distance, distance), ..Span::default() };
                w.laps.push(std::mem::replace(&mut lap, next));
            }
            Pause(t) => {
                w.timeline.push(("stop", t));
                run_to(t, &mut running, &mut lap, &mut session);
                running = None;
            }
            Resume(t) => {
                w.timeline.push(("start", t));
                running = Some(t);
            }
            Reset => panic!("a file says nothing of a reset"),
        }
    }
    session.end = w.laps.last().expect("a stop").end;
    session.distance.1 = distance;
    w.session = session;
    w
}

type Fields<'a> = BTreeMap<&'a str, &'a Value>;

fn of_kind<'a>(messages: &'a [FitDataRecord], kind: &str) -> Vec<Fields<'a>> {
    messages.iter().filter(|m| m.kind().to_string() == kind).map(fields).collect()
}

fn fields(m: &FitDataRecord) -> Fields<'_> {
    let fields: Fields = m.fields().iter().map(|f| (f.name(), f.value())).collect();
    assert_eq!(fields.len(), m.fields().len(), "a field twice in {m:?}");
    fields
}

fn number(v: &Value) -> f64 {
    match *v {
        Value::Timestamp(t) => t.timestamp() as f64,
        Value::UInt8(x) | Value::UInt8z(x) | Value::Byte(x) | Value::Enum(x) => f64::from(x),
        Value::SInt8(x) => f64::from(x),
        Value::UInt16(x) | Value::UInt16z(x) => f64::from(x),
        Value::SInt16(x) => f64::from(x),
        Value::UInt32(x) | Value::UInt32z(x) => f64::from(x),
        Value::SInt32(x) => f64::from(x),
        Value::SInt64(x) => x as f64,
        Value::Float32(x) => f64::from(x),
        Value::Float64(x) => x,
        ref v => panic!("not a number: {v:?}"),
    }
}

fn text<'a>(m: &Fields<'a>, field: &str) -> &'a str {
    match m.get(field) {
        Some(Value::String(s)) => s,
        v => panic!("{field} is not text: {v:?}"),
    }
}

/// `field` of `m` is `want`, or missing for `None`.
#[track_caller]
fn holds(m: &Fields, field: &str, want: Option<f64>, within: f64) {
    let got = m.get(field).map(|v| number(v));
    let same = match (got, want) {
        (Some(got), Some(want)) => (got - want).abs() <= within,
        (None, None) => true,
        _ => false,
    };
    assert!(same, "{field} is {got:?}, not {want:?}, in {m:?}");
}

/// A `local_date_time` as the file has it: seconds since the FIT epoch by the clock where it was.
fn local_seconds(v: &Value) -> i64 {
    let Value::Timestamp(t) = v else { panic!("not a time: {v:?}") };
    // `fitparser` reads it as the reader's own zone's.
    let epoch = NaiveDate::from_ymd_opt(1989, 12, 31).unwrap().and_hms_opt(0, 0, 0).unwrap();
    t.timestamp() - Local.from_local_datetime(&epoch).unwrap().timestamp()
}

/// A rounded average, halves up, and the most.
fn average_and_most(beats: &[u8]) -> (Option<f64>, Option<f64>) {
    let (sum, n) = (beats.iter().map(|&b| u64::from(b)).sum::<u64>(), beats.len() as u64);
    let average = (n > 0).then(|| ((2 * sum + n) / (2 * n)) as f64);
    (average, beats.iter().max().map(|&b| f64::from(b)))
}

/// How far a distance in the file may be from the one recorded: a route's is the sum of its steps
/// in whole centimetres.
fn distance_slack(s: &Script) -> f64 {
    if s.plan.gps() {
        0.012
    } else {
        1e-9
    }
}

/// A lap's or a session's times and totals.
#[track_caller]
fn spans(m: &Fields, span: &Span, s: &Script, w: &Want) {
    let at = |t: u32| Some(f64::from(s.utc + t));
    holds(m, "start_time", at(span.start), 0.0);
    holds(m, "timestamp", at(span.end), 0.0);
    holds(m, "total_elapsed_time", Some(f64::from(span.end - span.start)), 1e-9);
    holds(m, "total_timer_time", Some(f64::from(span.timer)), 1e-9);
    let (average, most) = average_and_most(&span.beats);
    holds(m, "avg_heart_rate", average, 0.0);
    holds(m, "max_heart_rate", most, 0.0);
    let distance = w.measures_distance.then_some(span.distance.1 - span.distance.0);
    holds(m, "total_distance", distance, 2.0 * distance_slack(s));
    let (sport, sub_sport) = profile(s.plan.kind());
    assert_eq!((text(m, "sport"), text(m, "sub_sport")), (sport, sub_sport));
}

fn check(bytes: &[u8], s: &Script, name: &str) {
    let w = want(s);
    let at = |t: u32| Some(f64::from(s.utc + t));
    let end = w.session.end;

    assert_eq!(&bytes[8..12], b".FIT", "{name}");
    let data = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    assert_eq!(bytes.len(), usize::from(bytes[0]) + data + 2, "{name}: the header's sizes");
    let messages = fitparser::from_bytes(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));

    let kinds: Vec<String> = messages.iter().map(|m| m.kind().to_string()).collect();
    assert_eq!(kinds.first().map(String::as_str), Some("file_id"), "{name}");
    assert_eq!(kinds.last().map(String::as_str), Some("activity"), "{name}");
    for once in ["file_id", "device_info", "sport", "session", "activity"] {
        assert_eq!(kinds.iter().filter(|k| *k == once).count(), 1, "{name}: one {once}");
    }
    let (sport, sub_sport) = profile(s.plan.kind());

    let id = &of_kind(&messages, "file_id")[0];
    assert_eq!((text(id, "type"), text(id, "manufacturer")), ("activity", "una_watch"), "{name}");
    holds(id, "product", Some(1.0), 0.0);
    holds(id, "serial_number", Some(f64::from(SERIAL)), 0.0);
    holds(id, "time_created", at(0), 0.0);
    let device = &of_kind(&messages, "device_info")[0];
    assert_eq!(
        (text(device, "manufacturer"), text(device, "product_name")),
        ("una_watch", "UNA Watch")
    );
    holds(device, "product", Some(1.0), 0.0);
    holds(device, "serial_number", Some(f64::from(SERIAL)), 0.0);
    holds(device, "software_version", Some(0.7), 1e-9);
    let named = &of_kind(&messages, "sport")[0];
    assert_eq!((text(named, "sport"), text(named, "sub_sport")), (sport, sub_sport), "{name}");

    let mut timeline = Vec::new();
    for m in &messages {
        let kind = m.kind().to_string();
        let m = fields(m);
        let what = match kind.as_str() {
            "record" => "record",
            "lap" => "lap",
            "event" => {
                assert_eq!(text(&m, "event"), "timer", "{name}");
                match text(&m, "event_type") {
                    "start" => "start",
                    "stop" => "stop",
                    "stop_all" => "stop_all",
                    other => panic!("{name}: a timer event {other}"),
                }
            }
            _ => continue,
        };
        let second = number(m["timestamp"]) - f64::from(s.utc);
        assert!(second >= 0.0 && second.fract() == 0.0, "{name}: {kind} at {second}");
        timeline.push((what, second as u32));
    }
    assert_eq!(timeline, w.timeline, "{name}");

    let records = of_kind(&messages, "record");
    assert_eq!(records.len(), w.records.len(), "{name}");
    for (m, (t, want)) in records.iter().zip(&w.records) {
        assert!(m.keys().eq(want.keys()), "{name} at {t}: {m:?}, not {want:?}");
        for (field, &want) in want {
            let within = match *field {
                "position_lat" | "position_long" => 0.5,
                "distance" => distance_slack(s),
                _ => 1e-9,
            };
            holds(m, field, Some(want), within);
        }
    }

    let laps = of_kind(&messages, "lap");
    assert_eq!(laps.len(), w.laps.len(), "{name}");
    for (n, (m, lap)) in laps.iter().zip(&w.laps).enumerate() {
        holds(m, "message_index", Some(n as f64), 0.0);
        spans(m, lap, s, &w);
    }
    let session = &of_kind(&messages, "session")[0];
    spans(session, &w.session, s, &w);
    holds(session, "first_lap_index", Some(0.0), 0.0);
    holds(session, "num_laps", Some(w.laps.len() as f64), 0.0);

    let activity = &of_kind(&messages, "activity")[0];
    holds(activity, "timestamp", at(end), 0.0);
    holds(activity, "total_timer_time", Some(f64::from(w.session.timer)), 1e-9);
    holds(activity, "num_sessions", Some(1.0), 0.0);
    let local = activity.get("local_timestamp").map(|v| local_seconds(v));
    let zoned = |q: i8| i64::from(s.utc + end) - FIT_EPOCH + i64::from(q) * 900;
    assert_eq!(local, s.zone.map(zoned), "{name}: the end by the clock where it was");
}

#[test]
fn laps_and_pauses_are_where_they_were_recorded() {
    let mut steps = Vec::new();
    // Seconds without a reading, and with a strap's 0.
    let beat = |t: u32| match t % 11 {
        3 => Sample::default(),
        7 => hr(0),
        _ => hr(100 + (t * 13 % 70) as u8),
    };
    let seconds = |r: std::ops::Range<u32>| r.map(|t| Second(t, beat(t)));
    steps.extend(seconds(0..300));
    steps.push(Lap(300));
    steps.extend(seconds(300..500));
    steps.push(Pause(500));
    // A lap while paused.
    steps.push(Lap(560));
    steps.push(Resume(620));
    steps.extend(seconds(620..720));
    steps.extend(seconds(740..790));
    steps.push(Lap(790));
    steps.extend(seconds(790..800));
    steps.push(Pause(800));
    steps.push(Stop(830));
    let s = Script::new(Kind::Cardio, steps);
    let w = want(&s);
    assert_eq!((w.session.end, w.session.timer), (830, 680));
    assert_eq!(w.laps.iter().map(|l| l.timer).collect::<Vec<_>>(), [300, 200, 170, 10]);
    exports_as_recorded(&[s]);
}

#[test]
fn seconds_without_a_heart_rate_stay_missing() {
    let mut sparse = vec![Second(0, hr(61)), Second(40, hr(62)), Second(41, hr(63))];
    sparse.push(Second(300, hr(64)));
    sparse.extend((301..400).map(|t| Second(t, Sample::default())));
    sparse.extend([Second(400, hr(65)), Stop(401)]);
    let mut none: Vec<Step> = (0..60).map(|t| Second(t, Sample::default())).collect();
    none.push(Stop(60));
    let scripts = [
        Script::new(Kind::Cardio, sparse),
        Script::new(Kind::Cardio, none),
        Script::new(Kind::Cardio, vec![Lap(30), Stop(90)]),
    ];
    assert_eq!(want(&scripts[0]).records.len(), 5);
    assert!(want(&scripts[1]).records.is_empty());
    exports_as_recorded(&scripts);
}

#[test]
fn the_shortest_workouts_export() {
    exports_as_recorded(&[
        Script::new(Kind::Cardio, vec![Stop(0)]),
        Script::new(Kind::Cardio, vec![Second(0, hr(120)), Stop(1)]),
    ]);
}

#[test]
fn a_workout_across_pages_of_the_log_exports_whole() {
    let mut steps = Vec::new();
    for lap in 0..12 {
        steps.extend(beats(lap * 1000..(lap + 1) * 1000));
        steps.push(Lap((lap + 1) * 1000));
    }
    steps.push(Stop(12_000));
    exports_as_recorded(&[Script::new(Kind::Cardio, steps)]);
}

#[test]
fn a_row_exports_what_the_rower_gave() {
    let mut steps = Vec::new();
    let stroke = |t: u32| {
        let rower = Rower {
            distance_cm: Some(t * 431 + t % 7),
            speed_mm_s: Some(4000 + (t * 37 % 900) as u16),
            watts: Some(150 + (t * 11 % 200) as u16),
            strokes_min: Some(20 + (t % 15) as u8),
        };
        let at_rest = Rower { speed_mm_s: Some(0), watts: Some(0), strokes_min: Some(0), ..rower };
        let sample = match t % 13 {
            // Nothing from the rower, nothing at all, a rower at rest, and parts of a reading.
            2 => hr(140),
            5 => Sample::default(),
            6 => Sample { heart_rate: None, rower: at_rest, ..Sample::default() },
            8 => Sample { rower: Rower { speed_mm_s: None, ..rower }, ..Sample::default() },
            9 => Sample { rower: Rower { distance_cm: None, ..rower }, ..hr(141) },
            10 => Sample { rower: Rower { watts: None, strokes_min: None, ..rower }, ..hr(0) },
            _ => Sample { rower, ..hr(120 + (t % 60) as u8) },
        };
        Second(t, sample)
    };
    steps.extend((0..700).map(stroke));
    steps.push(Lap(700));
    steps.extend((700..900).map(stroke));
    steps.push(Pause(900));
    steps.push(Resume(960));
    steps.extend((960..1500).map(stroke));
    steps.push(Stop(1500));
    exports_as_recorded(&[Script::new(Kind::Rowing, steps)]);
}

#[test]
fn a_route_exports_with_and_without_a_fix() {
    let route =
        |steps| Script { plan: Plan::new(Kind::Cardio, true), ..Script::new(Kind::Cardio, steps) };
    let here = |t: u32| (455_000_000 + t as i32 * 271, -756_000_000 - t as i32 * 389);
    let fix = |t: u32, at: u32, heart_rate: Option<u8>| {
        Second(t, Sample { heart_rate, position: Some(here(at)), ..Sample::default() })
    };
    let mut steps: Vec<Step> = (0..5).map(|t| Second(t, hr(100))).collect();
    steps.extend((5..1200).map(|t| fix(t, t, (t % 9 != 0).then_some(110 + (t % 50) as u8))));
    steps.push(Lap(1200));
    // The fix is lost, with and without a heart rate, and found again elsewhere.
    steps.extend(
        (1200..1230).map(|t| Second(t, if t % 2 == 0 { hr(130) } else { Sample::default() })),
    );
    steps.extend((1230..2400).map(|t| fix(t, t + 400, Some(125))));
    steps.push(Stop(2400));
    let mut never: Vec<Step> = (0..90).map(|t| Second(t, hr(99))).collect();
    never.push(Stop(90));
    exports_as_recorded(&[route(steps), route(never)]);
}

#[test]
fn each_sport_is_the_files_and_its_names() {
    let scripts: Vec<Script> = Kind::ALL
        .into_iter()
        .zip(0..)
        .map(|(kind, n)| {
            Script::new(kind, vec![Second(0, hr(100)), Stop(5)]).at(MORNING + n * 3600, Some(4))
        })
        .collect();
    exports_as_recorded(&scripts);
}

#[test]
fn a_start_is_dated_by_the_clock_where_it_was() {
    let short = || Script::new(Kind::Squash, beats(0..10).chain([Stop(10)]).collect());
    let scripts = [
        // 2026-12-31 23:59:58 UTC.
        short().at(1_798_761_598, Some(0)),
        short().at(1_798_761_598, None),
        short().at(1_798_761_598, Some(4)),
        // 23:59:58 on the 31st, five hours west.
        short().at(1_798_779_598, Some(-20)),
        // 23:59:30 and midnight, five and three quarter hours east.
        short().at(1_798_740_870, Some(23)),
        short().at(1_798_740_900, Some(23)),
        short().at(1_798_761_600, None),
        short().at(1_798_761_600, Some(56)),
        short().at(1_798_761_600, Some(-48)),
    ];
    let names: Vec<String> = scripts.iter().zip(1..).map(|(s, seq)| name(s, seq)).collect();
    assert_eq!(
        names,
        [
            "2026-12-31-2359-squash-00000001.fit",
            "2026-12-31-2359-squash-00000002.fit",
            "2027-01-01-0059-squash-00000003.fit",
            "2026-12-31-2359-squash-00000004.fit",
            "2026-12-31-2359-squash-00000005.fit",
            "2027-01-01-0000-squash-00000006.fit",
            "2027-01-01-0000-squash-00000007.fit",
            "2027-01-01-1400-squash-00000008.fit",
            "2026-12-31-1200-squash-00000009.fit",
        ]
    );
    exports_as_recorded(&scripts);
}

#[test]
fn a_file_with_a_byte_changed_does_not_decode() {
    let mut bench = Bench::new(false);
    bench.keep(&Script::new(Kind::Cardio, beats(0..50).chain([Stop(50)]).collect()));
    let bytes = bench.drive().into_values().next().unwrap();
    assert!(fitparser::from_bytes(&bytes).is_ok());
    for at in [0, 5, 13, bytes.len() / 2, bytes.len() - 20, bytes.len() - 1] {
        let mut changed = bytes.clone();
        changed[at] ^= 0x10;
        assert!(fitparser::from_bytes(&changed).is_err(), "byte {at}");
    }
}

/// A reset loses the seconds not yet in the log, and the file ends where the log does.
#[test]
fn a_workout_a_reset_cut_exports_as_the_log_held_it() {
    let cardio = |steps: Vec<Step>| Script::new(Kind::Cardio, steps);
    let row = |t: u32| {
        let rower = Rower { distance_cm: Some(t * 400), ..Rower::default() };
        Second(t, Sample { rower, ..hr(130) })
    };
    let cut = [
        // Eleven heart rates to a quad-word.
        (
            cardio(beats(0..100).chain([Reset]).collect()),
            cardio(beats(0..99).chain([Stop(99)]).collect()),
        ),
        (cardio(beats(0..5).chain([Reset]).collect()), cardio(vec![Stop(0)])),
        (cardio(vec![Reset]), cardio(vec![Stop(0)])),
        (
            cardio(beats(0..30).chain(beats(500..520)).chain([Reset]).collect()),
            cardio(beats(0..30).chain(beats(500..511)).chain([Stop(511)]).collect()),
        ),
        (
            cardio(beats(0..50).chain([Pause(50), Reset]).collect()),
            cardio(beats(0..50).chain([Pause(50), Stop(50)]).collect()),
        ),
        (
            cardio(beats(0..50).chain([Pause(50), Resume(80), Reset]).collect()),
            cardio(beats(0..50).chain([Pause(50), Resume(80), Stop(80)]).collect()),
        ),
        (
            cardio(beats(0..50).chain([Lap(50)]).chain(beats(50..58)).chain([Reset]).collect()),
            cardio(beats(0..50).chain([Lap(50), Stop(50)]).collect()),
        ),
        // A rower's second to a quad-word.
        (
            Script::new(Kind::Rowing, (0..20).map(row).chain([Reset]).collect()),
            Script::new(Kind::Rowing, (0..20).map(row).chain([Stop(20)]).collect()),
        ),
    ];
    exports(&cut.iter().map(|(recorded, said)| (recorded, said)).collect::<Vec<_>>());
}

#[test]
fn laps_and_pauses_in_one_second_export() {
    let steps = vec![
        Second(0, hr(100)),
        Lap(1),
        Lap(1),
        Pause(1),
        Resume(1),
        Second(1, hr(101)),
        Pause(2),
        Lap(2),
        Resume(5),
        Lap(5),
        Second(5, hr(102)),
        Lap(6),
        Stop(6),
    ];
    exports_as_recorded(&[Script::new(Kind::Cardio, steps)]);
}

#[test]
fn a_rowers_least_and_most_export() {
    let least =
        Rower { distance_cm: Some(0), speed_mm_s: Some(0), watts: Some(0), strokes_min: Some(0) };
    let most = Rower {
        distance_cm: Some(u32::MAX - 1),
        speed_mm_s: Some(65_534),
        watts: Some(65_534),
        strokes_min: Some(254),
    };
    let steps = vec![
        Second(0, Sample { rower: least, ..hr(1) }),
        Second(1, Sample { rower: most, ..hr(254) }),
        Stop(2),
    ];
    exports_as_recorded(&[Script::new(Kind::Rowing, steps)]);
}
