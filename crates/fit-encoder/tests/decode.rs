//! Files this crate writes, read back by `fitparser` and `rustyfit`, which check the CRCs and
//! name every field, so these tests also check the hand-written message and field numbers.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use std::collections::BTreeMap;
use std::convert::Infallible;

use fit_encoder::{
    Device, Manufacturer, Options, Record, Sink, Sport, SubSport, Timestamp, Writer,
};
use fitparser::{FitDataRecord, Value};
use proptest::prelude::*;
use rustyfit::profile::{mesgdef, typedef};

#[derive(Default)]
struct VecSink(Vec<u8>);

impl Sink for VecSink {
    type Error = Infallible;
    fn write(&mut self, bytes: &[u8]) -> Result<(), Infallible> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }
}

/// One call on the writer.
#[derive(Clone, Copy, Debug)]
enum Step {
    Start(Timestamp),
    Session(Timestamp, Sport, SubSport),
    Record(Record),
    Lap(Timestamp),
    Pause(Timestamp),
    Resume(Timestamp),
    End(Timestamp),
}

fn creator() -> Device<'static> {
    Device::new(Manufacturer::DEVELOPMENT, PRODUCT)
        .serial_number(SERIAL)
        .software_version(123)
        .product_name("fit-encoder test")
}

fn emit(w: &mut Writer<'_>, steps: &[Step]) -> Result<(), fit_encoder::Error> {
    for &step in steps {
        match step {
            Step::Start(t) => w.start(t, &creator()),
            Step::Session(t, sport, sub) => w.session(t, sport, sub),
            Step::Record(r) => w.record(&r),
            Step::Lap(t) => w.lap(t),
            Step::Pause(t) => w.pause(t),
            Step::Resume(t) => w.resume(t),
            Step::End(t) => w.end(t),
        }?;
    }
    Ok(())
}

/// Writes the messages, checks the size held, and that one pass writes the same bytes.
fn encode(options: Options, steps: &[Step]) -> Vec<u8> {
    let options = options.utc_offset(UTC_OFFSET);
    let size = fit_encoder::size(options, |w| emit(w, steps)).unwrap();
    let out = fit_encoder::write(VecSink::default(), options, |w| emit(w, steps)).unwrap().0;
    assert_eq!(out.len(), size as usize, "the sized length is the file's");
    assert_eq!(fit_encoder::to_vec(options, |w| emit(w, steps)).unwrap(), out, "one pass");
    out
}

/// 2025-12-01T12:00:00Z.
const START_UNIX: i64 = 1_764_590_400;
const SERIAL: u32 = 0x5EED_0001;
const PRODUCT: u16 = 0x0F17;
const UTC_OFFSET: i32 = -5 * 3600;

fn at(offset: u32) -> Timestamp {
    Timestamp::from_unix(START_UNIX + i64::from(offset)).unwrap()
}

fn hr(t: u32) -> u8 {
    u8::try_from(95 + (t * 7) % 80).unwrap()
}

/// What a workout should decode to.
#[derive(Debug, PartialEq)]
struct Summary {
    start: i64,
    end: i64,
    elapsed_ms: u32,
    timer_ms: u32,
    avg: u8,
    max: u8,
}

#[derive(Debug)]
struct Workout {
    steps: Vec<Step>,
    records: Vec<(i64, u8)>,
    events: Vec<(i64, u8, u8)>,
    laps: Vec<Summary>,
    session: Summary,
    sport: (Sport, SubSport),
}

fn summarise(records: &[(i64, u8)], start: u32, end: u32, segments: &[(u32, u32)]) -> Summary {
    let (s, e) = (START_UNIX + i64::from(start), START_UNIX + i64::from(end));
    let hrs: Vec<u32> =
        records.iter().filter(|(t, _)| (s..e).contains(t)).map(|&(_, h)| u32::from(h)).collect();
    let timer: u32 = segments.iter().map(|&(a, b)| b.min(end).saturating_sub(a.max(start))).sum();
    Summary {
        start: s,
        end: e,
        elapsed_ms: (end - start) * 1000,
        timer_ms: timer * 1000,
        avg: u8::try_from((hrs.iter().sum::<u32>() + hrs.len() as u32 / 2) / hrs.len() as u32)
            .unwrap(),
        max: u8::try_from(*hrs.iter().max().unwrap()).unwrap(),
    }
}

/// An activity of one session: records at 1 Hz while the timer runs in `segments` (offsets in
/// seconds, end exclusive), paused between them, and laps ending at `lap_ends`, the last at the
/// end of the last segment.
fn workout(segments: &[(u32, u32)], lap_ends: &[u32], sport: (Sport, SubSport)) -> Workout {
    let end = segments.last().unwrap().1;
    assert_eq!(*lap_ends.last().unwrap(), end);
    let mut records = Vec::new();
    let mut events = vec![(START_UNIX, 0, 0)];
    // (time, order, step): at one time, pauses, laps, resumes, then records.
    let mut timeline: Vec<(u32, u8, Step)> = Vec::new();
    for (i, &(a, b)) in segments.iter().enumerate() {
        if i > 0 {
            timeline.push((a, 2, Step::Resume(at(a))));
            events.push((START_UNIX + i64::from(a), 0, 0));
        }
        for t in a..b {
            timeline.push((t, 3, Step::Record(Record::new(at(t)).heart_rate(hr(t)))));
            records.push((START_UNIX + i64::from(t), hr(t)));
        }
        let last = i == segments.len() - 1;
        if !last {
            timeline.push((b, 0, Step::Pause(at(b))));
        }
        events.push((START_UNIX + i64::from(b), 0, if last { 4 } else { 1 }));
    }
    let mut laps = Vec::new();
    let mut lap_start = 0;
    for &e in lap_ends {
        laps.push(summarise(&records, lap_start, e, segments));
        if e != end {
            timeline.push((e, 1, Step::Lap(at(e))));
        }
        lap_start = e;
    }
    timeline.sort_by_key(|(t, order, _)| (*t, *order));

    let session = summarise(&records, 0, end, segments);
    let mut steps = vec![Step::Start(at(0)), Step::Session(at(0), sport.0, sport.1)];
    steps.extend(timeline.into_iter().map(|(_, _, s)| s));
    steps.push(Step::End(at(end)));
    Workout { steps, records, events, laps, session, sport }
}

// fitparser

fn fields(r: &FitDataRecord) -> BTreeMap<String, Value> {
    r.fields().iter().map(|f| (f.name().to_owned(), f.value().clone())).collect()
}

fn of_kind(recs: &[FitDataRecord], kind: &str) -> Vec<BTreeMap<String, Value>> {
    recs.iter().filter(|r| r.kind().to_string() == kind).map(fields).collect()
}

fn time(v: &Value) -> i64 {
    match v {
        Value::Timestamp(t) => t.timestamp(),
        v => panic!("not a timestamp: {v:?}"),
    }
}

fn text(v: &Value) -> String {
    v.to_string()
}

fn secs(v: &Value) -> f64 {
    match v {
        Value::Float64(f) => *f,
        v => panic!("not scaled: {v:?}"),
    }
}

fn uint(v: &Value) -> u64 {
    match v {
        Value::UInt8(n) | Value::Enum(n) => u64::from(*n),
        Value::UInt16(n) => u64::from(*n),
        Value::UInt32(n) | Value::UInt32z(n) => u64::from(*n),
        Value::SInt64(n) => u64::try_from(*n).unwrap(),
        v => panic!("not an integer: {v:?}"),
    }
}

fn sport_names(sport: (Sport, SubSport)) -> (&'static str, &'static str) {
    match sport {
        (Sport::TRAINING, SubSport::CARDIO_TRAINING) => ("training", "cardio_training"),
        (Sport::RUNNING, SubSport::TREADMILL) => ("running", "treadmill"),
        (Sport::ROWING, SubSport::INDOOR_ROWING) => ("rowing", "indoor_rowing"),
        s => panic!("{s:?}"),
    }
}

fn check_fitparser(bytes: &[u8], w: &Workout) {
    let recs = fitparser::from_bytes(bytes).expect("fitparser decodes it");
    let kinds: Vec<String> = recs.iter().map(|r| r.kind().to_string()).collect();
    assert_eq!(kinds.first().map(String::as_str), Some("file_id"));
    assert_eq!(kinds.last().map(String::as_str), Some("activity"));

    let id = &of_kind(&recs, "file_id")[0];
    assert_eq!(text(&id["type"]), "activity");
    assert_eq!(text(&id["manufacturer"]), "development");
    assert_eq!(uint(&id["product"]), u64::from(PRODUCT));
    assert_eq!(uint(&id["serial_number"]), u64::from(SERIAL));
    assert_eq!(time(&id["time_created"]), START_UNIX);

    let info = &of_kind(&recs, "device_info")[0];
    assert_eq!(time(&info["timestamp"]), START_UNIX);
    assert_eq!(text(&info["device_index"]), "creator");
    assert_eq!(text(&info["manufacturer"]), "development");
    assert_eq!(uint(&info["serial_number"]), u64::from(SERIAL));
    assert_eq!(uint(&info["product"]), u64::from(PRODUCT));
    assert!((secs(&info["software_version"]) - 1.23).abs() < 1e-9);
    assert_eq!(text(&info["product_name"]), "fit-encoder test");

    let events: Vec<(i64, String, String)> = of_kind(&recs, "event")
        .iter()
        .map(|e| (time(&e["timestamp"]), text(&e["event"]), text(&e["event_type"])))
        .collect();
    let want: Vec<(i64, String, String)> = w
        .events
        .iter()
        .map(|&(t, _, ty)| {
            let ty = match ty {
                0 => "start",
                1 => "stop",
                _ => "stop_all",
            };
            (t, "timer".to_owned(), ty.to_owned())
        })
        .collect();
    assert_eq!(events, want);

    let records: Vec<(i64, u8)> = of_kind(&recs, "record")
        .iter()
        .map(|r| (time(&r["timestamp"]), u8::try_from(uint(&r["heart_rate"])).unwrap()))
        .collect();
    assert_eq!(records, w.records);

    let (sport, sub_sport) = sport_names(w.sport);
    let summary = |m: &BTreeMap<String, Value>, avg: &str, max: &str| Summary {
        start: time(&m["start_time"]),
        end: time(&m["timestamp"]),
        elapsed_ms: (secs(&m["total_elapsed_time"]) * 1000.0).round() as u32,
        timer_ms: (secs(&m["total_timer_time"]) * 1000.0).round() as u32,
        avg: u8::try_from(uint(&m[avg])).unwrap(),
        max: u8::try_from(uint(&m[max])).unwrap(),
    };
    let laps = of_kind(&recs, "lap");
    assert_eq!(laps.len(), w.laps.len());
    for (i, (lap, want)) in laps.iter().zip(&w.laps).enumerate() {
        assert_eq!(&summary(lap, "avg_heart_rate", "max_heart_rate"), want);
        assert_eq!(uint(&lap["message_index"]), i as u64);
        assert_eq!(text(&lap["event"]), "lap");
        assert_eq!(text(&lap["event_type"]), "stop");
        assert_eq!(text(&lap["sport"]), sport);
        assert_eq!(text(&lap["sub_sport"]), sub_sport);
    }

    let sessions = of_kind(&recs, "session");
    assert_eq!(sessions.len(), 1);
    let s = &sessions[0];
    assert_eq!(summary(s, "avg_heart_rate", "max_heart_rate"), w.session);
    assert_eq!(uint(&s["message_index"]), 0);
    assert_eq!(text(&s["event"]), "session");
    assert_eq!(text(&s["event_type"]), "stop");
    assert_eq!(text(&s["sport"]), sport);
    assert_eq!(text(&s["sub_sport"]), sub_sport);
    assert_eq!(uint(&s["first_lap_index"]), 0);
    assert_eq!(uint(&s["num_laps"]), w.laps.len() as u64);

    let activities = of_kind(&recs, "activity");
    assert_eq!(activities.len(), 1);
    let a = &activities[0];
    assert_eq!(time(&a["timestamp"]), w.session.end);
    assert_eq!((secs(&a["total_timer_time"]) * 1000.0).round() as u32, w.session.timer_ms);
    assert_eq!(uint(&a["num_sessions"]), 1);
    assert_eq!(text(&a["type"]), "manual");
    assert_eq!(text(&a["event"]), "activity");
    assert_eq!(text(&a["event_type"]), "stop");
    assert!(a.contains_key("local_timestamp"), "{a:?}");
}

// rustyfit

fn check_rustyfit(bytes: &[u8], w: &Workout) {
    use rustyfit::Decoder;
    let fit = Decoder::new().decode(bytes).expect("rustyfit decodes it").expect("one file");
    let fit_secs = |t: i64| u32::try_from(t - fit_encoder::FIT_EPOCH_UNIX).unwrap();
    let mut by_kind: BTreeMap<u16, Vec<&rustyfit::proto::Message>> = BTreeMap::new();
    for m in &fit.messages {
        by_kind.entry(m.num.0).or_default().push(m);
    }
    let one = |n: u16| by_kind[&n].as_slice();

    let id = mesgdef::FileId::from(one(0)[0]);
    assert_eq!(id.r#type, typedef::File::ACTIVITY);
    assert_eq!(id.manufacturer, typedef::Manufacturer::DEVELOPMENT);
    assert_eq!((id.product, id.serial_number), (PRODUCT, SERIAL));
    assert_eq!(id.time_created.0, fit_secs(START_UNIX));

    let info = mesgdef::DeviceInfo::from(one(23)[0]);
    assert_eq!(info.device_index, typedef::DeviceIndex::CREATOR);
    assert_eq!(info.manufacturer, typedef::Manufacturer::DEVELOPMENT);
    assert_eq!((info.product, info.serial_number, info.software_version), (PRODUCT, SERIAL, 123));
    assert_eq!(&*info.product_name, "fit-encoder test");

    let events: Vec<(u32, typedef::Event, typedef::EventType)> = one(21)
        .iter()
        .map(|m| mesgdef::Event::from(*m))
        .map(|e| (e.timestamp.0, e.event, e.event_type))
        .collect();
    let want: Vec<_> = w
        .events
        .iter()
        .map(|&(t, _, ty)| {
            let ty = match ty {
                0 => typedef::EventType::START,
                1 => typedef::EventType::STOP,
                _ => typedef::EventType::STOP_ALL,
            };
            (fit_secs(t), typedef::Event::TIMER, ty)
        })
        .collect();
    assert_eq!(events, want);

    let records: Vec<(u32, u8)> = one(20)
        .iter()
        .map(|m| mesgdef::Record::from(*m))
        .map(|r| (r.timestamp.0, r.heart_rate))
        .collect();
    let want: Vec<(u32, u8)> = w.records.iter().map(|&(t, h)| (fit_secs(t), h)).collect();
    assert_eq!(records, want);

    let (sport, sub_sport) = match w.sport {
        (Sport::TRAINING, SubSport::CARDIO_TRAINING) => {
            (typedef::Sport::TRAINING, typedef::SubSport::CARDIO_TRAINING)
        }
        (Sport::RUNNING, SubSport::TREADMILL) => {
            (typedef::Sport::RUNNING, typedef::SubSport::TREADMILL)
        }
        (Sport::ROWING, SubSport::INDOOR_ROWING) => {
            (typedef::Sport::ROWING, typedef::SubSport::INDOOR_ROWING)
        }
        s => panic!("{s:?}"),
    };
    let laps: Vec<mesgdef::Lap> = one(19).iter().map(|m| mesgdef::Lap::from(*m)).collect();
    assert_eq!(laps.len(), w.laps.len());
    for (i, (lap, want)) in laps.iter().zip(&w.laps).enumerate() {
        assert_eq!(lap.message_index.0, u16::try_from(i).unwrap());
        assert_eq!((lap.start_time.0, lap.timestamp.0), (fit_secs(want.start), fit_secs(want.end)));
        assert_eq!(
            (lap.total_elapsed_time, lap.total_timer_time),
            (want.elapsed_ms, want.timer_ms)
        );
        assert_eq!((lap.avg_heart_rate, lap.max_heart_rate), (want.avg, want.max));
        assert_eq!((lap.event, lap.event_type), (typedef::Event::LAP, typedef::EventType::STOP));
        assert_eq!((lap.sport, lap.sub_sport), (sport, sub_sport));
    }

    let s = mesgdef::Session::from(one(18)[0]);
    let want = &w.session;
    assert_eq!(s.message_index.0, 0);
    assert_eq!((s.start_time.0, s.timestamp.0), (fit_secs(want.start), fit_secs(want.end)));
    assert_eq!((s.total_elapsed_time, s.total_timer_time), (want.elapsed_ms, want.timer_ms));
    assert_eq!((s.avg_heart_rate, s.max_heart_rate), (want.avg, want.max));
    assert_eq!((s.event, s.event_type), (typedef::Event::SESSION, typedef::EventType::STOP));
    assert_eq!((s.sport, s.sub_sport), (sport, sub_sport));
    assert_eq!((s.first_lap_index, s.num_laps), (0, u16::try_from(w.laps.len()).unwrap()));

    let a = mesgdef::Activity::from(one(34)[0]);
    assert_eq!(a.timestamp.0, fit_secs(want.end));
    assert_eq!(a.total_timer_time, want.timer_ms);
    assert_eq!(a.num_sessions, 1);
    assert_eq!(a.r#type, typedef::Activity::MANUAL);
    assert_eq!((a.event, a.event_type), (typedef::Event::ACTIVITY, typedef::EventType::STOP));
    assert_eq!(
        i64::from(a.local_timestamp.0),
        i64::from(fit_secs(want.end)) + i64::from(UTC_OFFSET)
    );
}

fn check(bytes: &[u8], w: &Workout) {
    check_fitparser(bytes, w);
    check_rustyfit(bytes, w);
}

#[test]
fn an_hour_of_indoor_cardio_heart_rate() {
    let w = workout(&[(0, 3600)], &[3600], (Sport::TRAINING, SubSport::CARDIO_TRAINING));
    let bytes = encode(Options::new(), &w.steps);
    check(&bytes, &w);
    assert_eq!(w.records.len(), 3600);
    // 6 bytes a record with normal headers.
    assert!(bytes.len() < 3600 * 6 + 400, "{} bytes", bytes.len());
}

#[test]
fn laps_and_a_pause() {
    // A lap ends mid-segment, one spans the two-minute pause.
    let w =
        workout(&[(0, 600), (720, 1500)], &[400, 900, 1500], (Sport::RUNNING, SubSport::TREADMILL));
    let bytes = encode(Options::new(), &w.steps);
    check(&bytes, &w);
    assert_eq!(w.session.elapsed_ms, 1_500_000);
    assert_eq!(w.session.timer_ms, 1_380_000);
    assert_eq!(w.laps[1].timer_ms, 380_000);
}

#[test]
fn compressed_timestamps() {
    let sport = (Sport::ROWING, SubSport::INDOOR_ROWING);
    let w = workout(&[(0, 600), (720, 1500)], &[400, 900, 1500], sport);
    let normal = encode(Options::new(), &w.steps);
    let bytes = encode(Options::new().compressed_timestamps(true), &w.steps);
    check(&bytes, &w);
    // 2 bytes a record instead of 6.
    assert!(bytes.len() * 2 < normal.len(), "{} against {}", bytes.len(), normal.len());

    let hour = workout(&[(0, 3600)], &[3600], sport);
    let bytes = encode(Options::new().compressed_timestamps(true), &hour.steps);
    check(&bytes, &hour);
    assert!(bytes.len() < 3600 * 2 + 500, "{} bytes", bytes.len());
}

#[test]
fn a_damaged_file_is_refused() {
    let w = workout(&[(0, 60)], &[60], (Sport::TRAINING, SubSport::CARDIO_TRAINING));
    let bytes = encode(Options::new(), &w.steps);
    // One record's heart rate changed: only the CRC can tell.
    let mut bad = bytes.clone();
    let at = bad.len() - 40;
    bad[at] ^= 0x01;
    assert!(fitparser::from_bytes(&bad).is_err());
    assert!(rustyfit::Decoder::new().decode(&bad[..]).is_err());
    // And a truncated file.
    assert!(fitparser::from_bytes(&bytes[..bytes.len() / 2]).is_err());
    assert!(rustyfit::Decoder::new().decode(&bytes[..bytes.len() / 2]).is_err());
}

/// Every named sport and sub-sport, against both decoders' names for its number.
#[test]
fn sport_numbers() {
    let sports = [
        (Sport::GENERIC, "generic", typedef::Sport::GENERIC),
        (Sport::RUNNING, "running", typedef::Sport::RUNNING),
        (Sport::CYCLING, "cycling", typedef::Sport::CYCLING),
        (Sport::TRANSITION, "transition", typedef::Sport::TRANSITION),
        (Sport::FITNESS_EQUIPMENT, "fitness_equipment", typedef::Sport::FITNESS_EQUIPMENT),
        (Sport::SWIMMING, "swimming", typedef::Sport::SWIMMING),
        (Sport::TRAINING, "training", typedef::Sport::TRAINING),
        (Sport::WALKING, "walking", typedef::Sport::WALKING),
        (Sport::ROWING, "rowing", typedef::Sport::ROWING),
        (Sport::HIKING, "hiking", typedef::Sport::HIKING),
    ];
    let subs = [
        (SubSport::GENERIC, "generic", typedef::SubSport::GENERIC),
        (SubSport::TREADMILL, "treadmill", typedef::SubSport::TREADMILL),
        (SubSport::STREET, "street", typedef::SubSport::STREET),
        (SubSport::TRAIL, "trail", typedef::SubSport::TRAIL),
        (SubSport::TRACK, "track", typedef::SubSport::TRACK),
        (SubSport::SPIN, "spin", typedef::SubSport::SPIN),
        (SubSport::INDOOR_CYCLING, "indoor_cycling", typedef::SubSport::INDOOR_CYCLING),
        (SubSport::ROAD, "road", typedef::SubSport::ROAD),
        (SubSport::MOUNTAIN, "mountain", typedef::SubSport::MOUNTAIN),
        (SubSport::INDOOR_ROWING, "indoor_rowing", typedef::SubSport::INDOOR_ROWING),
        (SubSport::ELLIPTICAL, "elliptical", typedef::SubSport::ELLIPTICAL),
        (SubSport::STAIR_CLIMBING, "stair_climbing", typedef::SubSport::STAIR_CLIMBING),
        (SubSport::LAP_SWIMMING, "lap_swimming", typedef::SubSport::LAP_SWIMMING),
        (SubSport::OPEN_WATER, "open_water", typedef::SubSport::OPEN_WATER),
        (SubSport::STRENGTH_TRAINING, "strength_training", typedef::SubSport::STRENGTH_TRAINING),
        (SubSport::CARDIO_TRAINING, "cardio_training", typedef::SubSport::CARDIO_TRAINING),
        (SubSport::INDOOR_WALKING, "indoor_walking", typedef::SubSport::INDOOR_WALKING),
        (
            SubSport::BIKE_TO_RUN_TRANSITION,
            "bike_to_run_transition",
            typedef::SubSport::BIKE_TO_RUN_TRANSITION,
        ),
        (
            SubSport::RUN_TO_BIKE_TRANSITION,
            "run_to_bike_transition",
            typedef::SubSport::RUN_TO_BIKE_TRANSITION,
        ),
        (
            SubSport::SWIM_TO_BIKE_TRANSITION,
            "swim_to_bike_transition",
            typedef::SubSport::SWIM_TO_BIKE_TRANSITION,
        ),
        (SubSport::INDOOR_RUNNING, "indoor_running", typedef::SubSport::INDOOR_RUNNING),
    ];
    for (sport, name, _) in sports {
        assert_eq!(sport.name(), Some(name));
    }
    for (sub, name, _) in subs {
        assert_eq!(sub.name(), Some(name));
    }
    let n = sports.len().max(subs.len());
    let t = at(0);
    let mut steps = vec![Step::Start(t)];
    steps.extend((0..n).map(|i| {
        let (sport, _, _) = sports[i % sports.len()];
        let (sub, _, _) = subs[i % subs.len()];
        Step::Session(t, sport, sub)
    }));
    steps.extend([Step::Session(t, Sport::new(30), SubSport::new(58)), Step::End(t)]);
    let bytes = encode(Options::new(), &steps);

    let recs = fitparser::from_bytes(&bytes).unwrap();
    let sessions = of_kind(&recs, "session");
    let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
    let rs: Vec<mesgdef::Session> =
        fit.messages.iter().filter(|m| m.num.0 == 18).map(mesgdef::Session::from).collect();
    for i in 0..n {
        let (_, sport, rs_sport) = sports[i % sports.len()];
        let (_, sub, rs_sub) = subs[i % subs.len()];
        assert_eq!(
            (text(&sessions[i]["sport"]), text(&sessions[i]["sub_sport"])),
            (sport.to_owned(), sub.to_owned())
        );
        assert_eq!((rs[i].sport, rs[i].sub_sport), (rs_sport, rs_sub));
    }
    assert_eq!((rs[n].sport.0, rs[n].sub_sport.0), (30, 58));
    assert_eq!(rs.len(), n + 1);
    // With no heart rate, its summary is "none": absent to fitparser.
    assert!(!sessions[n].contains_key("avg_heart_rate"));
    assert_eq!(rs[n].avg_heart_rate, 0xFF);
}

/// One random call, after a gap of whole seconds.
#[derive(Clone, Debug)]
enum Act {
    Record(Option<u8>),
    Lap,
    /// Pauses if running, resumes if paused.
    Timer,
    Session(u8),
}

fn act() -> impl Strategy<Value = (u32, Act)> {
    let act = prop_oneof![
        8 => prop::option::of(30u8..230).prop_map(Act::Record),
        1 => Just(Act::Lap),
        1 => Just(Act::Timer),
        1 => (0u8..20).prop_map(Act::Session),
    ];
    (prop_oneof![4 => 0u32..3, 1 => 0u32..100], act)
}

/// A lap's elapsed and timer seconds, and its heart rate (avg, max).
type LapSummary = (u32, u32, Option<(u8, u8)>);
/// A session's, with its sport, first lap and lap count.
type SessionSummary = (u32, u32, Option<(u8, u8)>, u8, usize, usize);

/// What a random activity should decode to, worked out apart from the encoder.
#[derive(Debug, Default, PartialEq)]
struct Expected {
    records: Vec<(i64, Option<u8>)>,
    laps: Vec<LapSummary>,
    sessions: Vec<SessionSummary>,
    timer: u32,
}

/// The steps for random acts, and what they should decode to.
fn random_activity(lead: u32, acts: &[(u32, Act)]) -> (Vec<Step>, Expected) {
    struct Span {
        start: u32,
        timer: u32,
        hr: Vec<u8>,
    }
    fn close(span: &Span, t: u32, timer: u32) -> LapSummary {
        let n = span.hr.len() as u32;
        let hr = (n > 0).then(|| {
            let sum: u32 = span.hr.iter().map(|&h| u32::from(h)).sum();
            (u8::try_from((sum + n / 2) / n).unwrap(), *span.hr.iter().max().unwrap())
        });
        (t - span.start, timer - span.timer, hr)
    }
    // The timer starts with the first session, `lead` seconds after the activity.
    let mut steps =
        vec![Step::Start(at(0)), Step::Session(at(lead), Sport::new(0), SubSport::GENERIC)];
    let mut e = Expected::default();
    let (mut t, mut timer, mut running) = (lead, 0u32, true);
    let mut sport = 0u8;
    let span = || Span { start: lead, timer: 0, hr: vec![] };
    let (mut lap, mut session) = (span(), span());
    let mut first_lap = 0;
    for (gap, a) in acts {
        if running {
            timer += gap;
        }
        t += gap;
        match *a {
            Act::Record(hr) => {
                let r = Record::new(at(t));
                steps.push(Step::Record(hr.map_or(r, |b| r.heart_rate(b))));
                e.records.push((START_UNIX + i64::from(t), hr));
                if let (true, Some(h)) = (running, hr) {
                    lap.hr.push(h);
                    session.hr.push(h);
                }
            }
            Act::Lap => {
                steps.push(Step::Lap(at(t)));
                e.laps.push(close(&lap, t, timer));
                lap = Span { start: t, timer, hr: vec![] };
            }
            Act::Timer => {
                steps.push(if running { Step::Pause(at(t)) } else { Step::Resume(at(t)) });
                running = !running;
            }
            Act::Session(next) => {
                steps.push(Step::Session(at(t), Sport::new(next), SubSport::GENERIC));
                e.laps.push(close(&lap, t, timer));
                let (el, ti, hr) = close(&session, t, timer);
                e.sessions.push((el, ti, hr, sport, first_lap, e.laps.len() - first_lap));
                first_lap = e.laps.len();
                (lap, session, sport) = (
                    Span { start: t, timer, hr: vec![] },
                    Span { start: t, timer, hr: vec![] },
                    next,
                );
            }
        }
    }
    steps.push(Step::End(at(t)));
    e.laps.push(close(&lap, t, timer));
    let (el, ti, hr) = close(&session, t, timer);
    e.sessions.push((el, ti, hr, sport, first_lap, e.laps.len() - first_lap));
    e.timer = timer;
    (steps, e)
}

fn decoded(bytes: &[u8]) -> Expected {
    let fit = rustyfit::Decoder::new().decode(bytes).unwrap().unwrap();
    let hr = |avg: u8, max: u8| (avg != u8::MAX).then_some((avg, max));
    let mut e = Expected::default();
    for m in &fit.messages {
        match m.num.0 {
            20 => {
                let r = mesgdef::Record::from(m);
                let bpm = (r.heart_rate != u8::MAX).then_some(r.heart_rate);
                e.records.push((i64::from(r.timestamp.0) + fit_encoder::FIT_EPOCH_UNIX, bpm));
            }
            19 => {
                let l = mesgdef::Lap::from(m);
                assert_eq!(usize::from(l.message_index.0), e.laps.len());
                let el = l.timestamp.0 - l.start_time.0;
                assert_eq!(l.total_elapsed_time, el * 1000);
                e.laps.push((
                    el,
                    l.total_timer_time / 1000,
                    hr(l.avg_heart_rate, l.max_heart_rate),
                ));
            }
            18 => {
                let s = mesgdef::Session::from(m);
                assert_eq!(usize::from(s.message_index.0), e.sessions.len());
                let el = s.timestamp.0 - s.start_time.0;
                assert_eq!(s.total_elapsed_time, el * 1000);
                e.sessions.push((
                    el,
                    s.total_timer_time / 1000,
                    hr(s.avg_heart_rate, s.max_heart_rate),
                    s.sport.0,
                    usize::from(s.first_lap_index),
                    usize::from(s.num_laps),
                ));
            }
            34 => {
                let a = mesgdef::Activity::from(m);
                assert_eq!(usize::from(a.num_sessions), e.sessions.len());
                e.timer = a.total_timer_time / 1000;
            }
            _ => {}
        }
    }
    e
}

proptest! {
    /// Any activity: its records, and every lap and session summary, numbered and counted,
    /// read back by rustyfit as worked out apart from the encoder; fitparser reads the same
    /// records.
    #[test]
    fn any_activity_decodes_to_its_summaries(
        compressed in any::<bool>(),
        lead in prop_oneof![3 => Just(0u32), 1 => 1u32..100],
        acts in prop::collection::vec(act(), 0..200),
    ) {
        let (steps, want) = random_activity(lead, &acts);
        let bytes = encode(Options::new().compressed_timestamps(compressed), &steps);
        prop_assert_eq!(&decoded(&bytes), &want);
        let recs = fitparser::from_bytes(&bytes).unwrap();
        let got: Vec<(i64, Option<u8>)> = of_kind(&recs, "record")
            .iter()
            .map(|r| (time(&r["timestamp"]), r.get("heart_rate").map(|v| u8::try_from(uint(v)).unwrap())))
            .collect();
        prop_assert_eq!(&got, &want.records);
    }
}
