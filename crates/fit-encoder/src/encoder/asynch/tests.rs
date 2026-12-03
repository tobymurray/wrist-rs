use super::*;
use crate::developer::{InLap, InRecord, InSession};
use crate::messages::{Altitude, Exercise};
use crate::types::{ExerciseCategory, Manufacturer, Position, SwimStroke};
use crate::{OnePass, PatchSink, Sink, VecSink};
use embassy_futures::{block_on, yield_now};
use std::collections::BTreeSet;
use std::vec;
use std::vec::Vec;

const T: Timestamp = Timestamp::from_fit(0x1122_3344);

fn at(s: u32) -> Timestamp {
    Timestamp::from_fit(0x1122_3344 + s)
}

fn creator() -> Device<'static> {
    Device::new(Manufacturer::DEVELOPMENT, 7).serial_number(9).product_name("Nineteen bytes long")
}

/// One call on a writer.
#[derive(Clone, Copy)]
enum Step {
    Start(Timestamp),
    Device,
    Session(Timestamp, Sport),
    Record(Record),
    Lap(Timestamp),
    Pause(Timestamp),
    Resume(Timestamp),
    End(Timestamp),
    PoolSwim(Timestamp),
    Length(Timestamp, u16),
    Rest(Timestamp),
    EndRest(Timestamp),
    Set(Timestamp, u16),
    Beats(u16),
    /// Declares a developer with a record, a lap and a session field.
    Developer,
    DevRecord(Record),
    DevLap,
    DevSession,
    RawRecord(Record),
    Raw(Timestamp),
}

/// The fields [`Step::Developer`] declares.
type DevFields = (DevField<u16, InRecord>, DevField<f32, InLap>, DevField<str, InSession>);

fn app() -> Developer {
    Developer::new([3; 16]).application_version(7)
}

fn gear(t: Timestamp) -> [RawField<'static>; 3] {
    [RawField::number(253, t.fit()), RawField::enumeration(0, 43), RawField::enumeration(1, 3)]
}

fn set(reps: u16) -> Set {
    Set::new().exercise(Exercise::new(ExerciseCategory::SQUAT).name(3)).repetitions(reps)
}

/// Sessions of each kind with laps, a pause, a sensor, records of several layouts with both
/// headers, pool lengths and strength sets with rests, beat intervals, and developer and raw
/// fields and messages.
fn activity() -> Vec<Step> {
    let mut steps =
        vec![Step::Start(T), Step::Device, Step::Session(T, Sport::RUNNING), Step::Developer];
    for s in 0..300u32 {
        let t = at(s * 2 + s / 50 * 40);
        let mut r = Record::new(t).heart_rate(100 + (s % 50) as u8);
        if s % 3 == 0 {
            r = r.position(Position::from_degrees(45.0, -75.0 + f64::from(s) / 1e4).unwrap());
        }
        if s % 5 == 0 {
            r = r.distance_advanced_meters(3.0).speed_meters_per_second(3.0).cadence_rpm(80);
        }
        if s % 7 == 0 {
            r = r.altitude(Altitude::barometric_meters(f64::from(s % 40))).power_watts(200);
        }
        steps.extend([Step::Beats(800 + (s % 9) as u16), Step::Record(Record::new(t))]);
        steps.push(match s % 4 {
            0 => Step::DevRecord(r),
            1 => Step::RawRecord(r),
            _ => Step::Record(r),
        });
        match s {
            30 => steps.push(Step::Raw(t)),
            100 => steps.extend([Step::DevLap, Step::Lap(t)]),
            150 => steps.extend([Step::Pause(t), Step::Resume(t)]),
            200 => steps.extend([Step::DevSession, Step::Session(t, Sport::CYCLING)]),
            _ => {}
        }
    }
    steps.push(Step::PoolSwim(at(2000)));
    for n in 0..12u16 {
        let t = 2030 + u32::from(n) * 30;
        steps.push(Step::Length(at(t), n));
        if n % 4 == 3 {
            steps.extend([Step::Rest(at(t)), Step::EndRest(at(t + 15))]);
        }
    }
    steps.extend([Step::Rest(at(2400)), Step::Session(at(2500), Sport::TRAINING)]);
    for n in 0..6u16 {
        let t = 2540 + u32::from(n) * 60;
        steps.push(Step::Set(at(t), 8 + n));
        if n % 2 == 0 {
            steps.extend([Step::Rest(at(t)), Step::EndRest(at(t + 30))]);
        }
    }
    steps.push(Step::Rest(at(2900)));
    steps.extend([Step::DevLap, Step::DevSession, Step::Beats(900), Step::End(at(3000))]);
    steps
}

fn sub_sport(sport: Sport) -> SubSport {
    if sport == Sport::TRAINING {
        SubSport::STRENGTH_TRAINING
    } else {
        SubSport::GENERIC
    }
}

fn name(sport: Sport) -> &'static str {
    if sport == Sport::CYCLING {
        "Bike"
    } else {
        ""
    }
}

fn length(n: u16) -> Length {
    if n % 5 == 4 {
        Length::drill()
    } else {
        Length::swum(SwimStroke::new(u8::try_from(n % 4).unwrap()), 14 + n)
    }
}

fn emit(w: &mut Writer<'_>, steps: &[Step]) -> Result<(), Error> {
    let mut dev: Option<DevFields> = None;
    for &step in steps {
        match step {
            Step::Start(t) => w.start(t, &creator()),
            Step::Device => w.device(&Device::new(Manufacturer::DEVELOPMENT, 2)),
            Step::Session(t, sport) => {
                w.leg(t, &Leg::new(sport, sub_sport(sport)).named(name(sport)))
            }
            Step::Record(r) => w.record(&r),
            Step::Lap(t) => w.lap(t),
            Step::Pause(t) => w.pause(t),
            Step::Resume(t) => w.resume(t),
            Step::End(t) => w.end(t),
            Step::PoolSwim(t) => w.leg(t, &Leg::pool_swim(Pool::meters(25.0)).named("Pool Swim")),
            Step::Length(t, n) => w.length(t, &length(n)),
            Step::Rest(t) => w.rest(t),
            Step::EndRest(t) => w.end_rest(t),
            Step::Set(t, reps) => w.set(t, &set(reps)),
            Step::Beats(ms) => w.beat_intervals_ms(&[ms, ms + 3, ms - 4]),
            Step::Developer => {
                let a = w.developer(&app())?;
                let r = w.declare(&a.field(0, "SmO2").units("%"))?;
                let l = w.declare(&a.field(1, "Feel"))?;
                dev = Some((r, l, w.declare(&a.string(2, "Note", 40))?));
                Ok(())
            }
            Step::DevRecord(r) => w.record_with(&r, &[dev.ok_or(Error::Undeclared)?.0.value(61)]),
            Step::DevLap => w.developer_value(&dev.ok_or(Error::Undeclared)?.1, 7.5),
            Step::DevSession => w.developer_value(&dev.ok_or(Error::Undeclared)?.2, "warm"),
            Step::RawRecord(r) => w.record_with(&r, &[RawField::number(108, 1850u16).into()]),
            Step::Raw(t) => w.raw_message(21, &gear(t)),
        }?;
    }
    Ok(())
}

async fn emit_async<S: AsyncSink>(w: &mut AsyncWriter<'_, S>, steps: &[Step]) -> Result<(), Error> {
    let mut dev: Option<DevFields> = None;
    for &step in steps {
        match step {
            Step::Start(t) => w.start(t, &creator()).await,
            Step::Device => w.device(&Device::new(Manufacturer::DEVELOPMENT, 2)).await,
            Step::Session(t, sport) => {
                w.leg(t, &Leg::new(sport, sub_sport(sport)).named(name(sport))).await
            }
            Step::Record(r) => w.record(&r).await,
            Step::Lap(t) => w.lap(t).await,
            Step::Pause(t) => w.pause(t).await,
            Step::Resume(t) => w.resume(t).await,
            Step::End(t) => w.end(t).await,
            Step::PoolSwim(t) => {
                w.leg(t, &Leg::pool_swim(Pool::meters(25.0)).named("Pool Swim")).await
            }
            Step::Length(t, n) => w.length(t, &length(n)).await,
            Step::Rest(t) => w.rest(t).await,
            Step::EndRest(t) => w.end_rest(t).await,
            Step::Set(t, reps) => w.set(t, &set(reps)).await,
            Step::Beats(ms) => w.beat_intervals_ms(&[ms, ms + 3, ms - 4]).await,
            Step::Developer => {
                let a = w.developer(&app()).await?;
                let r = w.declare(&a.field(0, "SmO2").units("%")).await?;
                let l = w.declare(&a.field(1, "Feel")).await?;
                dev = Some((r, l, w.declare(&a.string(2, "Note", 40)).await?));
                Ok(())
            }
            Step::DevRecord(r) => {
                let f = dev.ok_or(Error::Undeclared)?.0;
                w.record_with(&r, &[f.value(61)]).await
            }
            Step::DevLap => w.developer_value(&dev.ok_or(Error::Undeclared)?.1, 7.5).await,
            Step::DevSession => w.developer_value(&dev.ok_or(Error::Undeclared)?.2, "warm").await,
            Step::RawRecord(r) => w.record_with(&r, &[RawField::number(108, 1850u16).into()]).await,
            Step::Raw(t) => w.raw_message(21, &gear(t)).await,
        }?;
    }
    Ok(())
}

/// An async sink into memory that yields before each write, and fails a write that would take
/// it past `room` with how much it holds.
#[derive(Debug, Default)]
struct Mem {
    bytes: Vec<u8>,
    writes: Vec<usize>,
    begun: Option<u32>,
    room: Option<usize>,
    patches: Vec<(u32, Vec<u8>)>,
}

impl Mem {
    fn with_room(room: usize) -> Self {
        Self { room: Some(room), ..Self::default() }
    }
}

impl AsyncSink for Mem {
    type Error = usize;

    async fn begin(&mut self, file_size: u32) -> Result<(), usize> {
        yield_now().await;
        self.begun = Some(file_size);
        Ok(())
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), usize> {
        yield_now().await;
        if self.room.is_some_and(|room| self.bytes.len() + bytes.len() > room) {
            return Err(self.bytes.len());
        }
        self.writes.push(bytes.len());
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

impl AsyncPatchSink for Mem {
    async fn patch(&mut self, back: u32, bytes: &[u8]) -> Result<(), usize> {
        yield_now().await;
        self.patches.push((back, bytes.to_vec()));
        let tail = self.bytes.len().checked_sub(back as usize).map(|s| &mut self.bytes[s..]);
        if let Some(dst) = tail.and_then(|t| t.get_mut(..bytes.len())) {
            dst.copy_from_slice(bytes);
        }
        Ok(())
    }
}

fn options() -> Options {
    Options::new().compressed_timestamps(true).auto_multisport(true)
}

fn sync_file(steps: &[Step]) -> Vec<u8> {
    crate::write(VecSink::default(), options(), |w| emit(w, steps)).unwrap().0
}

#[test]
fn two_passes_write_what_sync_does() {
    let steps = activity();
    let sync = sync_file(&steps);
    let mut mem = Mem::default();
    block_on(write_async(&mut mem, options(), async |w| emit_async(w, &steps).await)).unwrap();
    assert_eq!(mem.bytes, sync);
    assert_eq!(mem.begun, Some(u32::try_from(sync.len()).unwrap()));
    let (last, whole) = mem.writes.split_last().unwrap();
    assert!(whole.iter().all(|&n| n == ASYNC_WRITE_LEN), "{whole:?}");
    assert_eq!(*last, sync.len() % ASYNC_WRITE_LEN);
}

#[test]
fn one_pass_writes_what_sync_does_whatever_the_stage() {
    let steps = activity();
    let sync = sync_file(&steps);
    for cap in (1..=40).chain([255, ASYNC_WRITE_LEN]) {
        let mut mem = Mem::default();
        let mut file = AsyncOnePass::new(&mut mem, options());
        file.staged.cap = cap;
        block_on(emit_async(&mut file.writer(), &steps)).unwrap();
        block_on(file.finish()).unwrap();
        assert_eq!(mem.bytes, sync, "a stage of {cap}");
        let (last, whole) = mem.writes.split_last().unwrap();
        let header = usize::from(cap < 14);
        assert!(whole[header..].iter().all(|&n| n == cap), "a stage of {cap}");
        assert!((1..=cap).contains(last));
        assert_eq!(mem.patches, [(u32::try_from(sync.len()).unwrap(), sync[..14].to_vec())]);
    }
}

#[test]
fn a_call_can_outgrow_the_stage() {
    let full = |t: Timestamp, m: f64| {
        Record::new(t)
            .heart_rate(100)
            .position(Position::from_degrees(45.0 + m / 1e3, -75.0).unwrap())
            .distance_advanced_meters(3.0)
            .speed_meters_per_second(3.0)
            .cadence_rpm(80)
            .altitude(Altitude::barometric_meters(m))
            .power_watts(200)
            .temperature_celsius(20)
    };
    let steps = [
        Step::Start(T),
        Step::Session(T, Sport::RUNNING),
        Step::Record(full(at(1), 5.0)),
        Step::Record(full(at(2), 15.0)),
        Step::Session(at(3), Sport::CYCLING),
        Step::End(at(4)),
    ];
    let mut st = State::new(options(), None);
    emit(&mut Writer { out: &mut Counter, st: &mut st }, &steps[..4]).unwrap();
    let before = st.written;
    emit(&mut Writer { out: &mut Counter, st: &mut st }, &steps[4..5]).unwrap();
    assert!(
        st.written - before > u32::try_from(ASYNC_WRITE_LEN).unwrap(),
        "a lap and session defined at once"
    );

    let mut mem = Mem::default();
    let mut file = AsyncOnePass::new(&mut mem, options());
    block_on(emit_async(&mut file.writer(), &steps)).unwrap();
    block_on(file.finish()).unwrap();
    assert_eq!(mem.bytes, sync_file(&steps));
}

#[test]
fn a_full_stage_goes_at_once() {
    let mut mem = Mem::default();
    let mut file = AsyncOnePass::new(&mut mem, Options::new());
    file.staged.cap = 14 + 6;
    block_on(file.staged.put(&[1, 2, 3, 4, 5, 6])).unwrap();
    assert_eq!(file.staged.len, 0);
    block_on(file.staged.drain()).unwrap();
    file.into_sink();
    assert_eq!(mem.writes, [20], "and an empty stage writes nothing");
}

#[test]
fn sink_errors_end_the_file() {
    let steps = activity();
    let len = sync_file(&steps).len();
    for room in [0, 13, 300, 1000, len - 2, len - 1] {
        let mut mem = Mem::with_room(room);
        let mut file = AsyncOnePass::new(&mut mem, options());
        let first = block_on(emit_async(&mut file.writer(), &steps));
        let (error, mut file) = block_on(file.finish()).map(|_| ()).unwrap_err().into_parts();
        assert_eq!(first.is_err(), room <= 1000, "with room for {room}");
        if first.is_err() {
            assert_eq!(block_on(file.writer().end(at(9999))), Err(Error::Sink), "and after");
        }
        let again = block_on(file.finish()).map(|_| ()).unwrap_err().into_parts().0;
        assert_eq!(again, WriteError::Source(Error::Sink), "finishing fails again");
        assert_eq!(error, WriteError::Sink(mem.bytes.len()), "with room for {room}");
        assert!(mem.patches.is_empty(), "no header claims the messages");

        let mut mem = Mem::with_room(room);
        let written =
            block_on(write_async(&mut mem, options(), async |w| emit_async(w, &steps).await));
        assert_eq!(written.map(|_| ()), Err(WriteError::Sink(mem.bytes.len())));
        assert!(mem.bytes.len() <= room);
    }
}

#[test]
fn a_patch_error_ends_the_file() {
    struct Unpatchable(Mem);
    impl AsyncSink for Unpatchable {
        type Error = usize;
        async fn write(&mut self, bytes: &[u8]) -> Result<(), usize> {
            self.0.write(bytes).await
        }
    }
    impl AsyncPatchSink for Unpatchable {
        async fn patch(&mut self, _: u32, _: &[u8]) -> Result<(), usize> {
            yield_now().await;
            Err(7)
        }
    }
    let steps = activity();
    let mut sink = Unpatchable(Mem::default());
    let mut file = AsyncOnePass::new(&mut sink, options());
    block_on(emit_async(&mut file.writer(), &steps)).unwrap();
    let (error, file) = block_on(file.finish()).map(|_| ()).unwrap_err().into_parts();
    assert_eq!(error, WriteError::Sink(7));
    let again = block_on(file.finish()).map(|_| ()).unwrap_err().into_parts().0;
    assert_eq!(again, WriteError::Source(Error::Sink));
    assert_eq!(sink.0.bytes.len(), sync_file(&steps).len(), "the CRC went first");
}

#[test]
fn a_source_error_on_the_first_pass_writes_nothing() {
    let mut mem = Mem::default();
    let written = block_on(write_async(&mut mem, Options::new(), async |w| {
        w.start(T, &creator()).await?;
        w.end(T).await
    }));
    assert_eq!(written.map(|_| ()), Err(WriteError::Source(Error::OutOfOrder)));
    let unfinished =
        block_on(write_async(&mut mem, Options::new(), async |w| w.start(T, &creator()).await));
    assert_eq!(unfinished.map(|_| ()), Err(WriteError::Source(Error::Unfinished)));
    assert_eq!((mem.begun, mem.writes.len()), (None, 0));
}

#[test]
fn a_source_that_changes_is_caught() {
    let steps = activity();
    let (end, body) = steps.split_last().unwrap();
    let Step::End(t) = *end else { unreachable!() };
    for (extra, at_end) in [(true, false), (false, true)] {
        let mut first = true;
        let mut mem = Mem::default();
        let written = block_on(write_async(&mut mem, options(), async |w| {
            emit_async(w, body).await?;
            if core::mem::take(&mut first) == extra {
                w.record(&Record::new(t).heart_rate(1)).await?;
            }
            w.end(t).await
        }));
        assert_eq!(written.map(|_| ()), Err(WriteError::Source(Error::SourceChanged)));
        let _ = at_end;
    }
}

#[test]
fn an_unfinished_file_can_be_ended_and_finished() {
    let steps = activity();
    let (end, body) = steps.split_last().unwrap();
    let Step::End(t) = *end else { unreachable!() };
    let mut mem = Mem::default();
    let mut file = AsyncOnePass::new(&mut mem, options());
    block_on(emit_async(&mut file.writer(), body)).unwrap();
    let error = block_on(file.finish()).unwrap_err();
    assert_eq!(std::format!("{error:?}"), "FinishError { error: Source(Unfinished), .. }");
    let mut file = error.into_inner();
    block_on(file.writer().end(t)).unwrap();
    block_on(file.finish()).unwrap();
    assert_eq!(mem.bytes, sync_file(&steps));
}

#[test]
fn giving_up_writes_no_more() {
    let mut mem = Mem::default();
    let mut file = AsyncOnePass::new(&mut mem, Options::new());
    block_on(file.writer().start(T, &creator())).unwrap();
    let written = file.st.written;
    assert_eq!(std::format!("{file:?}"), std::format!("AsyncOnePass {{ written: {written}, .. }}"));
    let w = std::format!("{:?}", file.writer());
    assert_eq!(w, std::format!("AsyncWriter {{ written: {written}, .. }}"));
    file.into_sink();
    assert_eq!(mem.writes.len(), 0);
}

/// A sync sink, awaited.
struct Ready<S>(S);

#[allow(clippy::unused_async_trait_impl, reason = "a sync sink, awaited")]
impl<S: Sink> AsyncSink for Ready<S> {
    type Error = S::Error;

    async fn begin(&mut self, file_size: u32) -> Result<(), S::Error> {
        self.0.begin(file_size)
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), S::Error> {
        self.0.write(bytes)
    }
}

#[allow(clippy::unused_async_trait_impl, reason = "a sync sink, awaited")]
impl<S: PatchSink> AsyncPatchSink for Ready<S> {
    async fn patch(&mut self, back: u32, bytes: &[u8]) -> Result<(), S::Error> {
        self.0.patch(back, bytes)
    }
}

#[test]
fn borrowed_sinks() {
    let steps = activity();
    let sync = sync_file(&steps);
    let mut buf = vec![0u8; sync.len() - 1];
    let mut sink = Ready(crate::SliceSink::new(&mut buf));
    let written =
        block_on(write_async(&mut sink, options(), async |w| emit_async(w, &steps).await));
    assert_eq!(written.map(|_| ()), Err(WriteError::Sink(crate::Full)), "told the size");
    assert_eq!(sink.0.written().len(), 0);

    let mut sink = Ready(VecSink::default());
    let mut file = AsyncOnePass::new(&mut sink, options());
    block_on(emit_async(&mut file.writer(), &steps)).unwrap();
    block_on(file.finish()).unwrap();
    assert_eq!(sink.0 .0, sync);
    let mut one = OnePass::new(VecSink::default(), options()).unwrap();
    emit(&mut one.writer(), &steps).unwrap();
    assert_eq!(one.finish().unwrap().0, sync);
}

#[test]
fn a_call_holds_no_copy_of_the_state() {
    let mut mem = Mem::default();
    let mut file = AsyncOnePass::new(&mut mem, options());
    let mut w = file.writer();
    let state = core::mem::size_of::<State>();
    let record = Record::new(T);
    assert!(core::mem::size_of_val(&w.record(&record)) < state / 8);
    assert!(core::mem::size_of_val(&w.end(T)) < state / 8);
    let a = Dev { index: 0, file: 0 };
    assert!(core::mem::size_of_val(&w.declare::<u8, InLap>(&a.field(0, "f"))) < state / 8);
}

/// Polls `fut` once, as a `select` that another branch wins.
fn poll_once<F: core::future::Future>(fut: F) -> Option<F::Output> {
    let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
    match core::pin::pin!(fut).poll(&mut cx) {
        core::task::Poll::Ready(v) => Some(v),
        core::task::Poll::Pending => None,
    }
}

#[test]
fn a_call_dropped_while_its_stage_is_written_fails_the_file() {
    // A call that spills past the stage, and one that fills it exactly.
    for spills in [true, false] {
        let mut mem = Mem::default();
        let mut file = AsyncOnePass::new(&mut mem, options());
        if spills {
            block_on(file.writer().start(T, &creator())).unwrap();
            block_on(file.writer().session(T, Sport::RUNNING, SubSport::GENERIC)).unwrap();
            let written = file.st.written;
            assert!(poll_once(file.writer().end(at(1))).is_none());
            assert_eq!(file.st.written, written, "the call was not made");
        } else {
            let mut st = State::new(options(), None);
            Writer { out: &mut Counter, st: &mut st }.start(T, &creator()).unwrap();
            file.staged.cap = 14 + usize::try_from(st.written).unwrap();
            assert!(poll_once(file.writer().start(T, &creator())).is_none());
            assert_ne!(file.st.written, 0, "the call was made");
            let mut w = file.writer();
            let session = w.session(at(1), Sport::CYCLING, SubSport::GENERIC);
            assert_eq!(block_on(session), Err(Error::Sink));
        }
        assert_eq!(block_on(file.writer().end(at(2))), Err(Error::Sink));
        let error = block_on(file.finish()).map(|_| ()).unwrap_err().into_parts().0;
        assert_eq!(error, WriteError::Source(Error::Sink), "spilling: {spills}");
        assert!(mem.patches.is_empty(), "no header claims the messages");
    }

    let mut pass = 0;
    let mut mem = Mem::default();
    let written = block_on(write_async(&mut mem, options(), async |w| {
        pass += 1;
        w.start(T, &creator()).await?;
        w.session(T, Sport::RUNNING, SubSport::GENERIC).await?;
        let mut dropped = pass == 1;
        for s in 1..100 {
            let record = Record::new(at(s)).heart_rate(90);
            if dropped {
                w.record(&record).await?;
            } else if let Some(made) = poll_once(w.record(&record)) {
                made?;
            } else {
                dropped = true;
            }
        }
        w.end(at(100)).await
    }));
    assert_eq!(written.map(|_| ()), Err(WriteError::Source(Error::Sink)));
}

#[test]
fn many_beat_intervals_go_a_few_at_a_time() {
    let ms: Vec<u16> = (0..5_003).map(|i| 700 + i % 300).collect();
    let in_1024ths: Vec<u16> =
        ms.iter().map(|&n| u16::try_from(u32::from(n) * 1024 / 1000).unwrap()).collect();
    let source = |w: &mut Writer<'_>| {
        w.start(T, &creator())?;
        w.session(T, Sport::RUNNING, SubSport::GENERIC)?;
        w.beat_intervals_ms(&ms)?;
        w.beat_intervals_1024ths(&in_1024ths)?;
        w.end(at(1))
    };
    let VecSink(sync) = crate::write(VecSink::default(), options(), source).unwrap();
    let mut mem = Mem::default();
    let mut file = AsyncOnePass::new(&mut mem, options());
    block_on(async {
        let mut w = file.writer();
        w.start(T, &creator()).await?;
        w.session(T, Sport::RUNNING, SubSport::GENERIC).await?;
        let mut bad = ms.clone();
        bad[4_000] = u16::MAX;
        let written = w.st.written;
        assert_eq!(w.beat_intervals_ms(&bad).await, Err(Error::OutOfRange));
        assert_eq!(w.st.written, written, "refused whole");
        w.beat_intervals_ms(&ms).await?;
        w.beat_intervals_1024ths(&in_1024ths).await?;
        w.end(at(1)).await
    })
    .unwrap();
    assert!(file.staged.longest_spill <= ASYNC_WRITE_LEN, "{}", file.staged.longest_spill);
    block_on(file.finish()).unwrap();
    assert_eq!(mem.bytes, sync);
}

/// The `impl` blocks headed `head` in `src`, as written.
fn blocks<'a>(src: &'a str, head: &str) -> Vec<&'a str> {
    let head = std::format!("\n{head} {{\n");
    src.split(head.as_str()).skip(1).map(|block| block.split("\n}\n").next().unwrap()).collect()
}

/// The names of the functions declared in `lines` after `prefix`.
fn names<'a>(lines: impl Iterator<Item = &'a str>, prefix: &str) -> BTreeSet<&'a str> {
    let name = |rest: &'a str| rest.split(['(', '<', '[']).next().unwrap();
    let lines = lines.filter_map(|l| l.strip_prefix(prefix));
    lines.filter(|l| l.starts_with(|c: char| c.is_ascii_lowercase())).map(name).collect()
}

/// Every public call of a writer is one of an async writer's.
#[test]
fn every_call_of_a_writer_can_be_awaited() {
    let sources = [
        include_str!("../activity.rs"),
        include_str!("../extra.rs"),
        include_str!("../../encoder.rs"),
    ];
    let calls = sources.into_iter().flat_map(|src| blocks(src, "impl Writer<'_>"));
    let calls = names(calls.flat_map(str::lines), "    pub fn ");
    let awaited = blocks(include_str!("../asynch.rs"), "impl<S: AsyncSink> AsyncWriter<'_, S>");
    let [awaited] = awaited[..] else { panic!("one AsyncWriter block") };
    let listed = awaited.split("    calls! {\n").nth(1).unwrap().split("\n    }\n").next().unwrap();
    let mut awaitable = names(listed.lines(), "        ");
    awaitable.extend(names(awaited.lines(), "    pub async fn "));
    assert!(calls.len() >= 20, "{calls:?}");
    assert_eq!(awaitable, calls);
}
