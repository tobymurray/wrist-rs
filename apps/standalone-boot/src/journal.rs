//! The console's output kept in RAM for a central that was away (`log since <n>`).

use core::cell::RefCell;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_time::Instant;
use wrist_logic::console::{since, Log, Replay};

use crate::uart::Uart;

const SIZE: usize = 32 * 1024;

static LOG: Mutex<CriticalSectionRawMutex, RefCell<Log<SIZE>>> = Mutex::new(RefCell::new(Log::new()));

/// The time driver runs: lines before it are stamped 0.
static CLOCK: AtomicBool = AtomicBool::new(false);

pub fn clock_started() {
    CLOCK.store(true, Ordering::Relaxed);
}

pub fn record(bytes: &[u8]) {
    let now = if CLOCK.load(Ordering::Relaxed) { Instant::now().as_millis() } else { 0 };
    LOG.lock(|l| {
        if let Ok(mut l) = l.try_borrow_mut() {
            l.record(now, bytes);
        }
    });
}

/// `log [since <n>]`: the [`Replay`] from `n`, at the pace its readers take it.
pub async fn command(args: &[u8], uart: Uart) {
    let Some(asked) = since(args) else {
        return uart.write_line("[log] usage: log [since <n>]");
    };
    let mut log = LOG.lock(|l| Replay::new(&l.borrow(), asked));
    let mut dropped = replay(uart, HEADER, || write_line(uart, log.head())).await;
    let mut piece = [0u8; 256];
    while let Some(p) = LOG.lock(|l| log.next(&l.borrow(), &mut piece)) {
        // The USB pipe drops what does not fit, and a replay outruns it; never inside a line.
        if p.starts_line {
            crate::console::make_room().await;
        }
        // The rest of a line goes at once, so that no other output lands inside it.
        dropped += replay(uart, if p.starts_line { p.len } else { 0 }, || uart.write_bytes(&piece[..p.len])).await;
        if p.ends_line {
            uart.pace().await;
        }
    }
    let now = Instant::now().as_millis();
    replay(uart, HEADER, || write_line(uart, log.tail(now, dropped))).await;
}

fn write_line(uart: Uart, text: impl core::fmt::Display) {
    let mut l = uart.lines();
    let _ = write!(l, "{text}");
    l.write_line("");
}

/// Room asked of the mirror for the replay's own lines.
const HEADER: usize = 128;

/// Writes part of the replay once the mirror has room for `len` bytes, or at once for 0; how many
/// lines it dropped.
#[cfg_attr(not(feature = "ble"), allow(clippy::unused_async))]
pub(crate) async fn replay(uart: Uart, len: usize, write: impl FnOnce()) -> u32 {
    #[cfg(feature = "ble")]
    if len > 0 {
        crate::ble::room(len).await;
    }
    #[cfg(not(feature = "ble"))]
    let _ = len;
    let before = mirror_dropped();
    uart.replay(write);
    mirror_dropped().wrapping_sub(before)
}

fn mirror_dropped() -> u32 {
    #[cfg(feature = "ble")]
    {
        crate::ble::lines_dropped()
    }
    #[cfg(not(feature = "ble"))]
    {
        0
    }
}
