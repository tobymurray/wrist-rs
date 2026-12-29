//! The alarms' task, woken by RTC alarm A for each check `wrist_logic::time::alarms` names, their
//! journal's, and the console's `alarm`.

use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU16, AtomicU32, Ordering};

use embassy_futures::select::select;
use embassy_stm32::interrupt;
use embassy_stm32::interrupt::InterruptExt;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use mutex::raw_impls::single_core_thread_mode::ThreadModeRawMutex;
use wrist_logic::alarm_editor::{Change, Editor, ListRow, Rows, View};
use wrist_logic::haptic::{Pattern, ALARM_FOR_MS};
use wrist_logic::pages::Press;
use wrist_logic::time::alarms::{parse_hhmm, Alarm, Alarms, Checked, Days, Found, Minute, Summary, DAY};
use wrist_settings::alarms::Store;

use crate::bank2::ALARMS as PAGES;
use crate::rtc::{self, Civil};
use crate::uart::Uart;

/// How long it rings with no press: the motor's own limit.
const RING_FOR: Duration = Duration::from_millis(ALARM_FOR_MS as u64);

static ALARMS: Mutex<ThreadModeRawMutex, RefCell<Alarms>> = Mutex::new(RefCell::new(Alarms::new()));
/// What flash holds; locked for the whole of a write.
static STORE: embassy_sync::mutex::Mutex<ThreadModeRawMutex, Store> = embassy_sync::mutex::Mutex::new(Store::new());
/// Raised when [`ALARMS`] may differ from flash.
static SAVE: Signal<ThreadModeRawMutex, ()> = Signal::new();
/// Setting them on the watch, while its page is up.
static EDITOR: Mutex<ThreadModeRawMutex, Cell<Editor>> = Mutex::new(Cell::new(Editor::List(ListRow::New)));
/// When the ring in progress began.
static RINGING_SINCE: Mutex<CriticalSectionRawMutex, Cell<Option<Instant>>> = Mutex::new(Cell::new(None));
/// A ring for the task's next pass: `alarm test`'s, or one [`change`] found due.
static RING: AtomicBool = AtomicBool::new(false);
/// Set by the RTC interrupt on alarm A's match.
static MATCHED: AtomicBool = AtomicBool::new(false);
/// The forward minutes a change of zone moved the calendar, for the next pass.
static JUMPED: AtomicU16 = AtomicU16::new(0);
/// RTC interrupts this boot, for `alarm`.
static MATCHES: AtomicU32 = AtomicU32::new(0);
/// `alarm wake-test`: the uptime in ms of the second alarm A was armed for, 0 for none.
static WAKE_TEST_AT: AtomicU32 = AtomicU32::new(0);
/// How long after that second the RTC interrupt ran, in ms; `i32::MIN` before a test.
static WAKE_TEST_LATE: AtomicI32 = AtomicI32::new(i32::MIN);
/// Raised by whatever changes what [`run`] reads; it is reset before the reading.
static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

pub fn ringing() -> bool {
    RINGING_SINCE.lock(|c| c.get()).is_some()
}

/// The next alarm, while it is less than a day away, for the face.
pub fn shown() -> Option<Alarm> {
    let (checked, now) = (rtc::checked()?, rtc::now_minute()?);
    ALARMS.lock(|a| a.borrow().next_ring(checked, now)).filter(|&(_, minutes)| minutes <= u32::from(DAY)).map(|(alarm, _)| alarm)
}

/// True while a missed alarm waits for a press, for the face.
pub fn missed() -> bool {
    rtc::checked().is_some_and(|c| c.missed)
}

/// Before the executor and every reader of the alarms.
pub fn mount(uart: Uart) {
    let Ok(mut store) = STORE.try_lock() else { return };
    store.recover(&mut { PAGES });
    ALARMS.lock(|a| a.borrow_mut().copy_from(store.value()));
    uart.write_str("[alarm] ");
    uart.write_u32(u32::try_from(store.value().len()).unwrap_or(u32::MAX));
    uart.write_str(" kept");
    if let Some(s) = store.selected() {
        uart.write_str("; page ");
        uart.write_u32(u32::from(s.page));
        uart.write_str(" quad-word ");
        uart.write_u32(u32::from(s.quad));
    }
    uart.write_str("; damaged quad-words ");
    uart.write_u32(u32::from(store.damaged()));
    uart.write_line("");
}

/// The calendar's minute for a check, any change of zone due applied first.
fn minute_to_check() -> Option<Minute> {
    crate::apply_zone_change(Uart::best_effort());
    rtc::now_minute()
}

/// Changes the alarms by `f` ([`Alarms::change`]).
pub fn change(f: impl FnOnce(&mut Alarms)) {
    let now = minute_to_check();
    ALARMS.lock(|alarms| {
        let mut alarms = alarms.borrow_mut();
        let Some(now) = now else { return f(&mut alarms) };
        let (found, after) = alarms.change(rtc::checked(), now, JUMPED.load(Ordering::Relaxed), f);
        if found == Found::Ring {
            RING.store(true, Ordering::Relaxed);
        }
        rtc::set_checked(after);
    });
    SAVE.signal(());
    // The task arms alarm A for them.
    WAKE.signal(());
    crate::wake_display();
}

/// The alarms in a word, for their row.
pub fn summary() -> Summary {
    ALARMS.lock(|a| a.borrow().summary(rtc::checked().zip(rtc::now_minute())))
}

/// The alarms page's rows.
pub fn overview() -> Rows {
    let next = rtc::checked().zip(rtc::now_minute());
    ALARMS.lock(|a| {
        let alarms = a.borrow();
        Rows::overview(&alarms, next.and_then(|(c, now)| alarms.next_ring(c, now)).map(|(alarm, _)| alarm.at))
    })
}

/// The editor from its start.
pub fn open_editor() {
    ALARMS.lock(|a| EDITOR.lock(|e| e.set(Editor::open(&a.borrow()))));
}

/// A press on the editor's page: false when it leaves the editor.
pub fn press(press: Press, uart: Uart) -> bool {
    let (editor, change_by) = ALARMS.lock(|a| EDITOR.lock(|e| e.get()).press(press, &a.borrow()));
    if let Some(change_by) = change_by {
        change(|alarms| change_by.apply(alarms));
        match change_by {
            Change::Set(alarm, _) => write_alarm(uart, alarm),
            Change::Delete(_) => uart.write_line("[alarm] deleted"),
        }
    }
    if let Some(editor) = editor {
        EDITOR.lock(|e| e.set(editor));
    }
    editor.is_some()
}

/// What the editor's page shows.
pub fn editor() -> View {
    let now = rtc::checked().zip(rtc::now_minute());
    ALARMS.lock(|a| {
        let alarms = a.borrow();
        EDITOR.lock(|e| e.get()).view(&alarms, |alarm| now.and_then(|(c, now)| alarms.minutes_to_ring(alarm, c, now)))
    })
}

/// Keeps the alarms in flash as they stand when it writes.
#[embassy_executor::task]
pub async fn saves() -> ! {
    let uart = Uart::best_effort();
    loop {
        SAVE.wait().await;
        let mut store = STORE.lock().await;
        let Some(mut write) = ALARMS.lock(|a| store.begin(&a.borrow())) else { continue };
        loop {
            match write.step(&mut store, &mut { PAGES }) {
                Ok(false) => embassy_futures::yield_now().await,
                Ok(true) => break uart.write_line("[alarm] saved"),
                Err(e) => break crate::settings::failure(uart, "[alarm]", e),
            }
        }
    }
}

/// The RTC's non-secure interrupt, which alarm A raises.
#[interrupt]
fn RTC() {
    MATCHES.fetch_add(1, Ordering::Relaxed);
    let at = WAKE_TEST_AT.swap(0, Ordering::Relaxed);
    if at != 0 {
        WAKE_TEST_LATE.store(now_ms().wrapping_sub(at).cast_signed(), Ordering::Relaxed);
    }
    if rtc::take_alarm_a() {
        MATCHED.store(true, Ordering::Relaxed);
        WAKE.signal(());
    }
}

/// The alarms' task: a check on each pass, then alarm A armed for the next, then asleep until
/// [`WAKE`] or the ring's end.
#[embassy_executor::task]
pub async fn run() -> ! {
    let uart = Uart::best_effort();
    // A match while the image was down is the first pass's to find, by the calendar.
    interrupt::RTC.unpend();
    unsafe { interrupt::RTC.enable() };
    loop {
        WAKE.reset();
        let minute = minute_to_check();
        let jumped = JUMPED.swap(0, Ordering::Relaxed);
        if MATCHED.swap(false, Ordering::Relaxed) {
            uart.write_str("[alarm] alarm A matched at ");
            match rtc::now_civil() {
                Some(c) => rtc::write_civil(uart, c),
                None => uart.write_str("(no calendar)"),
            }
            uart.write_line("");
        }
        if RING.swap(false, Ordering::Relaxed) {
            alert(uart);
        }
        check(uart, minute, jumped);
        arm(minute);
        // A minute that turned during the pass may be the one just armed for.
        if rtc::now_minute() != minute {
            continue;
        }
        stop_if_over(uart);
        match stops_at() {
            Some(at) => {
                select(WAKE.wait(), Timer::at(at)).await;
            }
            None => WAKE.wait().await,
        }
    }
}

/// The check at the calendar's `minute`, kept before it rings.
fn check(uart: Uart, minute: Option<Minute>, jumped: u16) {
    let Some(minute) = minute else { return };
    let kept = rtc::checked();
    let (found, after) = ALARMS.lock(|a| a.borrow_mut().check(kept, minute, jumped));
    if kept != Some(after) {
        rtc::set_checked(after);
    }
    if found != Found::Nothing {
        // One that rings once is off now.
        SAVE.signal(());
    }
    match found {
        Found::Nothing => {}
        Found::Ring => alert(uart),
        Found::Missed => {
            uart.write_line("[alarm] missed; the face says so until a press");
            crate::wake_display();
        }
    }
}

/// Minutes from `now` to the next check that could act.
fn next_check(now: Minute) -> Option<u32> {
    let checked = rtc::checked()?;
    ALARMS.lock(|a| a.borrow().next_check(checked, now))
}

fn now_ms() -> u32 {
    u32::try_from(Instant::now().as_millis() % (1 << 31)).unwrap_or(0).max(1)
}

/// Alarm A armed for the time of day of the next check, or off with none to come: it has no date,
/// so it matches each day until then, and those checks find nothing.
fn arm(minute: Option<Minute>) {
    let next = minute.and_then(|now| Some((u32::from(now.of_day()) + next_check(now)?.max(1)) % u32::from(DAY)));
    let want = next.map(|m| (u8::try_from(m / 60).unwrap_or(0), u8::try_from(m % 60).unwrap_or(0), 0));
    if rtc::alarm_a() != want {
        // Taking alarm A back ends a wake test.
        WAKE_TEST_AT.store(0, Ordering::Relaxed);
        match want {
            Some((h, m, s)) => rtc::arm_alarm_a(h, m, s),
            None => rtc::disarm_alarm_a(),
        }
    }
}

/// The ring: the face lit and shown, saying so, and the motor's alarm.
fn alert(uart: Uart) {
    RINGING_SINCE.lock(|r| r.set(Some(Instant::now())));
    crate::haptic::start(Pattern::Alarm);
    crate::ring_face();
    crate::backlight(true);
    crate::wake_display();
    uart.write_line("[alarm] ringing");
}

/// When the ring stops by itself, while it rings.
fn stops_at() -> Option<Instant> {
    RINGING_SINCE.lock(|c| c.get()).map(|since| since + RING_FOR)
}

/// The ring's end once [`RING_FOR`] has passed with no press.
fn stop_if_over(uart: Uart) {
    if stops_at().is_some_and(|at| Instant::now() >= at) {
        RINGING_SINCE.lock(|r| r.set(None));
        crate::haptic::stop();
        crate::backlight(false);
        crate::wake_display();
        uart.write_str("[alarm] stopped after ");
        uart.write_u32(u32::try_from(RING_FOR.as_secs()).unwrap_or(u32::MAX));
        uart.write_line(" s with no press");
    }
}

/// The button task's, for a press while it rings: the ring stopped, and how long it rang.
pub fn dismiss() -> Option<Duration> {
    let rang = RINGING_SINCE.lock(|c| c.take()).map(|since| since.elapsed())?;
    crate::haptic::stop();
    WAKE.signal(());
    Some(rang)
}

/// The button task's, for any other press, the face up or not: true when it saw a missed alarm.
pub fn seen(on_face: bool) -> bool {
    let Some((c, after)) = rtc::checked().map(|c| (c, c.pressed(on_face))) else { return false };
    if after == c {
        return false;
    }
    rtc::set_checked(after);
    crate::wake_display();
    true
}

/// After a change of zone moved the calendar by `shift` minutes.
pub fn calendar_moved(shift: i32) {
    let forward = u16::try_from(shift.clamp(0, i32::from(DAY))).unwrap_or(0);
    JUMPED.fetch_max(forward, Ordering::Relaxed);
    WAKE.signal(());
    crate::wake_display();
}

/// After `time set` moved the clock from `before` ([`Alarms::calendar_set`]).
pub fn clock_set(before: Option<Minute>, now: Civil) {
    if let Some(now) = Minute::of(now) {
        rtc::set_checked(ALARMS.lock(|a| a.borrow_mut().calendar_set(rtc::checked(), before, now)));
    }
    WAKE.signal(());
}

const USAGE: &str = "[alarm] usage: alarm [HH:MM [once|daily|weekdays|weekends]|on HH:MM|off [HH:MM]|del HH:MM|test|wake-test <s>] (24-hour, local)";

/// `alarm [HH:MM [days]|on HH:MM|off [HH:MM]|del HH:MM|test|wake-test <s>]`.
pub async fn command(args: &[u8], uart: Uart) {
    let mut words = core::str::from_utf8(args).unwrap_or("?").split_ascii_whitespace();
    let (word, time, more) = (words.next(), words.next(), words.next());
    if more.is_some() {
        return uart.write_line(USAGE);
    }
    let minute = |text: &str| parse_hhmm(text).map(|(h, m)| u16::from(h) * 60 + u16::from(m));
    match (word, time) {
        (None, _) => write_all(uart).await,
        (Some("test"), None) => {
            RING.store(true, Ordering::Relaxed);
            WAKE.signal(());
            uart.write_line("[alarm] test: rings now, as at its time");
        }
        (Some("wake-test"), seconds) => wake_test(seconds.unwrap_or(""), uart),
        (Some("off"), None) => {
            change(|alarms| {
                for at in 0..DAY {
                    if let Some(a) = alarms.get(at) {
                        alarms.set(Alarm { on: false, ..a });
                    }
                }
            });
            uart.write_line("[alarm] every alarm off");
            RING.store(false, Ordering::Relaxed);
            if dismiss().is_some() {
                crate::backlight(false);
                uart.write_line("[alarm] ringing stopped");
            }
        }
        (Some(verb @ ("on" | "off" | "del")), Some(time)) => {
            let Some(at) = minute(time) else { return uart.write_line(USAGE) };
            let Some(alarm) = ALARMS.lock(|a| a.borrow().get(at)) else { return uart.write_line("[alarm] none at that time") };
            if verb == "del" {
                change(|alarms| {
                    alarms.remove(at);
                });
                return uart.write_line("[alarm] deleted");
            }
            set(Alarm { on: verb == "on", ..alarm }, uart);
        }
        (Some(time), days) => {
            let alarm = parse_hhmm(time).zip(days.map_or(Some(Days::ONCE), Days::parse)).and_then(|((h, m), days)| Alarm::new(h, m, days));
            match alarm {
                Some(alarm) => set(alarm, uart),
                None => uart.write_line(USAGE),
            }
        }
    }
}

fn set(alarm: Alarm, uart: Uart) {
    change(|alarms| {
        alarms.set(alarm);
    });
    write_alarm(uart, alarm);
}

/// The alarms in the order of the day, how far they are checked, and alarm A.
async fn write_all(uart: Uart) {
    let mut at = 0;
    while let Some(alarm) = ALARMS.lock(|a| a.borrow().iter().find(|a| a.at >= at)) {
        write_alarm(uart, alarm);
        uart.pace().await;
        at = alarm.at + 1;
    }
    if at == 0 {
        uart.write_line("[alarm] none set");
    }
    uart.write_str("[alarm] ");
    write_checked(uart, rtc::checked_word());
    uart.write_line(if ringing() { "; ringing" } else { "" });
    write_alarm_a(uart);
}

/// `[alarm] 07:00 on, weekdays; rings in 7 h 25 min`.
fn write_alarm(uart: Uart, alarm: Alarm) {
    uart.write_str("[alarm] ");
    write_hm(uart, alarm.hour(), alarm.minute());
    uart.write_str(if alarm.on { " on, " } else { " off, " });
    uart.write_str(alarm.days.word().unwrap_or("chosen days"));
    let now = rtc::now_minute();
    match rtc::checked().zip(now).and_then(|(c, now)| ALARMS.lock(|a| a.borrow().minutes_to_ring(alarm, c, now))) {
        Some(minutes) => {
            uart.write_str("; rings in ");
            crate::power::write_duration(uart, u64::from(minutes) * 60);
        }
        None if alarm.on && now.is_none() => uart.write_str("; the calendar is not set, so it cannot ring"),
        None => {}
    }
    uart.write_line("");
}

/// `checked to 2026-12-22 07:00:00 (BKP4R …)`, for the alarms' register `word`, read earlier.
pub fn write_checked(uart: Uart, word: u32) {
    match Checked::decode(word) {
        Some(c) => {
            uart.write_str("checked to ");
            rtc::write_civil(uart, c.to.civil());
            if c.missed {
                uart.write_str(", one missed and not yet seen");
            }
        }
        None => uart.write_str("not yet checked"),
    }
    uart.write_str(" (BKP4R ");
    uart.write_hex32(word);
    uart.write_str(")");
}

/// `alarm wake-test <s>`: alarm A alone, armed off the minute's wakes, so the delay `alarm` then
/// reports shows whether its interrupt woke the core.
fn wake_test(args: &str, uart: Uart) {
    let (Some(s), Some(now), Some(into)) = (args.parse::<u32>().ok().filter(|s| (2..=3600).contains(s)), rtc::now_minute(), rtc::ms_into_minute()) else {
        return uart.write_line("[alarm] usage: alarm wake-test <2 to 3600 seconds> (the calendar must be set)");
    };
    let next = next_check(now).map(|n| (n * 60).saturating_sub(into / 1000));
    if next.is_some_and(|due| due <= s) {
        return uart.write_line("[alarm] wake test refused: an alarm's next check comes first");
    }
    let of_day = u32::from(now.of_day()) * 60 + into / 1000;
    let at = (of_day + s) % 86_400;
    let (h, m, sec) = (at / 3600, at / 60 % 60, at % 60);
    let byte = |v: u32| u8::try_from(v).unwrap_or(0);
    WAKE_TEST_LATE.store(i32::MIN, Ordering::Relaxed);
    WAKE_TEST_AT.store(now_ms().wrapping_add(s * 1000 - into % 1000).max(1), Ordering::Relaxed);
    rtc::arm_alarm_a(byte(h), byte(m), byte(sec));
    uart.write_str("[alarm] wake test: alarm A armed for ");
    write_hm(uart, byte(h), byte(m));
    uart.write_str(":");
    if sec < 10 {
        uart.write_str("0");
    }
    uart.write_u32(sec);
    uart.write_line("; `alarm` after it says how late its interrupt ran");
}

/// What alarm A holds, and the RTC's interrupts this boot.
fn write_alarm_a(uart: Uart) {
    uart.write_str("[alarm] alarm A ");
    match rtc::alarm_a() {
        Some((h, m, s)) => {
            uart.write_str("armed for ");
            write_hm(uart, h, m);
            if s != 0 {
                uart.write_str(if s < 10 { ":0" } else { ":" });
                uart.write_u32(u32::from(s));
            }
        }
        None => uart.write_str("off"),
    }
    uart.write_str(if interrupt::RTC.is_enabled() { ", RTC interrupt on" } else { ", RTC interrupt off" });
    uart.write_str("; ");
    uart.write_u32(MATCHES.load(Ordering::Relaxed));
    uart.write_line(" RTC interrupts this boot");
    let late = WAKE_TEST_LATE.load(Ordering::Relaxed);
    if late != i32::MIN {
        uart.write_str("[alarm] wake test: the interrupt ran ");
        if late < 0 {
            uart.write_str("-");
        }
        uart.write_u32(late.unsigned_abs());
        uart.write_line(" ms after its second");
    }
}

fn write_hm(uart: Uart, h: u8, m: u8) {
    for (sep, v) in [("", h), (":", m)] {
        uart.write_str(sep);
        if v < 10 {
            uart.write_str("0");
        }
        uart.write_u32(u32::from(v));
    }
}
