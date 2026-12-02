//! Files this crate writes, read back by `fitparser` and `rustyfit`, which check the CRCs and
//! name every field, so these tests also check the hand-written message and field numbers.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names
)]

use std::collections::BTreeMap;
use std::convert::Infallible;

use fit_encoder::{
    Altitude, Developer, Device, Exercise, ExerciseCategory, LapField, LapTrigger, Leg, Length,
    Manufacturer, Options, Pool, RawField, Record, RecordField, SessionField, Set, Sink, Sport,
    SubSport, SwimStroke, Timestamp, Writer,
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
    PoolSwim(Timestamp, Pool),
    Length(Timestamp, Length),
    Rest(Timestamp),
    EndRest(Timestamp),
    Set(Timestamp, Set),
    Beats(&'static [u16]),
    /// Declares a developer with a record, a lap and a session field.
    Developer,
    DevRecord(Record, u16),
    DevLap(u8),
    DevSession(&'static str),
    /// A record with a raw `enhanced_respiration_rate`.
    RawRecord(Record, u16),
    /// A raw gear change at a time.
    Raw(Timestamp),
}

/// The fields [`Step::Developer`] declares.
type DevFields = (RecordField<u16>, LapField<u8>, SessionField<str>);

fn developer() -> Developer {
    Developer::new(*b"fit-encoder-test").application_version(110)
}

fn gear(t: Timestamp) -> [RawField<'static>; 5] {
    [
        RawField::number(253, t.fit()),
        RawField::enumeration(0, 43),
        RawField::enumeration(1, 3),
        RawField::number(11, 7u8),
        RawField::number(12, 28u8),
    ]
}

fn creator() -> Device<'static> {
    Device::new(Manufacturer::DEVELOPMENT, PRODUCT)
        .serial_number(SERIAL)
        .software_version(123)
        .product_name("fit-encoder test")
}

fn emit(w: &mut Writer<'_>, steps: &[Step]) -> Result<(), fit_encoder::Error> {
    let mut dev: Option<DevFields> = None;
    let undeclared = fit_encoder::Error::Undeclared;
    for &step in steps {
        match step {
            Step::Start(t) => w.start(t, &creator()),
            Step::Session(t, sport, sub) => w.session(t, sport, sub),
            Step::Record(r) => w.record(&r),
            Step::Lap(t) => w.lap(t),
            Step::Pause(t) => w.pause(t),
            Step::Resume(t) => w.resume(t),
            Step::End(t) => w.end(t),
            Step::PoolSwim(t, pool) => w.pool_swim(t, pool),
            Step::Length(t, l) => w.length(t, &l),
            Step::Rest(t) => w.rest(t),
            Step::EndRest(t) => w.end_rest(t),
            Step::Set(t, set) => w.set(t, &set),
            Step::Beats(ms) => w.beat_intervals_ms(ms),
            Step::Developer => {
                let app = w.developer(&developer())?;
                let r = w.declare(&app.field(0, "SmO2").units("%"))?;
                let l = w.declare(&app.field(1, "RPE"))?;
                let s = w.declare(&app.string(2, "Note", 15))?;
                dev = Some((r, l, s));
                Ok(())
            }
            Step::DevRecord(r, v) => {
                let f = dev.ok_or(undeclared)?.0;
                w.record_with(&r, &[f.value(v)])
            }
            Step::DevLap(v) => w.developer_value(&dev.ok_or(undeclared)?.1, v),
            Step::DevSession(v) => w.developer_value(&dev.ok_or(undeclared)?.2, v),
            Step::RawRecord(r, v) => w.record_with(&r, &[RawField::number(108, v).into()]),
            Step::Raw(t) => w.raw_message(21, &gear(t)),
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
    #[cfg(feature = "async")]
    asynch::same(options, steps, &out);
    out
}

#[cfg(feature = "async")]
mod asynch {
    use super::{creator, developer, gear, DevFields, Step};
    use embassy_futures::{block_on, yield_now};
    use fit_encoder::RawField;
    use fit_encoder::{AsyncOnePass, AsyncPatchSink, AsyncSink, AsyncWriter, Error, Options};

    /// Memory that yields before each write.
    struct Mem(Vec<u8>);

    impl AsyncSink for Mem {
        type Error = ();
        async fn write(&mut self, bytes: &[u8]) -> Result<(), ()> {
            yield_now().await;
            self.0.extend_from_slice(bytes);
            Ok(())
        }
    }

    impl AsyncPatchSink for Mem {
        async fn patch(&mut self, back: u32, bytes: &[u8]) -> Result<(), ()> {
            yield_now().await;
            let start = self.0.len() - back as usize;
            self.0[start..start + bytes.len()].copy_from_slice(bytes);
            Ok(())
        }
    }

    async fn emit<S: AsyncSink>(w: &mut AsyncWriter<'_, S>, steps: &[Step]) -> Result<(), Error> {
        let mut dev: Option<DevFields> = None;
        for &step in steps {
            match step {
                Step::Start(t) => w.start(t, &creator()).await,
                Step::Session(t, sport, sub) => w.session(t, sport, sub).await,
                Step::Record(r) => w.record(&r).await,
                Step::Lap(t) => w.lap(t).await,
                Step::Pause(t) => w.pause(t).await,
                Step::Resume(t) => w.resume(t).await,
                Step::End(t) => w.end(t).await,
                Step::PoolSwim(t, pool) => w.pool_swim(t, pool).await,
                Step::Length(t, l) => w.length(t, &l).await,
                Step::Rest(t) => w.rest(t).await,
                Step::EndRest(t) => w.end_rest(t).await,
                Step::Set(t, set) => w.set(t, &set).await,
                Step::Beats(ms) => w.beat_intervals_ms(ms).await,
                Step::Developer => {
                    let app = w.developer(&developer()).await?;
                    let r = w.declare(&app.field(0, "SmO2").units("%")).await?;
                    let l = w.declare(&app.field(1, "RPE")).await?;
                    let s = w.declare(&app.string(2, "Note", 15)).await?;
                    dev = Some((r, l, s));
                    Ok(())
                }
                Step::DevRecord(r, v) => {
                    let f = dev.ok_or(Error::Undeclared)?.0;
                    w.record_with(&r, &[f.value(v)]).await
                }
                Step::DevLap(v) => w.developer_value(&dev.ok_or(Error::Undeclared)?.1, v).await,
                Step::DevSession(v) => w.developer_value(&dev.ok_or(Error::Undeclared)?.2, v).await,
                Step::RawRecord(r, v) => {
                    w.record_with(&r, &[RawField::number(108, v).into()]).await
                }
                Step::Raw(t) => w.raw_message(21, &gear(t)).await,
            }?;
        }
        Ok(())
    }

    /// Checks both async drivers write `file`.
    pub(super) fn same(options: Options, steps: &[Step], file: &[u8]) {
        let two = fit_encoder::write_async(Mem(vec![]), options, async |w| emit(w, steps).await);
        assert_eq!(block_on(two).unwrap().0, file, "async");
        let mut one = AsyncOnePass::new(Mem(vec![]), options);
        block_on(emit(&mut one.writer(), steps)).unwrap();
        assert_eq!(block_on(one.finish()).unwrap().0, file, "async, one pass");
    }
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
    // And a truncated file: rustyfit refuses any; fitparser reads one cut between messages
    // as far as it goes, so it is cut in the CRC here.
    for cut in 1..bytes.len() {
        assert!(rustyfit::Decoder::new().decode(&bytes[..cut]).is_err(), "cut at {cut}");
    }
    assert!(fitparser::from_bytes(&bytes[..bytes.len() - 1]).is_err());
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
        (Sport::HIIT, "hiit", typedef::Sport::HIIT),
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
    // A lap swim is a pool swim's.
    let leg = |i: usize| match subs[i % subs.len()] {
        sub @ (SubSport::LAP_SWIMMING, ..) => (sports[5], sub),
        sub => (sports[i % sports.len()], sub),
    };
    let t = at(0);
    let mut steps = vec![Step::Start(t)];
    steps.extend((0..n).map(|i| match leg(i) {
        (_, (SubSport::LAP_SWIMMING, ..)) => Step::PoolSwim(t, Pool::meters(25.0)),
        ((sport, ..), (sub, ..)) => Step::Session(t, sport, sub),
    }));
    steps.extend([Step::Session(t, Sport::new(30), SubSport::new(58)), Step::End(t)]);
    let bytes = encode(Options::new(), &steps);

    let recs = fitparser::from_bytes(&bytes).unwrap();
    let sessions = of_kind(&recs, "session");
    let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
    let rs: Vec<mesgdef::Session> =
        fit.messages.iter().filter(|m| m.num.0 == 18).map(mesgdef::Session::from).collect();
    for i in 0..n {
        let ((_, sport, rs_sport), (_, sub, rs_sub)) = leg(i);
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

/// Every record and summary field by fitparser's name, with its scale and offset applied.
#[test]
fn every_field_by_name() {
    let p = |lat, long| fit_encoder::Position::from_degrees(lat, long).unwrap();
    let record = |s: u32, lat, alt, d, speed| {
        Record::new(at(s))
            .position(p(lat, -75.5))
            .altitude(Altitude::smoothed_meters(alt))
            .heart_rate(140)
            .cadence_rpm(88)
            .distance_meters(d)
            .speed_meters_per_second(speed)
            .power_watts(250)
            .temperature_celsius(-3)
    };
    let steps = [
        Step::Start(at(0)),
        Step::Session(at(0), Sport::CYCLING, SubSport::ROAD),
        Step::Record(record(0, 45.0, 100.0, 0.0, 9.5)),
        Step::Record(record(10, 45.001, 102.4, 100.0, 10.5)),
        Step::Record(record(20, 45.002, 101.0, 205.5, 10.0)),
        Step::End(at(20)),
    ];
    let bytes = encode(Options::new(), &steps);
    let recs = fitparser::from_bytes(&bytes).unwrap();
    let close = |v: &Value, want: f64| {
        let got = match v {
            Value::Float64(f) => *f,
            v => uint(v) as f64,
        };
        assert!((got - want).abs() < 1e-6, "{got} against {want}");
    };
    // fitparser expands altitude and speed into their enhanced fields, as the profile says.
    let r = &of_kind(&recs, "record")[1];
    close(&r["enhanced_altitude"], 102.4);
    close(&r["distance"], 100.0);
    close(&r["enhanced_speed"], 10.5);
    close(&r["cadence"], 88.0);
    close(&r["power"], 250.0);
    assert_eq!(r["temperature"].to_string(), "-3");
    let lat = match &r["position_lat"] {
        Value::SInt32(v) => *v,
        v => panic!("{v:?}"),
    };
    assert_eq!(lat, p(45.001, 0.0).semicircles().0);
    for kind in ["lap", "session"] {
        let m = &of_kind(&recs, kind)[0];
        close(&m["total_distance"], 205.5);
        close(&m["enhanced_avg_speed"], 10.275);
        close(&m["enhanced_max_speed"], 10.5);
        close(&m["avg_cadence"], 88.0);
        close(&m["max_power"], 250.0);
        close(&m["total_ascent"], 2.0);
        close(&m["total_descent"], 1.0);
        assert_eq!(m["avg_temperature"].to_string(), "-3");
        assert_eq!(m["max_temperature"].to_string(), "-3");
        for name in [
            "start_position_lat",
            "start_position_long",
            "end_position_lat",
            "end_position_long",
            "nec_lat",
            "nec_long",
            "swc_lat",
            "swc_long",
        ] {
            assert!(m.contains_key(name), "{kind} {name}");
        }
    }
}

/// A source writing an activity with developer fields on records, a lap and the session.
fn with_developer_fields(w: &mut Writer<'_>) -> Result<(), fit_encoder::Error> {
    w.start(at(0), &creator())?;
    let app = w.developer(&Developer::new(APP).application_version(110))?;
    let core: RecordField<u16> =
        w.declare(&app.field(0, "core_temperature").units("°C").scale(100))?;
    let smo2: RecordField<f32> = w.declare(&app.field(1, "SmO2").units("%"))?;
    let rpe: LapField<u8> = w.declare(&app.field(2, "lap_rpe"))?;
    let note: SessionField<str> = w.declare(&app.string(3, "note", 23))?;
    w.session(at(0), Sport::RUNNING, SubSport::STREET)?;
    for s in 0..6 {
        if s == 3 {
            w.developer_value(&rpe, 7)?;
            w.lap(at(3))?;
        }
        let r = Record::new(at(s)).heart_rate(hr(s));
        let temp = core.value(3700 + u16::try_from(s).unwrap());
        match s {
            0 | 1 => w.record(&r)?,
            2 | 3 => w.record_with(&r, &[temp])?,
            _ => w.record_with(&r, &[smo2.value(60.5), temp])?,
        }
    }
    w.developer_value(&note, "felt warm")?;
    w.end(at(6))
}

const APP: [u8; 16] = *b"fit-encoder test";

#[test]
fn developer_fields_by_name() {
    let size = fit_encoder::size(Options::new(), with_developer_fields).unwrap();
    let bytes =
        fit_encoder::write(VecSink::default(), Options::new(), with_developer_fields).unwrap().0;
    assert_eq!(bytes.len(), size as usize);
    assert_eq!(fit_encoder::to_vec(Options::new(), with_developer_fields).unwrap(), bytes);

    let recs = fitparser::from_bytes(&bytes).expect("fitparser decodes it");
    let kinds: Vec<String> = recs.iter().map(|r| r.kind().to_string()).collect();
    let first = |k: &str| kinds.iter().position(|x| x == k).unwrap();
    assert!(first("developer_data_id") < first("field_description"));
    assert_eq!(kinds.iter().filter(|k| *k == "field_description").count(), 4);
    let dev = |r: &FitDataRecord| -> BTreeMap<String, (String, Value)> {
        r.fields()
            .iter()
            .filter(|f| ["core_temperature", "SmO2", "lap_rpe", "note"].contains(&f.name()))
            .map(|f| (f.name().to_owned(), (f.units().to_owned(), f.value().clone())))
            .collect()
    };
    let records: Vec<_> = recs.iter().filter(|r| r.kind().to_string() == "record").collect();
    assert_eq!(records.len(), 6);
    assert!(dev(records[1]).is_empty());
    let core = &dev(records[2])["core_temperature"];
    assert_eq!(core.0, "°C");
    assert!((secs(&core.1) - 37.02).abs() < 1e-9, "{core:?}");
    let r5 = dev(records[5]);
    assert_eq!(r5["SmO2"], ("%".to_owned(), Value::Float32(60.5)));
    assert!((secs(&r5["core_temperature"].1) - 37.05).abs() < 1e-9);

    let laps: Vec<_> = recs.iter().filter(|r| r.kind().to_string() == "lap").collect();
    assert_eq!(uint(&dev(laps[0])["lap_rpe"].1), 7);
    assert!(dev(laps[1]).is_empty(), "a lap value belongs to its lap");
    let session = recs.iter().find(|r| r.kind().to_string() == "session").unwrap();
    assert_eq!(text(&dev(session)["note"].1), "felt warm");

    let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
    let id = fit.messages.iter().find(|m| m.num.0 == 207).map(mesgdef::DeveloperDataId::from);
    let id = id.unwrap();
    assert_eq!(
        (&*id.application_id, id.developer_data_index, id.application_version),
        (&APP[..], 0, 110)
    );
    let descriptions: Vec<_> = fit
        .messages
        .iter()
        .filter(|m| m.num.0 == 206)
        .map(mesgdef::FieldDescription::from)
        .map(|d| (d.field_definition_number, d.fit_base_type_id.0, d.native_mesg_num.0))
        .collect();
    assert_eq!(descriptions, [(0, 0x84, 20), (1, 0x88, 20), (2, 0x02, 19), (3, 0x07, 18)]);
    let values: Vec<String> = fit
        .messages
        .iter()
        .filter(|m| m.num.0 == 20)
        .map(|m| {
            let dev: Vec<_> = m.developer_fields.iter().map(|f| (f.num, &f.value)).collect();
            format!("{dev:?}")
        })
        .collect();
    assert_eq!(values[1], "[]");
    assert_eq!(values[3], "[(0, Uint16(3703))]");
    assert_eq!(values[4], "[(0, Uint16(3704)), (1, Float32(60.5))]");
}

/// A ride with messages and record fields the crate does not model, given raw.
fn with_raw_fields(w: &mut Writer<'_>) -> Result<(), fit_encoder::Error> {
    w.start(at(0), &creator())?;
    w.leg(at(0), &Leg::new(Sport::CYCLING, SubSport::ROAD).named("Gravel"))?;
    for s in 0..4 {
        let breaths = RawField::number(108, 1850u16 + u16::try_from(s).unwrap());
        w.record_with(&Record::new(at(s)).heart_rate(hr(s)), &[breaths.into()])?;
    }
    let gear = [
        RawField::number(253, at(4).fit()),
        RawField::enumeration(0, 43),
        RawField::enumeration(1, 3),
        RawField::number(11, 7u8),
        RawField::number(12, 28u8),
    ];
    w.raw_message(21, &gear)?;
    w.record(&Record::new(at(5)).heart_rate(hr(5)))?;
    w.end(at(5))
}

#[test]
fn raw_fields_by_name() {
    let options = Options::new().compressed_timestamps(true);
    let bytes = fit_encoder::write(VecSink::default(), options, with_raw_fields).unwrap().0;
    assert_eq!(fit_encoder::to_vec(options, with_raw_fields).unwrap(), bytes);

    let recs = fitparser::from_bytes(&bytes).expect("fitparser decodes it");
    let sport = &of_kind(&recs, "sport")[0];
    assert_eq!(
        (text(&sport["sport"]), text(&sport["name"])),
        ("cycling".to_owned(), "Gravel".to_owned())
    );
    let records = of_kind(&recs, "record");
    assert!((secs(&records[3]["enhanced_respiration_rate"]) - 18.53).abs() < 1e-9);
    assert!(!records[4].contains_key("enhanced_respiration_rate"));
    assert_eq!(time(&records[4]["timestamp"]), START_UNIX + 5, "counted from the gear change");
    let gear =
        of_kind(&recs, "event").into_iter().find(|e| text(&e["event"]) == "rear_gear_change");
    let gear = gear.unwrap_or_else(|| panic!("{:?}", of_kind(&recs, "event")));
    assert_eq!(time(&gear["timestamp"]), START_UNIX + 4);
    assert_eq!((uint(&gear["rear_gear_num"]), uint(&gear["rear_gear"])), (7, 28));

    let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
    let rs = |n: u16| fit.messages.iter().filter(move |m| m.num.0 == n);
    let records: Vec<_> = rs(20).map(mesgdef::Record::from).collect();
    assert_eq!(records[0].enhanced_respiration_rate, 1850);
    let events: Vec<_> = rs(21).map(mesgdef::Event::from).collect();
    let gear = events.iter().find(|e| e.event == typedef::Event::REAR_GEAR_CHANGE).unwrap();
    assert_eq!((gear.rear_gear_num, gear.rear_gear), (7, 28));
    assert_eq!(&*mesgdef::Sport::from(rs(12).next().unwrap()).name, "Gravel");
}

/// One record's random samples, in FIT's units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sample {
    position: Option<(i32, i32)>,
    /// Fifths of a metre above 500 m below sea level.
    altitude: Option<u16>,
    heart_rate: Option<u8>,
    cadence: Option<u8>,
    /// Centimetres covered since the last record, which the record carries as a running sum.
    distance_step: Option<u32>,
    /// Millimetres a second.
    speed: Option<u16>,
    power: Option<u16>,
    temperature: Option<i8>,
}

/// A longitude near the prime meridian or near ±180°, so boxes sometimes cross it.
fn longitude() -> impl Strategy<Value = i32> {
    prop_oneof![-1000i32..1000, (i32::MAX - 1000)..i32::MAX, i32::MIN..(i32::MIN + 1000)]
}

fn sample() -> impl Strategy<Value = Sample> {
    (
        prop::option::of((-1000i32..1000, longitude())),
        prop::option::of(2400u16..2600),
        prop::option::of(30u8..230),
        prop::option::of(0u8..200),
        prop::option::of(0u32..1000),
        prop::option::of(0u16..20_000),
        prop::option::of(0u16..1500),
        prop::option::of(-20i8..40),
    )
        .prop_map(
            |(
                position,
                altitude,
                heart_rate,
                cadence,
                distance_step,
                speed,
                power,
                temperature,
            )| {
                Sample {
                    position,
                    altitude,
                    heart_rate,
                    cadence,
                    distance_step,
                    speed,
                    power,
                    temperature,
                }
            },
        )
}

/// One random call, after a gap of whole seconds.
#[derive(Clone, Debug)]
enum Act {
    /// With the altitude's source (smoothed, barometric, satellite) and whether the distance
    /// is given as a total rather than an increment.
    Record(Sample, u8, bool),
    Lap,
    /// Pauses if running, resumes if paused.
    Timer,
    Session(u8),
}

fn act() -> impl Strategy<Value = (u32, Act)> {
    let act = prop_oneof![
        8 => (sample(), 0u8..3, any::<bool>()).prop_map(|(s, src, total)| Act::Record(s, src, total)),
        1 => Just(Act::Lap),
        1 => Just(Act::Timer),
        1 => (0u8..20).prop_map(Act::Session),
    ];
    (prop_oneof![4 => 0u32..3, 1 => 0u32..100], act)
}

/// A lap's or session's summary, in FIT's units; `None` for "none".
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Summary2 {
    elapsed: u32,
    timer: u32,
    heart_rate: Option<(u8, u8)>,
    start: Option<(i32, i32)>,
    end: Option<(i32, i32)>,
    north_east: Option<(i32, i32)>,
    south_west: Option<(i32, i32)>,
    distance: Option<u32>,
    avg_speed: Option<u16>,
    max_speed: Option<u16>,
    cadence: Option<(u8, u8)>,
    power: Option<(u16, u16)>,
    ascent: Option<(u16, u16)>,
    temperature: Option<(i8, i8)>,
}

/// What a random activity should decode to, worked out apart from the encoder.
#[derive(Debug, Default, PartialEq)]
struct Expected {
    records: Vec<(i64, Sample)>,
    laps: Vec<Summary2>,
    /// With each its sport, first lap and lap count.
    sessions: Vec<(Summary2, u8, usize, usize)>,
    timer: u32,
}

/// The ascent filter, written again here from its rule: unless smoothed already, altitude is
/// averaged over the last five records, the first standing in for those before it, and a
/// change counts once it passes the threshold from the extreme it left, and then in full; a
/// pause keeps it, less the jump across the pause, and a new session starts it afresh.
#[derive(Clone)]
struct Filter {
    /// The lowest and highest since the last turn.
    low: i64,
    high: i64,
    threshold: i64,
    /// 1 rising, -1 falling, 0 neither yet.
    heading: i64,
    last: i64,
    shift: i64,
    paused: bool,
    /// The altitudes averaged, oldest first.
    recent: Vec<i64>,
}

impl Filter {
    fn new(a: i64, threshold: i64) -> Self {
        let window = if threshold == THRESHOLDS[0] { 1 } else { 5 };
        let recent = vec![a; window];
        Filter { low: a, high: a, threshold, heading: 0, last: a, shift: 0, paused: false, recent }
    }

    fn step(&mut self, a: i64) -> (u32, u32) {
        let mut a = a + self.shift;
        if self.paused {
            self.shift += self.last - a;
            a = self.last;
            self.paused = false;
        }
        self.last = a;
        self.recent.remove(0);
        self.recent.push(a);
        let n = self.recent.len() as i64;
        let a = (self.recent.iter().sum::<i64>() + n / 2).div_euclid(n);
        // Onward from the extreme it is heading from, or a turn from the other.
        let (rise, fall) = (a - self.low, self.high - a);
        let (up, down) = if self.heading == 1 && a > self.high {
            (a - self.high, 0)
        } else if self.heading == -1 && a < self.low {
            (0, self.low - a)
        } else if self.heading <= 0 && rise >= self.threshold {
            self.heading = 1;
            self.high = a;
            (rise, 0)
        } else if self.heading >= 0 && fall >= self.threshold {
            self.heading = -1;
            self.low = a;
            (0, fall)
        } else {
            (0, 0)
        };
        self.low = self.low.min(a);
        self.high = self.high.max(a);
        (up as u32, down as u32)
    }
}

const THRESHOLDS: [i64; 3] = [1, 10, 50];

/// A lap or session as it goes; every record in it came while the timer ran.
struct Span {
    start: u32,
    timer: u32,
    samples: Vec<Sample>,
    /// The activity's distance at the start and the last a record in it gave.
    distance_base: u32,
    distance: Option<u32>,
    up: u32,
    down: u32,
    climbed: bool,
    base: (u32, u32),
}

impl Span {
    fn new(start: u32, timer: u32, distance_base: u32) -> Self {
        Span {
            start,
            timer,
            samples: vec![],
            distance_base,
            distance: None,
            up: 0,
            down: 0,
            climbed: false,
            base: (0, 0),
        }
    }

    fn close(&self, t: u32, timer: u32) -> Summary2 {
        fn avg_max(v: &[u32]) -> Option<(u32, u32)> {
            let n = v.len() as u64;
            let sum: u64 = v.iter().map(|&x| u64::from(x)).sum();
            (n > 0).then(|| (u32::try_from((sum + n / 2) / n).unwrap(), *v.iter().max().unwrap()))
        }
        let all = || self.samples.iter();
        let hr: Vec<u32> = all().filter_map(|s| s.heart_rate.map(u32::from)).collect();
        let cad: Vec<u32> = all().filter_map(|s| s.cadence.map(u32::from)).collect();
        let pow: Vec<u32> = all().filter_map(|s| s.power.map(u32::from)).collect();
        let temps: Vec<i64> = all().filter_map(|s| s.temperature.map(i64::from)).collect();
        let positions: Vec<(i32, i32)> = all().filter_map(|s| s.position).collect();
        let distance = self.distance.map(|d| d - self.distance_base);
        let ti = timer - self.timer;
        let avg_speed = distance
            .filter(|_| ti > 0)
            .map(|d| (u64::from(d) * 10 + u64::from(ti) / 2) / u64::from(ti))
            .and_then(|v| u16::try_from(v).ok())
            .filter(|&v| v != u16::MAX);
        let max_speed =
            all().filter_map(|s| s.speed).max().filter(|&m| avg_speed.is_none_or(|a| m >= a));
        // Both longitude frames; the narrower box wins, east below west across ±180°.
        let corners = (!positions.is_empty()).then(|| {
            let lats = positions.iter().map(|p| p.0);
            let (south, north) = (lats.clone().min().unwrap(), lats.max().unwrap());
            let signed = positions.iter().map(|p| i64::from(p.1));
            let unsigned = positions.iter().map(|p| i64::from(p.1 as u32));
            let (sw, se) = (signed.clone().min().unwrap(), signed.max().unwrap());
            let (uw, ue) = (unsigned.clone().min().unwrap(), unsigned.max().unwrap());
            let (west, east) = if ue - uw < se - sw {
                (uw as u32 as i32, ue as u32 as i32)
            } else {
                (sw as i32, se as i32)
            };
            ((north, east), (south, west))
        });
        Summary2 {
            elapsed: t - self.start,
            timer: ti,
            heart_rate: avg_max(&hr).map(|(a, m)| (a as u8, m as u8)),
            start: positions.first().copied(),
            end: positions.last().copied(),
            north_east: corners.map(|c| c.0),
            south_west: corners.map(|c| c.1),
            distance,
            avg_speed,
            max_speed,
            cadence: avg_max(&cad).map(|(a, m)| (a as u8, m as u8)),
            power: avg_max(&pow).map(|(a, m)| (a as u16, m as u16)),
            ascent: self.climbed.then(|| {
                let m = |base: u32, f: u32| ((base + f + 2) / 5 - (base + 2) / 5) as u16;
                (m(self.base.0, self.up), m(self.base.1, self.down))
            }),
            temperature: (!temps.is_empty()).then(|| {
                let n = temps.len() as i64;
                let sum: i64 = temps.iter().sum();
                let avg = if sum < 0 { (sum - n / 2) / n } else { (sum + n / 2) / n };
                (avg as i8, *temps.iter().max().unwrap() as i8)
            }),
        }
    }
}

/// The record for a sample at `t`, its altitude from `source` and its distance an increment,
/// or `total` when given.
fn record_for(t: u32, s: &Sample, source: u8, total: Option<u32>) -> Record {
    let mut r = Record::new(at(t));
    if let Some((lat, long)) = s.position {
        r = r.position(fit_encoder::Position::from_semicircles(lat, long).unwrap());
    }
    if let Some(a) = s.altitude {
        let m = f64::from(a) / 5.0 - 500.0;
        r = r.altitude(match source {
            0 => Altitude::smoothed_meters(m),
            1 => Altitude::barometric_meters(m),
            _ => Altitude::gnss_meters(m),
        });
    }
    if let Some(v) = s.heart_rate {
        r = r.heart_rate(v);
    }
    if let Some(v) = s.cadence {
        r = r.cadence_rpm(v);
    }
    if let Some(step) = s.distance_step {
        r = match total {
            Some(d) => r.distance_meters(f64::from(d) / 100.0),
            None => r.distance_advanced_meters(f64::from(step) / 100.0),
        };
    }
    if let Some(v) = s.speed {
        r = r.speed_meters_per_second(f64::from(v) / 1000.0);
    }
    if let Some(v) = s.power {
        r = r.power_watts(v);
    }
    if let Some(v) = s.temperature {
        r = r.temperature_celsius(v);
    }
    r
}

/// The steps for random acts, and what they should decode to; a record while paused is left
/// out, as the encoder refuses it.
fn random_activity(lead: u32, acts: &[(u32, Act)]) -> (Vec<Step>, Expected) {
    // The timer starts with the first session, `lead` seconds after the activity.
    let mut steps =
        vec![Step::Start(at(0)), Step::Session(at(lead), Sport::new(0), SubSport::GENERIC)];
    let mut e = Expected::default();
    let (mut t, mut timer, mut running) = (lead, 0u32, true);
    let mut distance = 0u32;
    let mut filter: Option<Filter> = None;
    let mut sport = 0u8;
    let (mut lap, mut session) = (Span::new(lead, 0, 0), Span::new(lead, 0, 0));
    let mut first_lap = 0;
    for (gap, a) in acts {
        if running {
            timer += gap;
        }
        t += gap;
        match *a {
            Act::Record(_, _, _) if !running => {}
            Act::Record(s, source, as_total) => {
                let threshold = THRESHOLDS[usize::from(source)];
                let mut s = s;
                if let Some(step) = s.distance_step {
                    distance += step;
                }
                let r = record_for(t, &s, source, as_total.then_some(distance));
                steps.push(Step::Record(r));
                let climb = s.altitude.map(|a| match filter.as_mut() {
                    Some(f) if f.threshold == threshold => f.step(i64::from(a)),
                    _ => {
                        filter = Some(Filter::new(i64::from(a), threshold));
                        (0, 0)
                    }
                });
                for span in [&mut lap, &mut session] {
                    span.samples.push(s);
                    if s.distance_step.is_some() {
                        span.distance = Some(distance);
                    }
                    if let Some((up, down)) = climb {
                        span.up += up;
                        span.down += down;
                        span.climbed = true;
                    }
                }
                // Records decode with the running total, not the step.
                s.distance_step = s.distance_step.map(|_| distance);
                e.records.push((START_UNIX + i64::from(t), s));
            }
            Act::Lap => {
                steps.push(Step::Lap(at(t)));
                e.laps.push(lap.close(t, timer));
                lap = Span::new(t, timer, distance);
                lap.base = (session.up, session.down);
            }
            Act::Timer => {
                steps.push(if running { Step::Pause(at(t)) } else { Step::Resume(at(t)) });
                if let Some(f) = filter.as_mut().filter(|_| running) {
                    f.paused = true;
                }
                running = !running;
            }
            Act::Session(next) => {
                steps.push(Step::Session(at(t), Sport::new(next), SubSport::GENERIC));
                e.laps.push(lap.close(t, timer));
                e.sessions.push((
                    session.close(t, timer),
                    sport,
                    first_lap,
                    e.laps.len() - first_lap,
                ));
                first_lap = e.laps.len();
                lap = Span::new(t, timer, distance);
                session = Span::new(t, timer, distance);
                filter = None;
                sport = next;
            }
        }
    }
    steps.push(Step::End(at(t)));
    e.laps.push(lap.close(t, timer));
    e.sessions.push((session.close(t, timer), sport, first_lap, e.laps.len() - first_lap));
    e.timer = timer;
    (steps, e)
}

fn some_i32(lat: i32, long: i32) -> Option<(i32, i32)> {
    (lat != i32::MAX).then_some((lat, long))
}

fn some_u16(v: u16) -> Option<u16> {
    (v != u16::MAX).then_some(v)
}

fn pair_u8(a: u8, m: u8) -> Option<(u8, u8)> {
    (a != u8::MAX).then_some((a, m))
}

fn pair_u16(a: u16, m: u16) -> Option<(u16, u16)> {
    (a != u16::MAX).then_some((a, m))
}

fn pair_i8(a: i8, m: i8) -> Option<(i8, i8)> {
    (a != i8::MAX).then_some((a, m))
}

fn decoded(bytes: &[u8]) -> Expected {
    let fit = rustyfit::Decoder::new().decode(bytes).unwrap().unwrap();
    let mut e = Expected::default();
    for m in &fit.messages {
        match m.num.0 {
            20 => {
                let r = mesgdef::Record::from(m);
                let s = Sample {
                    position: some_i32(r.position_lat, r.position_long),
                    altitude: some_u16(r.altitude),
                    heart_rate: (r.heart_rate != u8::MAX).then_some(r.heart_rate),
                    cadence: (r.cadence != u8::MAX).then_some(r.cadence),
                    distance_step: (r.distance != u32::MAX).then_some(r.distance),
                    speed: some_u16(r.speed),
                    power: some_u16(r.power),
                    temperature: (r.temperature != i8::MAX).then_some(r.temperature),
                };
                e.records.push((i64::from(r.timestamp.0) + fit_encoder::FIT_EPOCH_UNIX, s));
            }
            19 => {
                let l = mesgdef::Lap::from(m);
                assert_eq!(usize::from(l.message_index.0), e.laps.len());
                let el = l.timestamp.0 - l.start_time.0;
                assert_eq!(l.total_elapsed_time, el * 1000);
                e.laps.push(Summary2 {
                    elapsed: el,
                    timer: l.total_timer_time / 1000,
                    heart_rate: pair_u8(l.avg_heart_rate, l.max_heart_rate),
                    start: some_i32(l.start_position_lat, l.start_position_long),
                    end: some_i32(l.end_position_lat, l.end_position_long),
                    north_east: some_i32(l.nec_lat, l.nec_long),
                    south_west: some_i32(l.swc_lat, l.swc_long),
                    distance: (l.total_distance != u32::MAX).then_some(l.total_distance),
                    avg_speed: some_u16(l.avg_speed),
                    max_speed: some_u16(l.max_speed),
                    cadence: pair_u8(l.avg_cadence, l.max_cadence),
                    power: pair_u16(l.avg_power, l.max_power),
                    ascent: pair_u16(l.total_ascent, l.total_descent),
                    temperature: pair_i8(l.avg_temperature, l.max_temperature),
                });
            }
            18 => {
                let s = mesgdef::Session::from(m);
                assert_eq!(usize::from(s.message_index.0), e.sessions.len());
                let el = s.timestamp.0 - s.start_time.0;
                assert_eq!(s.total_elapsed_time, el * 1000);
                let summary = Summary2 {
                    elapsed: el,
                    timer: s.total_timer_time / 1000,
                    heart_rate: pair_u8(s.avg_heart_rate, s.max_heart_rate),
                    start: some_i32(s.start_position_lat, s.start_position_long),
                    end: some_i32(s.end_position_lat, s.end_position_long),
                    north_east: some_i32(s.nec_lat, s.nec_long),
                    south_west: some_i32(s.swc_lat, s.swc_long),
                    distance: (s.total_distance != u32::MAX).then_some(s.total_distance),
                    avg_speed: some_u16(s.avg_speed),
                    max_speed: some_u16(s.max_speed),
                    cadence: pair_u8(s.avg_cadence, s.max_cadence),
                    power: pair_u16(s.avg_power, s.max_power),
                    ascent: pair_u16(s.total_ascent, s.total_descent),
                    temperature: pair_i8(s.avg_temperature, s.max_temperature),
                };
                e.sessions.push((
                    summary,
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
    /// Any activity: its records with every field, and every lap and session summary,
    /// numbered and counted, read back by rustyfit as worked out apart from the encoder;
    /// fitparser reads the same heart rates.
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
        let hr: Vec<(i64, Option<u8>)> = want.records.iter().map(|(t, s)| (*t, s.heart_rate)).collect();
        prop_assert_eq!(&got, &hr);
    }
}

fn messages(bytes: &[u8], num: u16) -> Vec<rustyfit::proto::Message> {
    let fit = rustyfit::Decoder::new().decode(bytes).unwrap().unwrap();
    fit.messages.into_iter().filter(|m| m.num.0 == num).collect()
}

fn fit_secs(t: u32) -> u32 {
    at(t).fit()
}

/// A length as it should decode: start and end, strokes and stroke, or a rest.
struct Swum {
    start: u32,
    end: u32,
    stroke: Option<(SwimStroke, Option<u16>)>,
}

/// A lap's or session's swimming summary, worked out from its lengths.
struct SwimSummary {
    lengths: u16,
    active: u16,
    distance: u32,
    strokes: u32,
    stroke_distance: u16,
    stroke: u8,
}

fn swum_summary(ls: &[Swum], pool_cm: u32) -> SwimSummary {
    let active: Vec<&Swum> = ls.iter().filter(|l| l.stroke.is_some()).collect();
    let counted: Vec<u16> = active.iter().filter_map(|l| l.stroke.unwrap().1).collect();
    let total: u32 = counted.iter().map(|&n| u32::from(n)).sum();
    let covered = pool_cm * counted.len() as u32;
    let mut kinds: Vec<u8> = active.iter().map(|l| l.stroke.unwrap().0.get()).collect();
    kinds.dedup();
    SwimSummary {
        lengths: ls.len() as u16,
        active: active.len() as u16,
        distance: pool_cm * active.len() as u32,
        strokes: total,
        stroke_distance: (covered + total / 2).checked_div(total).map_or(0xFFFF, |d| d as u16),
        stroke: match kinds.as_slice() {
            [] => 0xFF,
            [one] => *one,
            _ => SwimStroke::MIXED.get(),
        },
    }
}

/// A pool swim in a 25 yd pool: a lap of freestyle, a rest, a mixed lap with a drill, and the
/// session ending in a rest; with a record a second, and one record's time between lengths.
#[test]
#[allow(clippy::too_many_lines, reason = "one file read by two decoders")]
fn a_pool_swim_decodes_to_its_lengths() {
    let free = SwimStroke::FREESTYLE;
    let lengths = [
        Swum { start: 0, end: 20, stroke: Some((free, Some(16))) },
        Swum { start: 20, end: 41, stroke: Some((free, Some(17))) },
        Swum { start: 41, end: 60, stroke: None },
        Swum { start: 60, end: 85, stroke: Some((SwimStroke::BREASTSTROKE, Some(11))) },
        Swum { start: 85, end: 110, stroke: Some((SwimStroke::DRILL, None)) },
        Swum { start: 110, end: 140, stroke: None },
    ];
    // Laps: lengths 0..2, the rest 2..3, then 3..5, and the closing rest 5..6.
    let laps: [(u32, u32, std::ops::Range<usize>); 4] =
        [(0, 41, 0..2), (41, 60, 2..3), (60, 110, 3..5), (110, 140, 5..6)];
    let mut steps = vec![Step::Start(at(0)), Step::PoolSwim(at(0), Pool::yards(25.0))];
    let mut t = 0;
    for l in &lengths {
        if l.start == 41 || l.start == 110 {
            steps.push(Step::Rest(at(l.start)));
        }
        while t < l.end {
            steps.push(Step::Record(Record::new(at(t)).heart_rate(hr(t))));
            t += 1;
        }
        match l.stroke {
            Some((SwimStroke::DRILL, _)) => steps.push(Step::Length(at(l.end), Length::drill())),
            Some((stroke, Some(n))) => steps.push(Step::Length(at(l.end), Length::swum(stroke, n))),
            Some(_) => unreachable!(),
            None if l.end == 60 => steps.push(Step::EndRest(at(60))),
            None => {}
        }
    }
    steps.push(Step::End(at(140)));
    let bytes = encode(Options::new().compressed_timestamps(true), &steps);

    let pool_cm = 2286;
    let speed = |l: &Swum| (pool_cm * 10 + (l.end - l.start) / 2) / (l.end - l.start);
    let cadence =
        |l: &Swum, n: u16| (u32::from(n) * 60 + (l.end - l.start) / 2) / (l.end - l.start);
    let got: Vec<mesgdef::Length> =
        messages(&bytes, 101).iter().map(mesgdef::Length::from).collect();
    assert_eq!(got.len(), lengths.len());
    for (i, (g, l)) in got.iter().zip(&lengths).enumerate() {
        assert_eq!(usize::from(g.message_index.0), i);
        assert_eq!((g.event, g.event_type), (typedef::Event::LENGTH, typedef::EventType::STOP));
        assert_eq!((g.start_time.0, g.timestamp.0), (fit_secs(l.start), fit_secs(l.end)));
        let ms = (l.end - l.start) * 1000;
        assert_eq!((g.total_elapsed_time, g.total_timer_time), (ms, ms));
        match l.stroke {
            None => {
                assert_eq!(g.length_type, typedef::LengthType::IDLE);
                assert_eq!((g.swim_stroke.0, g.total_strokes, g.avg_speed), (0xFF, 0xFFFF, 0xFFFF));
            }
            Some((stroke, n)) => {
                assert_eq!(g.length_type, typedef::LengthType::ACTIVE);
                assert_eq!(g.swim_stroke.0, stroke.get());
                assert_eq!(u32::from(g.avg_speed), speed(l));
                assert_eq!(g.total_strokes, n.unwrap_or(0xFFFF));
                let c = n.map_or(0xFF, |n| u8::try_from(cadence(l, n)).unwrap());
                assert_eq!(g.avg_swimming_cadence, c);
            }
        }
    }

    let rs_laps: Vec<mesgdef::Lap> = messages(&bytes, 19).iter().map(mesgdef::Lap::from).collect();
    assert_eq!(rs_laps.len(), laps.len());
    for (lap, (start, end, range)) in rs_laps.iter().zip(&laps) {
        let w = swum_summary(&lengths[range.clone()], pool_cm);
        assert_eq!((lap.start_time.0, lap.timestamp.0), (fit_secs(*start), fit_secs(*end)));
        assert_eq!(usize::from(lap.first_length_index), range.start);
        assert_eq!((lap.num_lengths, lap.num_active_lengths), (w.lengths, w.active));
        assert_eq!((lap.total_distance, lap.total_cycles), (w.distance, w.strokes));
        assert_eq!((lap.avg_stroke_distance, lap.swim_stroke.0), (w.stroke_distance, w.stroke));
        assert_eq!(
            (lap.sport, lap.sub_sport),
            (typedef::Sport::SWIMMING, typedef::SubSport::LAP_SWIMMING)
        );
    }
    let s = mesgdef::Session::from(&messages(&bytes, 18)[0]);
    let w = swum_summary(&lengths, pool_cm);
    assert_eq!((s.pool_length, s.pool_length_unit), (2286, typedef::DisplayMeasure::STATUTE));
    assert_eq!((s.num_lengths, s.num_active_lengths), (w.lengths, w.active));
    assert_eq!((s.total_distance, s.total_cycles), (w.distance, w.strokes));
    assert_eq!((s.avg_stroke_distance, s.swim_stroke.0), (w.stroke_distance, w.stroke));
    assert_eq!(s.total_distance, 4 * 2286, "the pool's length for each active length");

    let recs = fitparser::from_bytes(&bytes).unwrap();
    let s = &of_kind(&recs, "session")[0];
    assert!((secs(&s["pool_length"]) - 22.86).abs() < 1e-9);
    assert_eq!(text(&s["pool_length_unit"]), "statute");
    assert_eq!(text(&s["swim_stroke"]), "mixed");
    assert_eq!(uint(&s["total_strokes"]), u64::from(w.strokes), "{s:?}");
    let ls = of_kind(&recs, "length");
    assert_eq!(text(&ls[0]["length_type"]), "active");
    assert_eq!(text(&ls[2]["length_type"]), "idle");
    assert_eq!(text(&ls[3]["swim_stroke"]), "breaststroke");
    assert_eq!(text(&ls[4]["swim_stroke"]), "drill");
    assert_eq!(text(&ls[0]["event"]), "length");
    let lap = &of_kind(&recs, "lap")[0];
    assert_eq!(text(&lap["swim_stroke"]), "freestyle");
    assert_eq!(uint(&lap["total_strokes"]), 33);
    assert_eq!(of_kind(&recs, "record").len(), 140);
}

/// Sets with their exercises and a rest between them, read back by both decoders.
#[test]
fn a_strength_session_decodes_to_its_sets() {
    let squat = Exercise::new(ExerciseCategory::SQUAT).name(37);
    let press = Exercise::new(ExerciseCategory::BENCH_PRESS);
    let steps = [
        Step::Start(at(0)),
        Step::Session(at(0), Sport::TRAINING, SubSport::STRENGTH_TRAINING),
        Step::Record(Record::new(at(0)).heart_rate(90)),
        Step::Set(at(40), Set::new().exercise(squat).repetitions(10).weight_kilograms(60.5)),
        Step::Rest(at(40)),
        Step::Record(Record::new(at(60)).heart_rate(100)),
        Step::EndRest(at(100)),
        Step::Set(at(130), Set::new().exercise(press).repetitions(8).weight_pounds(135.0)),
        Step::Set(at(150), Set::new()),
        Step::End(at(150)),
    ];
    let bytes = encode(Options::new(), &steps);
    let sets: Vec<mesgdef::Set> = messages(&bytes, 225).iter().map(mesgdef::Set::from).collect();
    let span: Vec<(u32, u32, u32)> =
        sets.iter().map(|s| (s.start_time.0, s.timestamp.0, s.duration)).collect();
    let want = [(0, 40), (40, 100), (100, 130), (130, 150)]
        .map(|(a, b)| (fit_secs(a), fit_secs(b), (b - a) * 1000));
    assert_eq!(span, want);
    let types: Vec<u8> = sets.iter().map(|s| s.set_type.0).collect();
    assert_eq!(types, [1, 0, 1, 1]);
    let indexes: Vec<u16> = sets.iter().map(|s| s.message_index.0).collect();
    assert_eq!(indexes, [0, 1, 2, 3]);
    assert_eq!((sets[0].repetitions, sets[0].weight), (10, 968));
    assert_eq!(&*sets[0].category, [typedef::ExerciseCategory::SQUAT]);
    assert_eq!(&*sets[0].category_subtype, [37]);
    assert_eq!(sets[0].weight_display_unit, typedef::FitBaseUnit::KILOGRAM);
    assert_eq!(sets[2].weight, 980, "135 lb is 61.235 kg");
    assert_eq!(sets[2].weight_display_unit, typedef::FitBaseUnit::POUND);
    assert_eq!(&*sets[2].category, [typedef::ExerciseCategory::BENCH_PRESS]);
    assert!(sets[2].category_subtype.is_empty() || sets[2].category_subtype[0] == 0xFFFF);
    assert_eq!((sets[1].repetitions, sets[3].repetitions), (0xFFFF, 0xFFFF));
    let s = mesgdef::Session::from(&messages(&bytes, 18)[0]);
    assert_eq!(s.total_cycles, 18, "repetitions");

    let recs = fitparser::from_bytes(&bytes).unwrap();
    let fp = of_kind(&recs, "set");
    assert_eq!(text(&fp[0]["set_type"]), "active");
    assert_eq!(text(&fp[1]["set_type"]), "rest");
    assert!((secs(&fp[0]["weight"]) - 60.5).abs() < 1e-9);
    assert!((secs(&fp[0]["duration"]) - 40.0).abs() < 1e-9);
    assert_eq!(time(&fp[0]["timestamp"]), START_UNIX + 40);
    assert_eq!(text(&fp[0]["category"]), "squat");
    assert_eq!(uint(&fp[0]["category_subtype"]), 37);
    let s = &of_kind(&recs, "session")[0];
    assert_eq!(uint(&s["total_reps"]), 18, "{s:?}");
}

/// A set's time is not one readers count compressed timestamps from, so a record long after
/// the record before it, with a set between, still decodes at its time.
#[test]
fn a_record_after_a_set_decodes_at_its_time() {
    let steps = [
        Step::Start(at(0)),
        Step::Session(at(0), Sport::TRAINING, SubSport::STRENGTH_TRAINING),
        Step::Record(Record::new(at(1)).heart_rate(100)),
        Step::Set(at(100), Set::new().repetitions(10)),
        Step::Record(Record::new(at(110)).heart_rate(120)),
        Step::End(at(120)),
    ];
    let bytes = encode(Options::new().compressed_timestamps(true), &steps);
    let recs = fitparser::from_bytes(&bytes).unwrap();
    let times: Vec<i64> = of_kind(&recs, "record").iter().map(|r| time(&r["timestamp"])).collect();
    assert_eq!(times, [START_UNIX + 1, START_UNIX + 110]);
    let records = messages(&bytes, 20);
    let times: Vec<u32> = records.iter().map(|m| mesgdef::Record::from(m).timestamp.0).collect();
    assert_eq!(times, [fit_secs(1), fit_secs(110)]);
}

/// Beats, a few a second, given as they arrive between records at 1 Hz: each `hrv` follows the
/// record they came after, with at most five, and they add up to what was given.
#[test]
fn beat_intervals_follow_their_records() {
    const BEATS: [&[u16]; 5] =
        [&[810, 790], &[], &[400, 410, 405, 395, 390, 380, 370], &[999], &[1000]];
    let mut steps =
        vec![Step::Start(at(0)), Step::Session(at(0), Sport::RUNNING, SubSport::GENERIC)];
    for (t, beats) in (0..).zip(BEATS) {
        steps.push(Step::Record(Record::new(at(t)).heart_rate(70)));
        steps.push(Step::Beats(beats));
    }
    steps.push(Step::Pause(at(5)));
    steps.push(Step::Beats(&[1200, 1300]));
    steps.push(Step::End(at(7)));
    let bytes = encode(Options::new(), &steps);

    // The messages in order: r for a record, then each hrv's intervals.
    let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
    let mut order: Vec<Vec<u16>> = Vec::new();
    for m in &fit.messages {
        match m.num.0 {
            20 => order.push(vec![]),
            78 => {
                let h = mesgdef::Hrv::from(m);
                assert_eq!(h.time.len(), 5, "five slots");
                let valid: Vec<u16> = h.time.iter().copied().take_while(|&v| v != 0xFFFF).collect();
                assert!(h.time[valid.len()..].iter().all(|&v| v == 0xFFFF), "padded at the end");
                order.push(valid);
            }
            _ => {}
        }
    }
    let want: Vec<Vec<u16>> = vec![
        vec![],
        vec![810, 790],
        vec![],
        vec![],
        vec![400, 410, 405, 395, 390],
        vec![380, 370],
        vec![],
        vec![999],
        vec![],
        vec![1000, 1200, 1300],
    ];
    assert_eq!(order, want);

    let recs = fitparser::from_bytes(&bytes).unwrap();
    let hrv: Vec<String> = of_kind(&recs, "hrv").iter().map(|h| text(&h["time"])).collect();
    assert_eq!(hrv.len(), 5);
    assert_eq!(hrv[0], "[Float64(0.81), Float64(0.79), Invalid, Invalid, Invalid]");
}

proptest! {
    /// Any beats, given in any chunks between records and pauses, decode in order, five or
    /// fewer to a message and padded at its end.
    #[test]
    fn any_beats_decode_as_given(
        chunks in prop::collection::vec((prop::collection::vec(200u16..2000, 0..12), any::<bool>()), 0..40),
    ) {
        let mut file = fit_encoder::OnePass::new(Vec::new(), Options::new()).unwrap();
        let mut w = file.writer();
        w.start(at(0), &creator()).unwrap();
        w.session(at(0), Sport::RUNNING, SubSport::GENERIC).unwrap();
        let mut running = true;
        for (t, (beats, toggle)) in (1..).zip(&chunks) {
            w.beat_intervals_ms(beats).unwrap();
            if *toggle {
                if running { w.pause(at(t)) } else { w.resume(at(t)) }.unwrap();
                running = !running;
            } else if running {
                w.record(&Record::new(at(t)).heart_rate(80)).unwrap();
            }
        }
        w.end(at(100)).unwrap();
        let bytes = file.finish().unwrap();
        let mut got = Vec::new();
        for m in messages(&bytes, 78) {
            let h = mesgdef::Hrv::from(&m);
            let valid: Vec<u16> = h.time.iter().copied().take_while(|&v| v != 0xFFFF).collect();
            prop_assert_eq!(h.time.len(), 5);
            prop_assert!(!valid.is_empty());
            prop_assert!(h.time[valid.len()..].iter().all(|&v| v == 0xFFFF));
            got.extend(valid);
        }
        let want: Vec<u16> = chunks.iter().flat_map(|(b, _)| b.iter().copied()).collect();
        prop_assert_eq!(got, want);
    }
}

/// Every named exercise category and swim stroke, against fitparser's name for its number.
#[test]
fn exercise_and_stroke_numbers() {
    let categories: Vec<ExerciseCategory> =
        (0..=53).chain([65534]).map(ExerciseCategory::new).filter(|c| c.name().is_some()).collect();
    assert_eq!(categories.len(), 53);
    let mut steps = vec![
        Step::Start(at(0)),
        Step::Session(at(0), Sport::TRAINING, SubSport::STRENGTH_TRAINING),
    ];
    steps.extend(
        (1..)
            .zip(&categories)
            .map(|(t, &c)| Step::Set(at(t), Set::new().exercise(Exercise::new(c)))),
    );
    steps.push(Step::PoolSwim(at(100), Pool::meters(50.0)));
    let strokes: Vec<SwimStroke> = (0..=6).map(SwimStroke::new).collect();
    steps.extend((101..).zip(&strokes).map(|(t, &s)| Step::Length(at(t), Length::swum(s, 1))));
    steps.push(Step::End(at(200)));
    let recs = fitparser::from_bytes(&encode(Options::new(), &steps)).unwrap();
    let sets: Vec<String> = of_kind(&recs, "set").iter().map(|s| text(&s["category"])).collect();
    let names: Vec<String> = categories.iter().map(|c| c.name().unwrap().to_owned()).collect();
    assert_eq!(sets, names);
    let lengths: Vec<String> =
        of_kind(&recs, "length").iter().map(|l| text(&l["swim_stroke"])).collect();
    let names: Vec<String> = strokes.iter().map(ToString::to_string).collect();
    assert_eq!(lengths, names);
}

const BEATS: [u16; 7] = [812, 790, 805, 1010, 640, 777, 901];

/// One random call of a mixed activity, after a gap of whole seconds.
#[derive(Clone, Copy, Debug)]
enum Mixed {
    /// A record, plain, with a developer field, or with a raw field.
    Record(u8, u8),
    Raw,
    Lap,
    Beats(usize),
    Length(u8),
    /// A rest, ended at once.
    Rest,
    Set(u16),
    Values,
    /// A run, a pool swim or a strength session.
    Session(u8),
}

fn mixed() -> impl Strategy<Value = (u32, Mixed)> {
    let act = prop_oneof![
        4 => (60u8..200, 0u8..3).prop_map(|(hr, kind)| Mixed::Record(hr, kind)),
        1 => Just(Mixed::Raw),
        1 => Just(Mixed::Lap),
        2 => (0usize..=BEATS.len()).prop_map(Mixed::Beats),
        3 => (0u8..5).prop_map(Mixed::Length),
        1 => Just(Mixed::Rest),
        2 => (1u16..20).prop_map(Mixed::Set),
        1 => Just(Mixed::Values),
        1 => (0u8..3).prop_map(Mixed::Session),
    ];
    (1u32..5, act)
}

/// What a mixed activity should hold, counted apart from the encoder.
#[derive(Debug, Default, PartialEq)]
struct Counts {
    records: usize,
    with_developer: usize,
    with_raw: usize,
    gears: usize,
    lengths: usize,
    sets: usize,
    beats: Vec<u16>,
}

/// Steps for `acts`, skipping any the activity is not in a state for, and what they hold.
fn mixed_activity(acts: &[(u32, Mixed)]) -> (Vec<Step>, Counts) {
    let mut steps =
        vec![Step::Start(at(0)), Step::Session(at(0), Sport::RUNNING, SubSport::GENERIC)];
    steps.push(Step::Developer);
    let (mut t, mut kind, mut c) = (0, 0, Counts::default());
    for &(gap, act) in acts {
        t += gap;
        match act {
            Mixed::Record(hr, how) => {
                let r = Record::new(at(t)).heart_rate(hr);
                steps.push(match how {
                    0 => Step::Record(r),
                    1 => Step::RawRecord(r, 1800 + u16::from(hr)),
                    _ => Step::DevRecord(r, u16::from(hr)),
                });
                c.records += 1;
                c.with_raw += usize::from(how == 1);
                c.with_developer += usize::from(how == 2);
            }
            Mixed::Raw => {
                steps.push(Step::Raw(at(t)));
                c.gears += 1;
            }
            Mixed::Lap if kind != 1 => steps.push(Step::Lap(at(t))),
            Mixed::Beats(n) => {
                steps.push(Step::Beats(&BEATS[..n]));
                c.beats.extend_from_slice(&BEATS[..n]);
            }
            Mixed::Length(stroke) if kind == 1 => {
                let l = if stroke == 4 {
                    Length::drill()
                } else {
                    Length::swum(SwimStroke::new(stroke), 15)
                };
                steps.push(Step::Length(at(t), l));
                c.lengths += 1;
            }
            Mixed::Rest if kind != 0 => {
                steps.extend([Step::Rest(at(t)), Step::EndRest(at(t + 1))]);
                t += 1;
                if kind == 1 {
                    c.lengths += 1;
                } else {
                    c.sets += 1;
                }
            }
            Mixed::Set(reps) if kind == 2 => {
                let squat = Exercise::new(ExerciseCategory::SQUAT);
                steps.push(Step::Set(at(t), Set::new().exercise(squat).repetitions(reps)));
                c.sets += 1;
            }
            Mixed::Values => steps
                .extend([Step::DevLap(u8::try_from(t % 10).unwrap()), Step::DevSession("warm")]),
            Mixed::Session(k) => {
                kind = k;
                steps.push(match k {
                    0 => Step::Session(at(t), Sport::RUNNING, SubSport::GENERIC),
                    1 => Step::PoolSwim(at(t), Pool::meters(25.0)),
                    _ => Step::Session(at(t), Sport::TRAINING, SubSport::STRENGTH_TRAINING),
                });
            }
            _ => {}
        }
    }
    steps.push(Step::End(at(t + 1)));
    (steps, c)
}

proptest! {
    /// Any mix of pool lengths, strength sets, rests, beat intervals, developer values and raw
    /// fields and messages writes the same bytes in every driver, sync and async, and both
    /// decoders read back what was given.
    #[test]
    fn any_mixed_activity_decodes_as_given(
        auto in any::<bool>(),
        acts in prop::collection::vec(mixed(), 0..120),
    ) {
        let (steps, want) = mixed_activity(&acts);
        let options = Options::new().compressed_timestamps(true).auto_multisport(auto);
        let bytes = encode(options, &steps);
        prop_assert!(fitparser::from_bytes(&bytes).is_ok());
        let records = messages(&bytes, 20);
        let beats: Vec<u16> = messages(&bytes, 78)
            .iter()
            .flat_map(|m| {
                let time = mesgdef::Hrv::from(m).time;
                time.iter().copied().filter(|&v| v != 0xFFFF).collect::<Vec<_>>()
            })
            .collect();
        let got = Counts {
            records: records.len(),
            with_developer: records.iter().filter(|m| !m.developer_fields.is_empty()).count(),
            with_raw: records.iter().filter(|m| m.fields.iter().any(|f| f.num == 108)).count(),
            gears: messages(&bytes, 21).iter().filter(|m| mesgdef::Event::from(*m).event.0 == 43).count(),
            lengths: messages(&bytes, 101).len(),
            sets: messages(&bytes, 225).len(),
            beats,
        };
        prop_assert_eq!(got, want);
    }
}

/// A triathlon of named legs, its transitions unnamed.
fn triathlon(w: &mut Writer<'_>) -> Result<(), fit_encoder::Error> {
    let legs = [
        (Sport::SWIMMING, SubSport::OPEN_WATER, "Open Water"),
        (Sport::TRANSITION, SubSport::SWIM_TO_BIKE_TRANSITION, ""),
        (Sport::CYCLING, SubSport::ROAD, "Bike"),
        (Sport::TRANSITION, SubSport::BIKE_TO_RUN_TRANSITION, ""),
        (Sport::RUNNING, SubSport::STREET, "Run"),
    ];
    w.start(at(0), &creator())?;
    for (t, (sport, sub_sport, name)) in (0..).step_by(10).zip(legs) {
        w.leg(at(t), &Leg::new(sport, sub_sport).named(name))?;
        w.record(&Record::new(at(t + 1)).heart_rate(hr(t)))?;
    }
    w.end(at(50))
}

#[test]
fn a_multisport_activity_names_its_legs_and_how_they_began() {
    for auto in [true, false] {
        let options = Options::new().auto_multisport(auto);
        let bytes = fit_encoder::write(VecSink::default(), options, triathlon).unwrap().0;
        assert_eq!(fit_encoder::to_vec(options, triathlon).unwrap(), bytes);

        let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
        // Each sport comes as its session starts: after the timer starts, then after the
        // session before it.
        let order: Vec<u16> =
            fit.messages.iter().map(|m| m.num.0).filter(|n| [12, 18, 21].contains(n)).collect();
        assert_eq!(order, [21, 12, 18, 12, 18, 12, 18, 12, 18, 12, 21, 18]);
        let rs = |n: u16| fit.messages.iter().filter(move |m| m.num.0 == n);
        let sports: Vec<_> =
            rs(12).map(mesgdef::Sport::from).map(|s| (s.sport.0, s.sub_sport.0, s.name)).collect();
        let sessions: Vec<_> = rs(18)
            .map(mesgdef::Session::from)
            .map(|s| (s.sport.0, s.sub_sport.0, s.trigger.0))
            .collect();
        let legged = if auto { 2 } else { 1 };
        assert_eq!(
            sessions,
            [(5, 18, legged), (3, 34, legged), (2, 7, legged), (3, 32, legged), (1, 2, 0)],
            "auto: {auto}"
        );
        let names: Vec<&str> = sports.iter().map(|s| &*s.2).collect();
        assert_eq!(names, ["Open Water", "", "Bike", "", "Run"]);
        assert!(sports.iter().zip(&sessions).all(|(a, b)| (a.0, a.1) == (b.0, b.1)));
        let activity = mesgdef::Activity::from(rs(34).next().unwrap());
        assert_eq!((activity.num_sessions, activity.r#type.0), (5, u8::from(auto)));

        let recs = fitparser::from_bytes(&bytes).unwrap();
        let triggers: Vec<String> =
            of_kind(&recs, "session").iter().map(|s| text(&s["trigger"])).collect();
        let legged = if auto { "auto_multi_sport" } else { "manual" };
        assert_eq!(triggers, [legged, legged, legged, legged, "activity_end"]);
        let sports: Vec<(String, Option<String>)> = of_kind(&recs, "sport")
            .iter()
            .map(|s| (text(&s["sport"]), s.get("name").map(text)))
            .collect();
        assert_eq!(sports[0], ("swimming".to_owned(), Some("Open Water".to_owned())));
        assert_eq!(sports[1], ("transition".to_owned(), None));
        let kind = text(&of_kind(&recs, "activity")[0]["type"]);
        assert_eq!(kind, if auto { "auto_multi_sport" } else { "manual" });
    }
}

/// A swimrun whose wearer moves on by hand from the first swim, as a Forerunner 965 does, and
/// again to the last.
fn swimrun(w: &mut Writer<'_>) -> Result<(), fit_encoder::Error> {
    let legs = [
        Leg::new(Sport::SWIMMING, SubSport::OPEN_WATER),
        Leg::new(Sport::TRANSITION, SubSport::GENERIC).by_hand(),
        Leg::new(Sport::RUNNING, SubSport::TRAIL),
        Leg::new(Sport::TRANSITION, SubSport::GENERIC),
        Leg::new(Sport::SWIMMING, SubSport::OPEN_WATER).by_hand().named("Swim"),
    ];
    w.start(at(0), &creator())?;
    for (t, leg) in (0..).step_by(10).zip(legs) {
        w.leg(at(t), &leg)?;
        w.record(&Record::new(at(t + 1)).heart_rate(hr(t)))?;
    }
    w.end(at(50))
}

#[test]
fn a_leg_moved_to_by_hand_ends_the_one_before_by_hand() {
    for auto in [true, false] {
        let options = Options::new().auto_multisport(auto);
        let bytes = fit_encoder::write(VecSink::default(), options, swimrun).unwrap().0;
        assert_eq!(fit_encoder::to_vec(options, swimrun).unwrap(), bytes);

        let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
        let rs = |n: u16| fit.messages.iter().filter(move |m| m.num.0 == n);
        let triggers: Vec<u8> = rs(18).map(|m| mesgdef::Session::from(m).trigger.0).collect();
        let want = if auto { [1, 2, 2, 1, 0] } else { [1, 1, 1, 1, 0] };
        assert_eq!(triggers, want, "auto: {auto}");
        let laps: Vec<u8> = rs(19).map(|m| mesgdef::Lap::from(m).lap_trigger.0).collect();
        assert_eq!(laps, [7; 5], "the session ends each leg's last lap, as a watch writes it");
        let activity = mesgdef::Activity::from(rs(34).next().unwrap());
        assert_eq!(activity.r#type.0, u8::from(auto));

        let recs = fitparser::from_bytes(&bytes).unwrap();
        let triggers: Vec<String> =
            of_kind(&recs, "session").iter().map(|s| text(&s["trigger"])).collect();
        let (hand, auto_) = ("manual", if auto { "auto_multi_sport" } else { "manual" });
        assert_eq!(triggers, [hand, auto_, auto_, hand, "activity_end"]);
        let name = of_kind(&recs, "sport")[4].get("name").map(text);
        assert_eq!(name.as_deref(), Some("Swim"));
    }
}

#[test]
fn a_pool_swim_names_its_profile() {
    let swim = |w: &mut Writer<'_>| -> Result<(), fit_encoder::Error> {
        w.start(at(0), &creator())?;
        w.leg(at(0), &Leg::pool_swim(Pool::meters(25.0)).named("Pool Swim"))?;
        for n in 1..=4 {
            w.length(at(n * 30), &Length::swum(SwimStroke::FREESTYLE, 20))?;
        }
        w.end(at(130))
    };
    let bytes = fit_encoder::to_vec(Options::new(), swim).unwrap();
    let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
    let rs = |n: u16| fit.messages.iter().filter(move |m| m.num.0 == n);
    let sports: Vec<_> = rs(12)
        .map(mesgdef::Sport::from)
        .map(|s| (s.sport.0, s.sub_sport.0, s.name.to_string()))
        .collect();
    assert_eq!(sports, [(5, 17, "Pool Swim".to_owned())]);
}

#[test]
fn laps_say_what_ended_them() {
    let steps = [
        Step::Start(at(0)),
        Step::Session(at(0), Sport::RUNNING, SubSport::STREET),
        Step::Record(Record::new(at(1)).heart_rate(100)),
        Step::Lap(at(10)),
        Step::Session(at(20), Sport::CYCLING, SubSport::ROAD),
        Step::Record(Record::new(at(21)).heart_rate(100)),
        Step::End(at(30)),
    ];
    let bytes = encode(Options::new(), &steps);
    let recs = fitparser::from_bytes(&bytes).unwrap();
    let triggers: Vec<String> =
        of_kind(&recs, "lap").iter().map(|l| text(&l["lap_trigger"])).collect();
    assert_eq!(triggers, ["manual", "session_end", "session_end"]);
    let laps = messages(&bytes, 19);
    let triggers: Vec<u8> = laps.iter().map(|m| mesgdef::Lap::from(m).lap_trigger.0).collect();
    assert_eq!(triggers, [0, 7, 7]);
}

#[test]
fn automatic_laps_say_what_ended_them() {
    let source = |w: &mut Writer<'_>| -> Result<(), fit_encoder::Error> {
        w.start(at(0), &creator())?;
        w.session(at(0), Sport::RUNNING, SubSport::STREET)?;
        w.record(&Record::new(at(1)).heart_rate(100))?;
        w.lap_by(at(10), LapTrigger::Distance)?;
        w.lap_by(at(20), LapTrigger::Time)?;
        w.lap_by(at(30), LapTrigger::PositionMarked)?;
        w.lap(at(40))?;
        w.end(at(50))
    };
    let bytes = fit_encoder::to_vec(Options::new(), source).unwrap();
    let recs = fitparser::from_bytes(&bytes).unwrap();
    let triggers: Vec<String> =
        of_kind(&recs, "lap").iter().map(|l| text(&l["lap_trigger"])).collect();
    assert_eq!(triggers, ["distance", "time", "position_marked", "manual", "session_end"]);
    let fit = rustyfit::Decoder::new().decode(&bytes[..]).unwrap().unwrap();
    let triggers: Vec<u8> = fit
        .messages
        .iter()
        .filter(|m| m.num.0 == 19)
        .map(|m| mesgdef::Lap::from(m).lap_trigger.0)
        .collect();
    assert_eq!(triggers, [2, 1, 6, 0, 7]);
}

#[test]
fn lap_triggers_go_by_the_profile_names() {
    let every = [
        LapTrigger::Manual,
        LapTrigger::Time,
        LapTrigger::Distance,
        LapTrigger::PositionStart,
        LapTrigger::PositionLap,
        LapTrigger::PositionWaypoint,
        LapTrigger::PositionMarked,
        LapTrigger::FitnessEquipment,
    ];
    let source = |w: &mut Writer<'_>| -> Result<(), fit_encoder::Error> {
        w.start(at(0), &creator())?;
        w.session(at(0), Sport::RUNNING, SubSport::STREET)?;
        for (s, trigger) in (1..).zip(every) {
            w.lap_by(at(s), trigger)?;
        }
        w.end(at(10))
    };
    let bytes = fit_encoder::to_vec(Options::new(), source).unwrap();
    let recs = fitparser::from_bytes(&bytes).unwrap();
    let decoded: Vec<String> =
        of_kind(&recs, "lap").iter().map(|l| text(&l["lap_trigger"])).collect();
    let mut named: Vec<String> = every.iter().map(ToString::to_string).collect();
    named.push("session_end".into());
    assert_eq!(decoded, named);
    assert_eq!(every.map(LapTrigger::name), named[..every.len()]);
    let laps = messages(&bytes, 19);
    let values: Vec<u8> = laps.iter().map(|m| mesgdef::Lap::from(m).lap_trigger.0).collect();
    assert_eq!(values, [0, 1, 2, 3, 4, 5, 6, 8, 7]);
}
