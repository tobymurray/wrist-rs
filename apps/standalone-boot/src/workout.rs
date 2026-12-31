//! The workout log, mounted at boot, and the workout being recorded into it: a sample once a
//! second while one is, and nothing at all while none is.

use core::fmt::Write as _;
#[cfg(feature = "emmc-write")]
use core::ops::ControlFlow;
use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_futures::select::{select4, Either4};
use embassy_sync::channel::Channel;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Instant, Timer};
use mutex::raw_impls::single_core_thread_mode::ThreadModeRawMutex;
use wrist_workout::measured::Measured;
use wrist_workout::record::{local_start, utc_of, zone_quarters, Cadence, Kind, LapBy, Plan, WallClock};
use wrist_logic::debrief::{Debrief, Second, Strap};
use wrist_logic::power::Charge;
use wrist_nmea::Taker;
use wrist_ble::profiles::concept2::Sample as RowingSample;
#[cfg(feature = "emmc-write")]
use wrist_archive::NextToKeep;
use wrist_archive::{each, newest, page, Cursor, Entry, Logged, Status, What};
use wrist_workout::fit::{software_version, Creator, FitOptions};
use wrist_workout::sample::{Rower, Sample};
#[cfg(feature = "emmc-write")]
use wrist_workout::Kept;
use wrist_workout::{Ending, Error, Header, Log, Mark, NotAPrefix, Nonce, Pick, Prefix, Standing, Summary, WorkoutId};

use wrist_display::glass::pages::Clock;
use wrist_logic::maybe::Maybe;
use wrist_logic::buttons::Pushed;
use wrist_logic::pages::{self, LogicalButton, Press};
use wrist_logic::tuning::{Change, Scope, Setting};
use wrist_display::glass::workout::{Ready, Shown, UnderWay};
use wrist_logic::haptic::Pattern;
use wrist_logic::workout::{full_in as minutes_left, refusal, start_check, Act, Activity, Ended, EndedBy, Far, Notice, Page, Pressed, Progress, Recorded, Refusal, RowerState, Told, ROUTE};
use wrist_workout::route::Sketch;

use crate::archive::WORKOUTS;
use crate::bank2::{Fault, Region, WORKOUT_LOG};
use crate::rtc;
use crate::uart::Uart;

struct Session {
    id: WorkoutId,
    progress: Progress,
    cadence: Cadence,
    clock: WallClock,
    /// The zone at the start, in minutes east, for while the clock has none.
    zone_minutes: i32,
    started_ms: u64,
    /// The fixes already recorded.
    fixes: Taker,
    /// The wearer was warned that it nears the end of the log.
    warned: bool,
    /// The wearer was told that the log lost some of it.
    loss_told: bool,
    measured: Measured,
}

impl Session {
    fn far(&self, elapsed: u32) -> Far {
        self.progress.far(elapsed, self.metres())
    }

    fn activity(&self) -> Activity {
        self.progress.activity(crate::ble::strap() != Strap::Off, crate::settings::tuning().screens())
    }

    fn ended(&self, elapsed: u32) -> Ended {
        self.progress.ended(elapsed, self.measured.metres())
    }

    fn metres(&self) -> u32 {
        self.measured.metres().unwrap_or(0)
    }
}

struct Workout {
    log: Log<Region>,
    session: Option<Session>,
    /// The workout being recorded or the last one since boot, by name, fed only the seconds the log
    /// took.
    debrief: Maybe<(WorkoutId, Debrief)>,
    /// The last workout to end since boot, by its nonce, and what it came to.
    ended: Option<(u32, Ended)>,
}

/// Locked only around calls that never await.
static WORKOUT: Mutex<ThreadModeRawMutex, RefCell<Maybe<Workout>>> = Mutex::new(RefCell::new(Maybe::Empty));

/// A recording started or ended.
static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// A start, lap, pause or resume a workout page asked for, with what its page would start.
static ASKED: Channel<CriticalSectionRawMutex, (Act, Plan), 2> = Channel::new();

/// The recording the page's Finish was chosen for: never dropped, however busy the recorder.
static STOPPING: Signal<CriticalSectionRawMutex, u32> = Signal::new();

/// The wearer is to be told of the recording, by a buzz and its page, once neither a ring nor a
/// pairing has the screen.
static NOTICE_DUE: AtomicBool = AtomicBool::new(false);

/// The workout page's state.
static PAGE: Mutex<CriticalSectionRawMutex, Cell<Page>> = Mutex::new(Cell::new(Page::new()));

static TOLD: Mutex<CriticalSectionRawMutex, Cell<Told>> = Mutex::new(Cell::new(Told::new()));

fn told<R>(f: impl FnOnce(&mut Told) -> R) -> R {
    TOLD.lock(|t| {
        let mut told = t.get();
        let r = f(&mut told);
        t.set(told);
        r
    })
}

/// Whether a press with `up` up only saw how a recording ended ([`Told::pressed`]).
pub fn sees_end(uart: Uart, taker: pages::Taker, up: pages::Page, pushed: Pushed) -> bool {
    let Some(left) = told(|t| t.pressed(rtc::end_noted(), taker, up, pushed)) else { return false };
    rtc::note_end(left);
    if left.unseen().is_none() {
        uart.write_line("[workout] the recording's end seen");
    }
    true
}

fn offers_route(kind: Kind) -> bool {
    Scope::Sport(kind).takes(Setting::Route) && crate::gnss::available()
}

/// What a start from the workout page for `kind` records.
fn selected(kind: Kind) -> Plan {
    crate::settings::tuning().plan(kind, crate::gnss::available())
}

/// The recording's nonce and whether it records a route, if one is recording.
pub fn recorded() -> Option<(u32, bool)> {
    with(|w| w.session.as_ref().map(|s| (s.id.nonce.get(), s.progress.plan().gps()))).flatten()
}

/// Whether the workout being recorded records a route.
pub fn recording_route() -> bool {
    with(|w| w.session.as_ref().is_some_and(|s| s.progress.plan().gps())).unwrap_or(false)
}

/// The sport whose page the receiver looks for its fix from, ahead of a start.
static AHEAD: Mutex<CriticalSectionRawMutex, Cell<Maybe<Kind>>> = Mutex::new(Cell::new(Maybe::Empty));

fn set_ahead(kind: Option<Kind>) {
    if AHEAD.lock(|a| a.replace(kind.map_or(Maybe::Empty, Maybe::Full))).get() != kind {
        crate::gnss::wake();
    }
}

fn ahead() -> Option<Kind> {
    AHEAD.lock(|a| a.get()).get()
}

pub fn wants_receiver() -> bool {
    recording_route() || ahead().is_some()
}

/// The sport recording, or the one whose page the receiver looks ahead from.
pub fn receiver_sport() -> Option<Kind> {
    recording().or_else(ahead)
}

/// The receiver looks for the fix of a start of `page`, the sport whose workout page is up or
/// covered, if that offers one that records a route, and not while it says how the last recording
/// ended.
pub fn look_ahead(page: Option<Kind>) {
    let offers = |kind: &Kind| selected(*kind).gps() && on_page(|p, recorded| p.ready(recorded, rtc::end_noted())) && with(|w| w.session.is_none()).unwrap_or(false);
    set_ahead(page.filter(offers));
}

/// A recording started or ended, for the recorder and the receiver.
fn changed() {
    CHANGED.signal(());
    #[cfg(feature = "emmc-write")]
    crate::keep::wake();
    crate::gnss::wake();
    crate::power::workout_changed();
}

/// How many of the newest workouts `workout list` shows.
const LISTED: usize = 16;

/// Quad-words a scan reads between yields.
const SCAN_STEPS: u16 = 48;

fn with<R>(f: impl FnOnce(&mut Workout) -> R) -> Option<R> {
    WORKOUT.lock(|w| w.borrow_mut().as_mut().map(f))
}

fn now_ms() -> u64 {
    Instant::now().as_millis()
}

/// Mounts the log, closing an activity a reset left open, and says after `label` what recovery
/// found; a recording the reset cut is said on the watch too.
pub fn mount(uart: Uart, label: &str) {
    let started = Instant::now();
    let mounted = Log::mount(WORKOUT_LOG);
    let took = started.elapsed().as_micros();
    uart.write_str(label);
    match mounted {
        Err(e) => write_error(uart, "not mounted", e),
        Ok((log, recovery)) => {
            let known = rtc::end_noted();
            let notice = known.at_boot(recovery.last.map(|s| s.ending));
            if notice != known {
                rtc::note_end(notice);
                tell_wearer();
            }
            match recovery.last {
                None => match recovery.other_format {
                    Some(version) => {
                        let _ = write!(uart.lines(), "started afresh: what it holds is of format {version}, which this build does not read, and goes as the log fills");
                    }
                    None => uart.write_str("empty"),
                },
                Some(s) => {
                    uart.write_str("newest activity ");
                    write_nonce(uart, s.header.nonce);
                    if s.ending == Ending::Open {
                        uart.write_str(", left open by a reset: closed at ");
                        uart.write_u32(s.duration);
                        uart.write_str(" s");
                        if recovery.close.is_none() {
                            uart.write_str(", but the close was not programmed");
                        }
                    } else {
                        uart.write_str(", ");
                        uart.write_str(ending(s.ending));
                    }
                }
            }
            WORKOUT.lock(|w| w.replace(Maybe::Full(Workout { log, session: None, debrief: Maybe::Empty, ended: None })));
        }
    }
    uart.write_str(" (");
    uart.write_u32(u32::try_from(took).unwrap_or(u32::MAX));
    uart.write_line(" us)");
}

/// Lets go of the log, unless a workout is being recorded; [`mount`] takes it up again.
pub fn unmount() -> bool {
    WORKOUT.lock(|w| {
        let mut w = w.borrow_mut();
        if w.as_ref().is_some_and(|w| w.session.is_some()) {
            return false;
        }
        *w = Maybe::Empty;
        true
    })
}

fn tell_wearer() {
    NOTICE_DUE.store(true, Ordering::Relaxed);
    crate::wake_display();
}

/// Whether the workout page has something to tell: due, or not yet seen.
pub fn notice() -> bool {
    NOTICE_DUE.load(Ordering::Relaxed) || rtc::end_noted().unseen().is_some()
}

/// Takes what [`tell_wearer`] left due, if anything: given with a buzz, or out of date.
pub fn give_notice() -> bool {
    NOTICE_DUE.swap(false, Ordering::Relaxed)
}

/// Hands the recorder what the page asked for, a start of `plan`; false while its queue is full,
/// which a stop never is.
fn ask(act: Act, plan: Plan) -> bool {
    match act {
        Act::RetryRower => crate::ble::pm5::retry(),
        Act::Stop(id) => {
            STOPPING.signal(id);
            true
        }
        Act::Route => {
            crate::settings::tune(Change::ToggleRoute(plan.kind()));
            true
        }
        Act::Start | Act::Lap(_) | Act::Pause | Act::Resume => ASKED.try_send((act, plan)).is_ok(),
    }
}

/// The workout being recorded, by its nonce.
fn recording_nonce() -> Option<Nonce> {
    with(|w| w.session.as_ref().map(|s| s.id.nonce)).flatten()
}

/// The kind of workout being recorded, if one is.
pub fn recording() -> Option<Kind> {
    with(|w| w.session.as_ref().map(|s| s.progress.plan().kind())).flatten()
}

/// The PM5 a start of `kind` records from, as it stands now; [`None`] for a kind that records
/// none.
fn rower(kind: Kind) -> Option<RowerState> {
    kind.records_rower().then(|| crate::ble::pm5::shown().fresh(rowing(now_ms()).is_some()))
}

pub fn rower_chosen() -> bool {
    crate::ble::pm5::shown() != RowerState::Unselected
}

/// What the page follows.
fn followed() -> Recorded {
    let now = |w: &mut Workout| match (&w.session, w.ended) {
        (Some(s), _) => Recorded::Now(s.id.nonce.get()),
        (None, Some((id, came))) => Recorded::Over(id, came),
        (None, None) => Recorded::None,
    };
    with(now).unwrap_or(Recorded::None)
}

/// `f` on the page's state, with what it follows.
fn on_page<R>(f: impl FnOnce(&mut Page, Recorded) -> R) -> R {
    let recorded = followed();
    PAGE.lock(|p| {
        let mut page = p.get();
        let r = f(&mut page, recorded);
        p.set(page);
        r
    })
}

/// The page left: the screen of a recording is kept, its menu and what else the page held go.
pub fn page_left() {
    on_page(|p, _| p.left());
    told(Told::away);
}

/// Another page over the workout page, which comes back.
pub fn page_covered() {
    on_page(|p, _| p.covered());
    told(Told::away);
}

/// The wearer on the workout page afresh.
pub fn page_opened() {
    on_page(|p, _| p.opened());
}

/// Workouts of `plan`, each as long as the mean of the newest few, that fit before the log drops
/// one it alone has, while none is being recorded.
fn room_left(plan: Plan) -> Option<u32> {
    with(|w| w.log.room_left(plan)).flatten()
}

/// What a start of `plan` would meet now.
fn can_start(plan: Plan) -> Result<u32, Refusal> {
    start_check(room_left(plan), clock_set(), rower(plan.kind()))
}

/// Whether a press on the workout page for `kind` is given as the button goes down
/// ([`Page::at_once`]).
pub fn at_once(button: LogicalButton, now_ms: u64, kind: Kind) -> Option<bool> {
    let start = can_start(selected(kind));
    let activity = activity().unwrap_or(Activity::new(kind));
    on_page(|p, recorded| p.at_once(button, rtc::end_noted(), recorded, &activity, now_ms, start, offers_route(kind)))
}

/// `press`, made at `made_ms`, on the workout page for `kind`: what it did, the act it asked for
/// handed on.
pub fn press(uart: Uart, press: Press, made_ms: u64, kind: Kind) -> Pressed {
    let plan = selected(kind);
    let start = can_start(plan);
    let activity = activity().unwrap_or(Activity::new(kind));
    let pressed = on_page(|p, recorded| p.press(press, recorded, &activity, made_ms, start, offers_route(kind)));
    if let Pressed::Kept(Some(act)) = pressed {
        if !ask(act, plan) {
            uart.write_line("[workout] the page's press dropped: the recorder is busy");
        }
    }
    pressed
}

/// The recording as its page goes by it, if there is one.
fn activity() -> Option<Activity> {
    with(|w| w.session.as_ref().map(Session::activity)).flatten()
}

/// Until when the recording's menu or a start's warning keeps the face lit, at `now_ms`.
pub fn lit_until_ms(now_ms: u64) -> Option<u64> {
    // With none recorded, any kind does.
    let activity = activity().unwrap_or(Activity::new(Kind::Cardio));
    on_page(|p, recorded| p.waits_until_ms(now_ms, recorded, &activity))
}

fn clock_set() -> bool {
    rtc::now_civil().is_some_and(|local| utc_of(rtc::seconds_of(local), rtc::zone().map_or(0, |z| z.offset)) >= 0)
}

/// What the workout page for `kind` shows at `now_ms`, `charge` the battery's, and when it next
/// changes by itself: the recording's next second, or its menu or a start's warning timing out.
pub fn view(now_ms: u64, kind: Kind, charge: Option<u8>) -> (Shown, Option<u64>) {
    let page = on_page(|p, recorded| {
        *p = p.following(recorded);
        *p
    });
    if let Some(by) = told(|t| t.up(rtc::end_noted(), now_ms)) {
        return (Shown::Told(by), None);
    }
    let bpm = heart_rate(now_ms, kind).map(u16::from);
    let rowing_speed = rowing(now_ms).and_then(|row| row.speed_mm_s);
    let recording = with(|w| {
        let s = w.session.as_ref()?;
        let (id, elapsed) = (Recorded::Now(s.id.nonce.get()), s.cadence.elapsed(now_ms));
        let (activity, far) = (s.activity(), s.far(elapsed));
        let second = s.started_ms.saturating_add(u64::from(elapsed).saturating_add(1) * 1_000);
        let next = page.waits_until_ms(now_ms, id, &activity).map_or(second, |ends| ends.min(second));
        let visit = page.visit(id)?;
        let gps = s.progress.plan().gps().then(|| crate::gnss::state(now_ms));
        let shown = Shown::Run(UnderWay {
            activity,
            visit,
            now_ms,
            far,
            pace: s.measured.pace_s_km(elapsed, rowing_speed).filter(|_| !activity.paused),
            laps: s.progress.laps(),
            bpm,
            highest: crate::settings::tuning().value(Scope::Every, Setting::MaxHeart),
            gps,
            clock: rtc::now_civil().map(|c| Clock { h: c.hour, m: c.minute, s: 0 }),
            charge,
            rower: rower(kind),
            full_in: w.log.seconds_left().and_then(minutes_left),
            loss: w.log.loss(),
            route: if visit.up(&activity, now_ms).is_some_and(|up| up.screen == ROUTE) { s.measured.sketch() } else { Sketch::EMPTY },
        });
        Some((shown, Some(next)))
    })
    .flatten();
    if let Some(recording) = recording {
        return recording;
    }
    if let Page::Ended(came) = page {
        return (Shown::Ended(came), None);
    }
    let plan = selected(kind);
    let start = can_start(plan);
    let page = on_page(|p, _| {
        p.meets(start);
        *p
    });
    let offer = page.offer(now_ms, start);
    let gps = plan.gps().then(|| crate::gnss::state(now_ms));
    let ready = Ready { kind, offer, gps, strap: crate::ble::strap() != Strap::Off, bpm, unarchived: unarchived(), on_set_up: page.on_set_up() };
    (Shown::Ready(ready), page.waits_until_ms(now_ms, Recorded::None, &Activity::new(kind)))
}

fn strap_bpm(now_ms: u64) -> Option<u8> {
    crate::ble::heart_rate(now_ms)
}

/// A gauge reading, for the workout being recorded.
pub fn reading(avg_ua: Option<i32>, charge: Charge, settled: Option<u64>) {
    with(|w| {
        if let (Some(_), Some((_, d))) = (&w.session, w.debrief.as_mut()) {
            d.reading(avg_ua, charge, settled);
        }
    });
}

fn rowing(now_ms: u64) -> Option<RowingSample> {
    crate::ble::pm5::sample(now_ms)
}

/// The heart rate a workout of `kind` records and shows at `now_ms`: the strap's, or else for
/// indoor rowing the PM5's.
pub fn heart_rate(now_ms: u64, kind: Kind) -> Option<u8> {
    strap_bpm(now_ms).or_else(|| rowing(now_ms).filter(|_| kind.records_rower()).and_then(|row| row.heart_rate))
}

/// Samples each second while a workout is recorded, and waits on [`CHANGED`] alone while none is.
#[embassy_executor::task]
pub async fn record() -> ! {
    let uart = Uart::best_effort();
    let mut told = 0;
    loop {
        told = tell_dropped(uart, told);
        let due = with(|w| w.session.as_ref().map(|s| s.cadence.deadline_ms())).flatten();
        let tick = async {
            match due {
                Some(at) => Timer::at(Instant::from_millis(at)).await,
                None => core::future::pending().await,
            }
        };
        match select4(tick, CHANGED.wait(), ASKED.receive(), STOPPING.wait()).await {
            Either4::Third((Act::Start, plan)) => {
                start(uart, plan).await;
            }
            Either4::Third((Act::Lap(at), _)) => lap(uart, at).await,
            Either4::Third((act @ (Act::Pause | Act::Resume), _)) => pause(uart, act == Act::Pause).await,
            Either4::Third((Act::Stop(id), _)) | Either4::Fourth(id) => stop(uart, Some(id)).await,
            Either4::First(()) | Either4::Second(()) | Either4::Third((Act::Route | Act::RetryRower, _)) => {}
        }
        sample(uart);
        warn_low(uart);
        embassy_futures::yield_now().await;
        follow_clock(uart);
        warn_loss(uart);
    }
}

/// Says when the log has dropped more that it alone had than the `told` said of; how many now.
fn tell_dropped(uart: Uart, told: u32) -> u32 {
    let dropped = with(|w| w.log.dropped_alone()).unwrap_or(0);
    if dropped > told {
        uart.write_str("[workout] log full: dropped the oldest ");
        uart.write_u32(dropped - told);
        uart.write_line(", neither archived nor saved");
    }
    dropped
}

/// Records the second that has ended, if one has and it is not recorded yet.
fn sample(uart: Uart) {
    let now = now_ms();
    let row = rowing(now);
    let strap = crate::ble::strap();
    let strap_bpm = strap_bpm(now);
    with(|w| {
        let Some(s) = w.session.as_mut() else { return };
        let Some(second) = s.cadence.due(now) else { return };
        if s.progress.paused() {
            return;
        }
        let receiver = crate::gnss::take(&mut s.fixes);
        let machine = row.and_then(|row| Some((row, s.measured.rowed(row.distance_dm, row.elapsed_cs)?)));
        let rower = machine.map_or(Rower::default(), |(row, cm)| Rower { distance_cm: Some(cm), speed_mm_s: row.speed_mm_s, watts: row.watts, strokes_min: row.strokes_min });
        let sample = Sample { heart_rate: heart_rate(now, s.progress.plan().kind()), rower, position: receiver.and_then(|r| r.taken.position()) };
        match w.log.record(second, sample) {
            Ok(()) => {
                s.measured.recorded(second, &sample);
                lap_itself(&mut w.log, s, now);
                if let Some((_, d)) = w.debrief.as_mut() {
                    d.second(&Second { now_ms: now, receiver, strap, heart_rate: strap_bpm.is_some() });
                }
            }
            // A marker placed at the second the tick had not reached yet.
            Err(Error::TimeWentBack) => {}
            Err(e @ (Error::Full | Error::Unsupported)) => end(w, uart, e, now),
            Err(e) => {
                write_error(uart, "[workout] a sample", e);
                uart.write_line("");
            }
        }
    });
}

/// The minutes until the recording fills the log, once near.
fn full_in() -> Option<u32> {
    with(|w| w.log.seconds_left()).flatten().and_then(minutes_left)
}

/// Warns, once a recording, that it is about to fill the log.
fn warn_low(uart: Uart) {
    let Some(minutes) = full_in() else { return };
    if with(|w| w.session.as_mut().is_none_or(|s| core::mem::replace(&mut s.warned, true))).unwrap_or(true) {
        return;
    }
    uart.say(format_args!("[workout] the recording fills the log in {minutes} min"));
    tell_wearer();
}

/// Warns, once a recording, that the log is losing it.
fn warn_loss(uart: Uart) {
    let told = |w: &mut Workout| w.log.loss().is_none() || w.session.as_mut().is_none_or(|s| core::mem::replace(&mut s.loss_told, true));
    if with(told).unwrap_or(true) {
        return;
    }
    uart.write_line("[workout] the recording is not being saved");
    tell_wearer();
}

/// Marks the lap a run ends by itself, and buzzes.
fn lap_itself(log: &mut Log<Region>, s: &mut Session, now: u64) {
    let (metres, elapsed) = (s.metres(), s.cadence.elapsed(now));
    if s.progress.laps_itself(metres) && log.lap(elapsed, LapBy::Distance).is_ok() {
        s.progress.lap(elapsed, metres, LapBy::Distance);
        crate::haptic::start(Pattern::Lap);
        crate::wake_display();
    }
}

/// Notes a step of the wall clock, from `time set` or a zone change, in the recording.
fn follow_clock(uart: Uart) {
    let Some(local) = rtc::now_civil() else { return };
    let zone = rtc::zone().map(|z| z.offset);
    let now = now_ms();
    with(|w| {
        let Some(s) = w.session.as_mut() else { return };
        let utc = utc_of(rtc::seconds_of(local), zone.unwrap_or(s.zone_minutes));
        let Some(delta) = s.clock.step(utc, now) else { return };
        let (id, elapsed) = (s.id.nonce, s.cadence.elapsed(now));
        match w.log.clock_step(elapsed, delta) {
            Ok(()) => {
                uart.write_str("[workout] ");
                write_nonce(uart, id);
                uart.write_str(": the clock stepped by ");
                write_i64(uart, i64::from(delta));
                uart.write_line(" s");
            }
            Err(e @ (Error::Full | Error::Unsupported)) => end(w, uart, e, now),
            Err(e) => {
                write_error(uart, "[workout] a clock step", e);
                uart.write_line("");
            }
        }
    });
}

/// Stops the recording the log refused, and says why, on the watch until it is seen.
fn end(w: &mut Workout, uart: Uart, refused: Error<Fault>, now: u64) {
    let Some(s) = w.session.take() else { return };
    w.ended = Some((s.id.nonce.get(), s.ended(s.cadence.elapsed(now))));
    let stopped = w.log.stop(s.cadence.elapsed(now));
    let why = if matches!(refused, Error::Full) { EndedBy::Full } else { EndedBy::Lost };
    rtc::note_end(Notice::ended(Some(why), w.log.loss().is_some()));
    changed();
    tell_wearer();
    uart.write_str("[workout] ");
    write_nonce(uart, s.id.nonce);
    write_error(uart, " stopped", refused);
    if w.log.loss().is_some() {
        uart.write_str(", not all of it saved");
    }
    if let Err(e) = stopped {
        write_error(uart, "; its stop failed", e);
    }
    uart.write_line("");
    if let Some((id, d)) = w.debrief.as_ref() {
        write_debrief(uart, *id, d);
    }
}

/// The debrief of the workout being recorded or the last one, if any.
fn write_kept(uart: Uart) {
    if let Some(Some((id, d))) = with(|w| w.debrief.get()) {
        write_debrief(uart, id, &d);
    }
}

fn write_debrief(uart: Uart, id: WorkoutId, d: &Debrief) {
    let line = |what: &dyn core::fmt::Display| {
        let mut out = uart.lines();
        out.write_str("[workout] ");
        let _ = write!(out, "{}", id.nonce);
        out.write_str(": ");
        let _ = write!(out, "{what}");
        out.write_line("");
    };
    line(&d.battery());
    if d.had_receiver() {
        line(&d.receiver());
    }
    line(&d.strap());
}

pub async fn command(args: &[u8], uart: Uart) {
    match args.trim_ascii() {
        b"" => status(uart).await,
        b"start" => {
            start(uart, Kind::Cardio.into()).await;
        }
        b"start gps" => {
            start_cardio(uart, true).await;
        }
        b"stop" => stop(uart, None).await,
        b"lap" => lap(uart, now_ms()).await,
        b"pause" => pause(uart, true).await,
        b"resume" => pause(uart, false).await,
        b"list" => list(uart).await,
        b"list all" => list_all(uart).await,
        b"dump" => dump(uart).await,
        rest => {
            let kind = rest.strip_prefix(b"start ").and_then(|word| Kind::from_word(word.trim_ascii()));
            let marks = [(&b"mark saved "[..], Mark::Saved), (b"mark given-up ", Mark::GivenUp)];
            let marked = marks.into_iter().find_map(|(word, mark)| {
                let id = core::str::from_utf8(rest.strip_prefix(word)?.trim_ascii()).unwrap_or_default();
                Some(id.parse().map(|prefix| (prefix, mark)))
            });
            match (kind, marked) {
                (Some(kind), _) => {
                    start(uart, selected(kind)).await;
                }
                (_, Some(Ok((prefix, what)))) => mark(uart, prefix, what).await,
                (_, Some(Err(e @ NotAPrefix))) => uart.say(format_args!("[workout] not marked: {e}")),
                _ => write_usage(uart),
            }
        }
    }
}

/// The workout commands and the kinds accepted by a named start.
pub fn write_usage(uart: Uart) {
    let mut out = uart.lines();
    out.write_str("[workout] usage: workout [start [");
    for (index, kind) in Kind::ALL.into_iter().enumerate() {
        if index != 0 {
            out.write_str("|");
        }
        out.write_str(kind.word());
    }
    out.write_line("|gps]|stop|lap|pause|resume|list [all]|dump|mark saved|given-up <id>]");
}

fn write_nonce(uart: Uart, nonce: Nonce) {
    let _ = write!(uart.lines(), "{nonce}");
}

fn not_mounted(uart: Uart) {
    uart.write_line("[workout] the log is not mounted");
}

/// Seconds a start of `plan` records before the log drops one it alone has, or the activity being
/// recorded.
fn room(plan: Plan) -> Option<Result<u32, Nonce>> {
    with(|w| match &w.session {
        Some(s) => Err(s.id.nonce),
        None => Ok(plan.room(w.log.headroom())),
    })
}

async fn status(uart: Uart) {
    let now = now_ms();
    let bpm = heart_rate(now, recording().unwrap_or_default());
    let recording = with(|w| {
        w.session.as_ref().map(|s| (s.id.nonce, s.cadence.elapsed(now), w.log.durable().unwrap_or_default().samples, w.log.buffered()))
    });
    match recording {
        None => not_mounted(uart),
        Some(Some((id, elapsed, durable, buffered))) => {
            uart.write_str("[workout] recording ");
            write_nonce(uart, id);
            uart.write_str(" for ");
            uart.write_u32(elapsed);
            uart.write_str(" s; ");
            uart.write_u32(durable);
            uart.write_str(" s of samples in flash, ");
            uart.write_u32(u32::from(buffered));
            uart.write_str(" in RAM; heart rate ");
            match bpm {
                Some(b) => uart.write_u32(u32::from(b)),
                None => uart.write_str("none fresh"),
            }
            uart.write_line("");
            write_kept(uart);
        }
        Some(None) => {
            embassy_futures::yield_now().await;
            if let Some(Ok(seconds)) = room(Kind::Cardio.into()) {
                uart.write_str("[workout] not recording; room for ");
                uart.write_u32(seconds);
                uart.write_line(" s before one neither archived nor saved is dropped");
            }
            write_kept(uart);
        }
    }
}

/// Starts a cardio workout, recording a route if `gps`: its nonce, or `None` if it did not start.
pub async fn start_cardio(uart: Uart, gps: bool) -> Option<u32> {
    if gps && !crate::gnss::available() {
        uart.write_line("[workout] not started: no GPS module");
        return None;
    }
    start(uart, Plan::new(Kind::Cardio, gps)).await
}

/// Starts a workout of `plan`, or says why not; a workout page, if up, shows why.
async fn start(uart: Uart, plan: Plan) -> Option<u32> {
    let started = try_start(uart, plan).await;
    if crate::page_up().records() {
        on_page(|p, recorded| p.tried(recorded, started.err().flatten()));
    }
    crate::wake_display();
    started.ok().map(Nonce::get)
}

/// The nonce of the one started, or why not, `None` when another is recording.
async fn try_start(uart: Uart, plan: Plan) -> Result<Nonce, Option<Refusal>> {
    let mounted = match room(plan) {
        None => false,
        Some(Err(id)) => {
            uart.write_str("[workout] not started: recording ");
            write_nonce(uart, id);
            uart.write_line(" already");
            return Err(None);
        }
        Some(Ok(_)) => true,
    };
    embassy_futures::yield_now().await;
    let zone = rtc::zone().map(|z| z.offset);
    let now = now_ms();
    let clock = rtc::now_civil().and_then(|local| {
        let utc = utc_of(rtc::seconds_of(local), zone.unwrap_or(0));
        Some((local, utc, u32::try_from(utc).ok()?))
    });
    let row = rowing(now);
    let rower = plan.kind().records_rower().then(|| crate::ble::pm5::shown().fresh(row.is_some()));
    let (true, Some((local, utc, start_utc)), None) = (mounted, clock, rower.and_then(RowerState::refusal)) else {
        return Err(refused(uart, mounted, clock.is_some(), rower));
    };
    let (nonce, drawn) = crate::nonce::take();
    let started = with(|w| {
        let id = w.log.start(nonce, plan.start(start_utc, zone.and_then(zone_quarters)))?;
        let clock = WallClock::new(utc, now);
        w.session = Some(Session {
            id,
            progress: Progress::new(plan),
            cadence: Cadence::new(now),
            clock,
            zone_minutes: zone.unwrap_or(0),
            started_ms: now,
            fixes: Taker::default(),
            warned: false,
            loss_told: false,
            measured: Measured::new(row.filter(|_| plan.kind().records_rower()).map(|row| (row.distance_dm, row.elapsed_cs))),
        });
        w.debrief = Maybe::Full((id, Debrief::new(crate::power::run_from(now), crate::power::charge())));
        Ok(id.nonce)
    });
    match started {
        None => {
            not_mounted(uart);
            Err(Some(Refusal::Log))
        }
        Some(Err(e)) => {
            write_error(uart, "[workout] not started", e);
            uart.write_line("");
            Err(Some(Refusal::Log))
        }
        Some(Ok(nonce)) => {
            rtc::note_end(Notice::Open);
            give_notice();
            changed();
            crate::wake_display();
            uart.write_str("[workout] ");
            write_nonce(uart, nonce);
            uart.write_str(" (");
            uart.write_str(plan.kind().word());
            uart.write_str(if plan.gps() { " with GPS" } else { "" });
            uart.write_str(") started at ");
            rtc::write_civil(uart, local);
            match zone {
                Some(minutes) => {
                    uart.write_str(" ");
                    rtc::write_zone(uart, minutes);
                }
                None => uart.write_str(", zone unknown: taken as UTC"),
            }
            uart.write_line(if drawn { "" } else { ", named without a random number" });
            Ok(nonce)
        }
    }
}

/// Says why [`refusal`] refuses a start, and returns it.
fn refused(uart: Uart, mounted: bool, clock_set: bool, rower: Option<RowerState>) -> Option<Refusal> {
    let why = refusal(mounted, clock_set, rower);
    match why {
        Some(Refusal::Clock) => uart.write_line("[workout] not started: the clock is not set (`time set`)"),
        Some(Refusal::Rower(RowerState::Unselected)) => uart.write_line("[workout] not started: no PM5 chosen (`ble pm5 <address> (random)`, or Select on rowing's workout page)"),
        Some(Refusal::Rower(RowerState::RadioOff)) => uart.write_line("[workout] not started: Bluetooth is off (`ble on`)"),
        Some(Refusal::Rower(RowerState::Connecting | RowerState::Connected)) => uart.write_line("[workout] not started: the PM5 has sent no fresh status yet"),
        Some(Refusal::Rower(RowerState::Failed)) => uart.write_line("[workout] not started: the PM5 stopped answering (`ble pm5 retry`)"),
        Some(Refusal::Log) | None => not_mounted(uart),
    }
    why
}

/// Samples the second that has ended before a marker goes in after it.
async fn catch_up(uart: Uart) {
    sample(uart);
    embassy_futures::yield_now().await;
}

/// Stops the recording of this nonce, if it still is.
pub async fn stop_recording(uart: Uart, nonce: u32) {
    stop(uart, Some(nonce)).await;
}

/// Stops the recording, or only the one of nonce `only`.
async fn stop(uart: Uart, only: Option<u32>) {
    catch_up(uart).await;
    let now = now_ms();
    let stopped = with(|w| {
        let s = w.session.take_if(|s| only.is_none_or(|n| s.id.nonce.get() == n))?;
        let elapsed = s.cadence.elapsed(now);
        w.ended = Some((s.id.nonce.get(), s.ended(elapsed)));
        let stopped = w.log.stop(elapsed);
        let lost = w.log.loss().is_some();
        rtc::note_end(Notice::ended(None, lost));
        Some((s.id.nonce, elapsed, stopped, lost))
    });
    match stopped {
        None => not_mounted(uart),
        Some(None) => uart.write_line("[workout] not recording"),
        Some(Some((id, elapsed, result, lost))) => {
            NOTICE_DUE.store(lost, Ordering::Relaxed);
            changed();
            crate::wake_display();
            uart.write_str("[workout] ");
            write_nonce(uart, id);
            uart.write_str(" stopped at ");
            uart.write_u32(elapsed);
            uart.write_str(if lost { " s, not all of it saved" } else { " s" });
            if let Err(e) = result {
                write_error(uart, ", its stop failed", e);
            }
            uart.write_line("");
            write_kept(uart);
        }
    }
}

/// Stops the recording's time, or starts it again.
async fn pause(uart: Uart, pausing: bool) {
    catch_up(uart).await;
    let now = now_ms();
    let row = rowing(now);
    let done = with(|w| {
        let s = w.session.as_mut()?;
        let elapsed = s.cadence.elapsed(now);
        let result = if pausing { w.log.pause(elapsed) } else { w.log.resume(elapsed) };
        let id = s.id.nonce;
        match result {
            Ok(()) if pausing => s.progress.pause(elapsed),
            Ok(()) => {
                s.progress.resume(elapsed);
                s.measured.resumed(row.map(|r| (r.distance_dm, r.elapsed_cs)));
            }
            Err(e @ (Error::Full | Error::Unsupported)) => {
                end(w, uart, e, now);
                return Some(None);
            }
            Err(_) => {}
        }
        Some(Some((id, elapsed, result)))
    });
    let Some(done) = done else { return not_mounted(uart) };
    let Some(done) = done else { return uart.write_line("[workout] not recording") };
    let Some((id, elapsed, result)) = done else { return };
    crate::wake_display();
    uart.write_str("[workout] ");
    write_nonce(uart, id);
    match result {
        Ok(()) => {
            uart.write_str(if pausing { " paused at " } else { " resumed at " });
            uart.write_u32(elapsed);
            uart.write_str(" s");
        }
        Err(e) => write_error(uart, if pausing { " not paused" } else { " not resumed" }, e),
    }
    uart.write_line("");
}

/// Ends the lap under way at `at_ms`.
async fn lap(uart: Uart, at_ms: u64) {
    catch_up(uart).await;
    let lapped = with(|w| {
        let s = w.session.as_mut()?;
        let elapsed = s.cadence.marked(at_ms);
        let result = if s.progress.lap_just_began(elapsed) { Err(Error::TimeWentBack) } else { w.log.lap(elapsed, LapBy::Wearer) };
        if result.is_ok() {
            s.progress.lap(elapsed, s.metres(), LapBy::Wearer);
        }
        Some((s.id.nonce, elapsed, result))
    });
    match lapped {
        None => not_mounted(uart),
        Some(None) => uart.write_line("[workout] not recording"),
        Some(Some((id, elapsed, result))) => {
            uart.write_str("[workout] ");
            write_nonce(uart, id);
            match result {
                Ok(()) => {
                    // Felt, as the screen up need not show laps.
                    crate::haptic::start(Pattern::Lap);
                    crate::wake_display();
                    uart.write_str(" lap at ");
                    uart.write_u32(elapsed);
                    uart.write_str(" s");
                }
                Err(e) => write_error(uart, " no lap", e),
            }
            uart.write_line("");
        }
    }
    warn_loss(uart);
}

/// How a workout's file is made, by whoever makes it: the same bytes each time.
pub fn fit_options() -> FitOptions<'static> {
    FitOptions::new(Creator::una_watch(software_version(env!("CARGO_PKG_VERSION"))))
}

pub struct Stored;

impl Logged for Stored {
    type Flash = Region;
    const STEPS: u16 = SCAN_STEPS;

    fn with<R>(&self, f: impl FnOnce(&mut Log<Region>) -> R) -> Option<R> {
        with(|w| f(&mut w.log))
    }
}

/// Tells the log what the archive holds.
pub fn archive_is(archive: Standing) {
    with(|w| w.log.archive_is(archive));
}

/// The next workout `next` finds in the log.
#[cfg(feature = "emmc-write")]
pub async fn next_to_keep(next: &mut NextToKeep) -> Option<Summary> {
    loop {
        embassy_futures::yield_now().await;
        if let ControlFlow::Break(found) = with(|w| next.step(&mut w.log, SCAN_STEPS))? {
            return found;
        }
    }
}

/// How many finished workouts wait for the archive.
pub async fn waiting() -> u32 {
    count(|s, archive| s.marks.waits(archive)).await
}

/// Whether the log alone has a finished workout.
#[cfg(feature = "emmc-write")]
pub async fn any_alone() -> bool {
    count(|s, archive| s.marks.alone(archive)).await > 0
}

async fn count(which: impl Fn(&Summary, &Standing) -> bool) -> u32 {
    let archive = with(|w| w.log.archive()).unwrap_or_default();
    let mut n = 0;
    each(&Stored, &mut n, |n| *n = 0, |n, s| *n += u32::from(!s.recording && which(s, &archive))).await;
    n
}

/// Whether a finished workout failed to be archived, for the workout page.
pub fn unarchived() -> bool {
    #[cfg(feature = "emmc-write")]
    {
        crate::keep::unkept()
    }
    #[cfg(not(feature = "emmc-write"))]
    {
        false
    }
}

/// Tells the log where the archive has the workout `s` lists; whether it holds that.
#[cfg(feature = "emmc-write")]
pub async fn mark_kept(s: &Summary, kept: Kept) -> bool {
    wrist_archive::mark(&Stored, s, Mark::Kept(kept)).await.is_some_and(|marked| marked.is_ok())
}

async fn mark(uart: Uart, prefix: Prefix, what: Mark) {
    let mut picked = Pick::None;
    if !each(&Stored, &mut picked, |p| *p = Pick::None, |p, s| p.take(prefix, s)).await {
        return not_mounted(uart);
    }
    let s = match picked {
        Pick::None => return uart.say(format_args!("[workout] not marked: none starts with {prefix}")),
        Pick::Several => return uart.say(format_args!("[workout] not marked: several start with {prefix}, give more digits")),
        Pick::One(s) => s,
    };
    match wrist_archive::mark(&Stored, &s, what).await {
        None => not_mounted(uart),
        Some(Ok(())) => {
            let told = match what {
                Mark::GivenUp => "given up: it is not archived, and the log may drop it",
                _ => "saved: the log may drop it",
            };
            uart.say(format_args!("[workout] {} marked {told}", s.header.nonce));
            #[cfg(feature = "emmc-write")]
            crate::keep::marked().await;
        }
        Some(Err(e)) => {
            write_error(uart, "[workout] not marked", e);
            uart.write_line("");
        }
    }
}

async fn list(uart: Uart) {
    let Some(newest) = newest::<_, _, LISTED>(&Stored, &WORKOUTS).await else { return not_mounted(uart) };
    let mut out = uart.lines();
    let _ = write!(out, "[workout] {}", newest.stored);
    out.write_str(match newest.archive {
        Status::Ready => " in the log and not marked archived",
        _ => " in the log",
    });
    if let Some(left) = room_left(Kind::Cardio.into()) {
        let _ = write!(out, "; room for about {left} more cardio before one neither archived nor saved is dropped");
    }
    let dropped = with(|w| w.log.dropped_alone()).unwrap_or(0);
    if dropped > 0 {
        let _ = write!(out, "; {dropped} neither archived nor saved dropped since mount");
    }
    if newest.unread > 0 {
        let _ = write!(out, "; {} of the archive's newest do not read", newest.unread);
    }
    out.write_line("");
    let mut listed = 0;
    for entry in newest.entries() {
        crate::console::make_room().await;
        write_entry(uart, entry, newest.standing);
        uart.pace().await;
        listed += 1;
    }
    write_listed(uart, newest.archive, listed, listed == LISTED);
}

/// One archived whose mark does not say so is listed twice, from the log and from the archive, and so
/// is what was listed before the archive failed.
async fn list_all(uart: Uart) {
    let (mut cursor, mut listed) = (Cursor::default(), 0);
    let archive = loop {
        let Some(page) = page(&Stored, &WORKOUTS, cursor).await else { return not_mounted(uart) };
        for entry in page.entries() {
            crate::console::make_room().await;
            write_entry(uart, entry, page.standing);
            uart.pace().await;
            listed += 1;
        }
        if !page.more {
            break page.archive;
        }
        cursor = page.cursor;
    };
    write_listed(uart, archive, listed, false);
}

fn write_listed(uart: Uart, archive: Status, listed: usize, newest: bool) {
    let mut out = uart.lines();
    let _ = write!(out, "[workout] {listed} listed");
    if newest {
        out.write_str(", the newest: `workout list all` has every one");
    }
    out.write_str(match archive {
        Status::Ready => "",
        Status::Unclaimed => "; there is no archive",
        Status::Failing => "; the archive does not read now, and what only it has is not among them",
    });
    out.write_line("");
}

/// Every quad-word of the log that is not erased, then the activity being recorded, as
/// [`wrist_workout::dump`] has them (`tools/wrist-fit.py`).
async fn dump(uart: Uart) {
    use wrist_workout::Flash as _;
    // Quad-words read and written between `Uart::pace` yields.
    const STEP: u16 = 8;
    let mut log = WORKOUT_LOG;
    let mut tally = wrist_workout::dump::Tally::new(log.pages());
    for page in 0..log.pages() {
        for quad in 0..wrist_workout::format::QUADS_PER_PAGE {
            if quad % STEP == 0 {
                uart.pace().await;
                crate::console::make_room().await;
            }
            if let Some(line) = tally.quad(page, quad, log.read(page, quad)) {
                uart.write_line(line.as_str());
            }
        }
    }
    uart.write_line(tally.end(recording_nonce()).as_str());
}

/// `[workout] 3fa9c01b cardio: 2026-12-10 14:02:11 +01:00, 1:02:03, ...`, one line.
fn write_entry(uart: Uart, entry: &Entry, standing: Standing) {
    match entry {
        Entry::Stored(s) => {
            write_began(uart, &s.header);
            write_figures(uart, s.duration, s.heart_rate, s.laps);
            let mut out = uart.lines();
            let _ = write!(out, ", {} s sampled", s.samples);
            if s.clock_steps != 0 {
                let _ = write!(out, ", clock stepped {:+} s", s.clock_steps);
            }
            if s.damaged > 0 {
                let _ = write!(out, ", damaged {}", s.damaged);
            }
            let _ = write!(out, ", {}, {}", if s.recording { "recording" } else { ending(s.ending) }, s.marks.told(standing));
        }
        Entry::Archived(r) => {
            if let What::Workout { header, facts, .. } = &r.what {
                write_began(uart, header);
                write_figures(uart, facts.duration, facts.heart_rate, facts.laps);
            }
            let _ = write!(uart.lines(), ", archived as {}{}", r.seq, if r.exported { ", copied off" } else { "" });
        }
        Entry::Dead(seq, header) => {
            write_began(uart, header);
            let _ = write!(uart.lines(), "archived as {seq}, which does not read");
        }
        Entry::Unread(seq) => {
            let _ = write!(uart.lines(), "[workout] archived as {seq}, which does not read or say whose it is");
        }
    }
    uart.write_line("");
}

fn write_began(uart: Uart, h: &Header) {
    let _ = write!(uart.lines(), "[workout] {} {}: ", h.nonce, Kind::name_of(h.sport, h.sub_sport));
    rtc::write_civil(uart, rtc::civil_of_seconds(local_start(h.start_utc, h.zone_quarters)));
    match h.zone_quarters {
        Some(q) => {
            uart.write_str(" ");
            rtc::write_zone(uart, i32::from(q) * 15);
        }
        None => uart.write_str(" zone unknown"),
    }
    uart.write_str(", ");
}

fn write_figures(uart: Uart, duration: u32, heart_rate: Option<(u8, u8)>, laps: u32) {
    write_duration(uart, duration);
    let mut out = uart.lines();
    let _ = match heart_rate {
        Some((avg, max)) => write!(out, ", heart rate {avg} avg {max} max"),
        None => write!(out, ", heart rate none"),
    };
    if laps > 0 {
        let _ = write!(out, ", laps {laps}");
    }
}

/// `h:mm:ss`.
fn write_duration(uart: Uart, seconds: u32) {
    uart.write_u32(seconds / 3600);
    for v in [seconds / 60 % 60, seconds % 60] {
        uart.write_str(if v < 10 { ":0" } else { ":" });
        uart.write_u32(v);
    }
}

fn write_i64(uart: Uart, v: i64) {
    uart.write_str(if v < 0 { "-" } else { "+" });
    uart.write_u32(u32::try_from(v.unsigned_abs()).unwrap_or(u32::MAX));
}

fn ending(e: Ending) -> &'static str {
    match e {
        Ending::Stopped => "stopped",
        Ending::ClosedAfterReset => "closed after a reset",
        Ending::Open => "open",
        Ending::Cut => "cut short",
    }
}

fn write_error(uart: Uart, what: &str, e: Error<Fault>) {
    uart.write_str(what);
    uart.write_str(": ");
    match e {
        Error::Flash(f) => crate::flash::write_fault(uart, "flash", f),
        Error::TooFewPages => uart.write_str("too few pages"),
        Error::TooManyPages => uart.write_str("too many pages"),
        Error::Full => uart.write_str("the activity fills the log"),
        Error::NoSuchActivity => uart.write_str("no such activity"),
        Error::MarksSpent => uart.write_str("no place is left for a mark"),
        Error::NotRecording => uart.write_str("not recording"),
        Error::Recording => uart.write_str("it is being recorded"),
        Error::Paused => uart.write_str("paused"),
        Error::Running => uart.write_str("running"),
        Error::TimeWentBack => uart.write_str("a time before one recorded"),
        Error::Frame => uart.write_str("a frame of the wrong length"),
        Error::Unsupported => uart.write_str("more than a FIT file holds"),
    }
}
