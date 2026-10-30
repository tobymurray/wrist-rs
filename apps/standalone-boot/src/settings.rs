//! Durable preferences.
use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
use mutex::raw_impls::single_core_thread_mode::ThreadModeRawMutex;
use wrist_logic::maybe::Maybe;
use wrist_logic::tuning::{Change, Tuning};
use wrist_logic::wear::WearOrientation;
use wrist_settings::{Error, Preferences, Store};

use crate::{bank2::SETTINGS, uart::Uart};

static STORE: BlockingMutex<ThreadModeRawMutex, RefCell<Maybe<Store>>> =
    BlockingMutex::new(RefCell::new(Maybe::Empty));
// Serialises whole transactions across yields.
static WRITER: Mutex<ThreadModeRawMutex, ()> = Mutex::new(());

/// Before the executor and every reader of preferences.
pub fn mount(uart: Uart) {
    crate::flash::invalidate_icache();
    let mut flash = SETTINGS;
    let store = Store::recover(&mut flash, Preferences { radio: crate::rtc::radio_noted(), ..Preferences::default() });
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
    crate::rtc::note_radio(store.value().radio);
    apply(store.value().wear);
    TABLE.store(store.value().table, Ordering::Relaxed);
    RAISE.store(store.value().raise, Ordering::Relaxed);
    hold(store.value().tuning);
    STORE.lock(|s| s.replace(Maybe::Full(store)));
}

/// The preferences in force, newer than the record where a save failed.
#[must_use]
pub fn preferences() -> Preferences {
    let saved = STORE.lock(|s| s.borrow().as_ref().map(Store::value)).unwrap_or_default();
    Preferences { radio: crate::rtc::radio_noted(), wear: worn(), raise: raise_wanted(), table: table(), tuning: tuning(), ..saved }
}

/// Writes what recovery did not read, once the image is kept: a new format's first record erases
/// the ones the image before it reads.
pub async fn settle(uart: Uart) {
    change(|_| {}, uart).await;
}

/// Reports a failure; the strap changes only once the record reads back.
pub async fn change(f: impl FnOnce(&mut Preferences), uart: Uart) {
    let _writer = WRITER.lock().await;
    let mut value = preferences();
    f(&mut value);
    crate::rtc::note_radio(value.radio);
    let Some(mut write) = STORE.lock(|s| s.borrow_mut().as_mut().and_then(|s| s.begin(value))) else { return };
    let mut flash = SETTINGS;
    let mut longest_us = 0;
    loop {
        let started = embassy_time::Instant::now();
        let step = STORE.lock(|s| {
            let mut s = s.borrow_mut();
            s.as_mut().map_or(Ok(true), |s| write.step(s, &mut flash))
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
            Err(e) => return failure(uart, "[settings]", e),
        }
    }
}

pub fn failure(uart: Uart, what: &str, e: Error<crate::bank2::Fault>) {
    uart.write_str(what);
    uart.write_str(" not saved: ");
    match e {
        Error::Flash(f) => crate::flash::write_fault(uart, "storage", f),
        Error::Verify => uart.write_str("did not read back"),
    }
    uart.write_line("");
}

/// How the watch is worn now, set only through [`wear`] and at mount.
static WEAR: AtomicU8 = AtomicU8::new(WearOrientation::LeftWrist.to_u8());
/// Something here is not saved yet.
static UNSAVED: Signal<ThreadModeRawMutex, ()> = Signal::new();
static TABLE: AtomicU32 = AtomicU32::new(0);

/// The GATT table every bond was last told of.
#[must_use]
pub fn table() -> u32 {
    TABLE.load(Ordering::Relaxed)
}

/// Every bond has been told of `t`; [`saves`] stores it.
pub fn told(t: u32) {
    TABLE.store(t, Ordering::Relaxed);
    UNSAVED.signal(());
}

#[must_use]
pub fn worn() -> WearOrientation {
    WearOrientation::from_u8(WEAR.load(Ordering::Relaxed))
}

fn apply(w: WearOrientation) {
    WEAR.store(w.to_u8(), Ordering::Relaxed);
    crate::wake_display();
}

/// Wears the watch `w` at once; [`saves`] stores it as it stands when it writes, so the
/// last change is the one kept.
pub fn wear(w: WearOrientation) {
    apply(w);
    UNSAVED.signal(());
}

static RAISE: AtomicBool = AtomicBool::new(false);

/// Whether a raise of the wrist lights the face.
#[must_use]
pub fn raise_wanted() -> bool {
    RAISE.load(Ordering::Relaxed)
}

/// Saved as [`wear`] is.
pub fn want_raise(on: bool) {
    RAISE.store(on, Ordering::Relaxed);
    UNSAVED.signal(());
}

/// The settings now, set only through [`tune`] and at mount.
static TUNING: BlockingMutex<ThreadModeRawMutex, Cell<Tuning>> = BlockingMutex::new(Cell::new(Tuning::SUPPLIED));

#[must_use]
pub fn tuning() -> Tuning {
    TUNING.lock(|t| t.get())
}

fn hold(t: Tuning) {
    TUNING.lock(|c| c.set(t));
    crate::nav(|n| n.tuned(t, crate::gnss::available()));
    crate::wake_display();
}

/// Changes a setting at once, saved as [`wear`] is.
pub fn tune(change: Change) {
    let mut t = tuning();
    t.apply(change);
    hold(t);
    crate::gnss::wake();
    UNSAVED.signal(());
}

#[embassy_executor::task]
pub async fn saves() -> ! {
    let uart = Uart::best_effort();
    loop {
        UNSAVED.wait().await;
        change(|_| {}, uart).await;
    }
}
