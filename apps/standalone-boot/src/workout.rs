//! The workout log, mounted at boot.

use core::cell::RefCell;

use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_time::Instant;
use wrist_workout::{DropUnarchived, Ending, Error, Log};

use crate::log_flash::{Fault, Pages};
use crate::uart::Uart;

/// Locked only around calls that never await.
static LOG: Mutex<ThreadModeRawMutex, RefCell<Option<Log<Pages>>>> = Mutex::new(RefCell::new(None));

/// Mounts the log, closing an activity a reset left open, and says what recovery found.
pub fn mount(uart: Uart) {
    let started = Instant::now();
    let mounted = Log::mount(Pages, DropUnarchived::Refuse);
    let took = started.elapsed().as_micros();
    uart.write_str("[12b] workout log ");
    match mounted {
        Err(e) => write_error(uart, "not mounted", e),
        Ok((log, recovery)) => {
            match recovery.last {
                None => uart.write_str("empty"),
                Some(s) => {
                    uart.write_str("newest activity ");
                    uart.write_u32(s.header.id);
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
            LOG.lock(|l| l.replace(Some(log)));
        }
    }
    uart.write_str(" (");
    uart.write_u32(u32::try_from(took).unwrap_or(u32::MAX));
    uart.write_line(" us)");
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
        Error::Full => uart.write_str("the activity fills the log"),
        Error::Unarchived => uart.write_str("activities not yet archived fill the log"),
        Error::NoSuchActivity => uart.write_str("no such activity"),
        Error::NotRecording => uart.write_str("not recording"),
        Error::Recording => uart.write_str("already recording"),
        Error::Paused => uart.write_str("paused"),
        Error::Running => uart.write_str("running"),
        Error::TimeWentBack => uart.write_str("a time before one recorded"),
        Error::Frame => uart.write_str("a frame of the wrong length"),
        Error::Unsupported => uart.write_str("more than a FIT file holds"),
    }
}
