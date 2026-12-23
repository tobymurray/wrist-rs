//! Durable preferences; the backup domain keeps the alarm's live flags.
use core::cell::RefCell;
use core::sync::atomic::{AtomicU8, Ordering};

use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
use mutex::raw_impls::single_core_thread_mode::ThreadModeRawMutex;
use wrist_logic::maybe::Maybe;
use wrist_logic::time::alarm::minute_of_day;
use wrist_logic::wear::WearOrientation;
use wrist_settings::{AlarmPreference, Error, Preferences, Store};

use crate::{bank2::SETTINGS, rtc, uart::Uart};

static STORE: BlockingMutex<ThreadModeRawMutex, RefCell<Maybe<Store>>> =
    BlockingMutex::new(RefCell::new(Maybe::Empty));
// Serialises whole transactions across yields.
static WRITER: Mutex<ThreadModeRawMutex, ()> = Mutex::new(());

/// Before the executor and every reader of preferences.
pub fn mount(uart: Uart) {
    crate::flash::invalidate_icache();
    let mut flash = SETTINGS;
    let store = Store::recover(&mut flash);
    uart.write_str("[settings] ");
    match store.selected() {
        Some(s) => {
            uart.write_str("page ");
            uart.write_u32(u32::from(s.page));
            uart.write_str(" slot ");
            uart.write_u32(u32::from(s.slot));
            uart.write_str(" sequence ");
            uart.write_u32(u32::try_from(s.sequence).unwrap_or(u32::MAX));
        }
        None => uart.write_str("defaults"),
    }
    uart.write_str("; damaged slots ");
    uart.write_u32(u32::from(store.damaged()));
    uart.write_line("");
    let minute = rtc::now_civil().map(minute_of_day);
    match store.value().live_alarm(rtc::alarm(), minute) {
        Some(a) => rtc::set_alarm(a),
        None => rtc::clear_alarm(),
    }
    apply(store.value().wear);
    STORE.lock(|s| s.replace(Maybe::Full(store)));
}

#[must_use]
pub fn preferences() -> Preferences {
    STORE.lock(|s| s.borrow().as_ref().map(Store::value)).unwrap_or_default()
}

/// Reports a failure; the value changes only once its record reads back.
pub async fn change(f: impl FnOnce(&mut Preferences), uart: Uart) {
    let _writer = WRITER.lock().await;
    let mut value = preferences();
    f(&mut value);
    let write = STORE.lock(|s| s.borrow_mut().as_mut().ok_or(Error::Invalid)?.begin(value));
    let mut write = match write {
        Ok(Some(w)) => w,
        Ok(None) => return,
        Err(e) => return failure(uart, e),
    };
    let mut flash = SETTINGS;
    let mut longest_us = 0;
    loop {
        let started = embassy_time::Instant::now();
        let step = STORE.lock(|s| {
            let mut s = s.borrow_mut();
            write.step(s.as_mut().ok_or(Error::Invalid)?, &mut flash)
        });
        longest_us = longest_us.max(started.elapsed().as_micros());
        match step {
            Ok(true) => {
                uart.write_str("[settings] saved; longest step ");
                uart.write_u32(u32::try_from(longest_us).unwrap_or(u32::MAX));
                uart.write_line(" us");
                return;
            }
            Ok(false) => embassy_futures::yield_now().await,
            Err(e) => return failure(uart, e),
        }
    }
}

fn failure(uart: Uart, e: Error<crate::bank2::Fault>) {
    uart.write_str("[settings] not saved: ");
    match e {
        Error::Invalid => uart.write_str("invalid preferences"),
        Error::Flash(f) => crate::flash::write_fault(uart, "storage", f),
        Error::Verify => uart.write_str("did not read back"),
    }
    uart.write_line("");
}

/// How the watch is worn now, set only through [`wear`] and at mount.
static WEAR: AtomicU8 = AtomicU8::new(WearOrientation::LeftWrist.to_u8());
static WEAR_CHANGED: Signal<ThreadModeRawMutex, ()> = Signal::new();

#[must_use]
pub fn worn() -> WearOrientation {
    WearOrientation::from_u8(WEAR.load(Ordering::Relaxed))
}

fn apply(w: WearOrientation) {
    WEAR.store(w.to_u8(), Ordering::Relaxed);
    crate::wake_display();
}

/// Wears the watch `w` at once; [`saves`] stores the wear as it stands when it writes, so the
/// last change is the one kept.
pub fn wear(w: WearOrientation) {
    apply(w);
    WEAR_CHANGED.signal(());
}

#[embassy_executor::task]
pub async fn saves() -> ! {
    let uart = Uart::best_effort();
    loop {
        WEAR_CHANGED.wait().await;
        change(|p| p.wear = worn(), uart).await;
    }
}

/// Sets the alarm live against the clock as it reads after the save's yields, saved or not.
pub async fn alarm(p: AlarmPreference, uart: Uart) {
    change(|v| v.alarm = Some(p), uart).await;
    rtc::set_alarm(p.live(rtc::now_civil().map(minute_of_day)));
}
