//! Durable preferences; the backup domain remains the live clock/alarm/zone cache.
use core::cell::RefCell;

use embassy_sync::blocking_mutex::{raw::ThreadModeRawMutex, Mutex as BlockingMutex};
use embassy_sync::mutex::Mutex;
use wrist_settings::{Blocked, Error, Preferences, Recovery, Store};

use crate::{bank2::SETTINGS, rtc, uart::Uart};

static STORE: BlockingMutex<ThreadModeRawMutex, RefCell<Option<Store>>> =
    BlockingMutex::new(RefCell::new(None));
// Serialises complete transactions across yields; individual bank 2 operations use its owner.
static WRITER: Mutex<ThreadModeRawMutex, ()> = Mutex::new(());

/// Before the executor and all preference consumers. Reads only; migration is committed by init.
pub fn mount(uart: Uart) {
    crate::flash::invalidate_icache();
    let mut recovery = Recovery::new();
    let mut flash = SETTINGS;
    while !recovery.step(&mut flash) {}
    let damaged = recovery.damaged;
    let store = recovery.finish(rtc::legacy_preferences());
    uart.write_str("[settings] ");
    if let Some(s) = store.selected() {
        uart.write_str("record v");
        uart.write_u32(u32::from(s.version));
        uart.write_str(" page ");
        uart.write_u32(u32::from(s.page));
        uart.write_str(" slot ");
        uart.write_u32(u32::from(s.slot));
        uart.write_str(" sequence ");
        uart.write_hex32(u32::try_from(s.sequence >> 32).unwrap_or(0));
        uart.write_str(":");
        uart.write_hex32(u32::try_from(s.sequence & u64::from(u32::MAX)).unwrap_or(0));
    } else {
        uart.write_str("no committed record");
    }
    uart.write_str("; damaged slots ");
    uart.write_u32(u32::from(damaged));
    uart.write_line("");
    if let Some(b) = store.blocked() {
        failure(uart, Error::Blocked(b));
    }
    rtc::restore_preferences(store.value());
    STORE.lock(|s| s.replace(Some(store)));
}

/// First transaction imports legacy preferences (including an empty preference set).
#[embassy_executor::task]
pub async fn init() {
    let _ = change(|_| {}, Uart::best_effort()).await;
}

/// Acknowledges success only after readback. RAM/backup preferences follow the committed record.
/// All callers report a failure before changing their own live state.
pub async fn change(f: impl FnOnce(&mut Preferences), uart: Uart) -> Result<(), ()> {
    let _writer = WRITER.lock().await;
    let mut value = STORE.lock(|s| s.borrow().as_ref().map(Store::value)).ok_or(())?;
    f(&mut value);
    let write = STORE.lock(|s| s.borrow_mut().as_mut().ok_or(Error::Invalid)?.begin(value));
    let mut write = match write {
        Ok(Some(w)) => w,
        Ok(None) => return Ok(()),
        Err(e) => {
            failure(uart, e);
            return Err(());
        }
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
                rtc::restore_preferences(value);
                uart.write_str("[settings] saved v1; longest step ");
                uart.write_u32(u32::try_from(longest_us).unwrap_or(u32::MAX));
                uart.write_line(" us");
                return Ok(());
            }
            Ok(false) => embassy_futures::yield_now().await,
            Err(e) => {
                failure(uart, e);
                return Err(());
            }
        }
    }
}

fn failure(uart: Uart, e: Error<crate::bank2::Fault>) {
    uart.write_str("[settings] not saved: ");
    match e {
        Error::Blocked(Blocked::Unsupported(v)) => {
            uart.write_str("unsupported version ");
            uart.write_u32(u32::from(v));
            uart.write_str("; flash kept read-only");
        }
        Error::Blocked(_) => {
            uart.write_str("journal damaged or ambiguous; flash kept read-only until recovery");
        }
        Error::Invalid => uart.write_str("invalid preferences or store unavailable"),
        Error::Flash(f) => crate::flash::write_fault(uart, "storage", f),
        Error::Verify => uart.write_str("readback/ECC failure; reset to recover before retrying"),
    }
    uart.write_line("");
}

pub async fn zone(zone: Option<rtc::Zone>, uart: Uart) -> Result<(), ()> {
    change(|p| p.zone = zone, uart).await?;
    // An explicit command resets the live cursor even when the saved schedule is unchanged.
    match zone {
        Some(z) => rtc::set_zone(&z),
        None => rtc::clear_zone(),
    }
    Ok(())
}

pub async fn alarm(a: wrist_logic::time::alarm::Alarm, uart: Uart) -> Result<(), ()> {
    change(|p| p.alarm = Some(a.into()), uart).await?;
    // The clock/alarm task may have advanced while flash yielded. Settle only now,
    // so a spent flag captured before a ring cannot rearm that same window.
    let a = wrist_logic::time::alarm::Alarm { missed: false, ..a };
    let a = if a.on {
        rtc::now_civil()
            .map(wrist_logic::time::alarm::minute_of_day)
            .map_or(wrist_logic::time::alarm::Alarm { spent: false, ..a }, |m| a.settled(m))
    } else {
        a
    };
    rtc::set_alarm(a);
    Ok(())
}
