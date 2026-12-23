//! The flight recorder: every packet to and from the BlueNRG-2 and every other input the core is
//! given, kept in a RAM ring that `ble dump` reads back as `[trace]` lines the host replays; with
//! `ble-trace`, each also goes to the USB host as it happens.

use core::cell::{Cell, RefCell};
use core::fmt::Write;
#[cfg(feature = "ble-trace")]
use core::sync::atomic::Ordering;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_time::Instant;
use wrist_bluenrg2::shadow::record::{self, Dump, Record, Ring};
#[cfg(feature = "ble-trace")]
use wrist_bluenrg2::shadow::record::MirrorDropped;

use crate::uart::Uart;

/// The ring's size in bytes.
const RING: usize = 32 * 1024;

static RECORDS: Mutex<CriticalSectionRawMutex, RefCell<Ring<RING>>> = Mutex::new(RefCell::new(Ring::NEW));

/// When the next command the driver writes was given to the shadow, for its record to carry.
static COMMAND_AT: Mutex<CriticalSectionRawMutex, Cell<Option<wrist_ble::Instant>>> = Mutex::new(Cell::new(None));

/// A command given to the shadow at `at`, for its record to carry when the driver writes it.
pub(super) fn command_at(at: wrist_ble::Instant) {
    COMMAND_AT.lock(|c| c.set(Some(at)));
}

/// A command the driver wrote, at the time it was given to the shadow, or now if it was not.
pub(super) fn written(p: &[u8]) {
    let at = COMMAND_AT.lock(|c| c.take()).unwrap_or_else(|| wrist_ble::Instant(Instant::now().as_millis()));
    push(at, record::COMMAND, p);
}

/// The driver's snapshot at `at`, as [`wrist_bluenrg2::shadow::trace`] carries it; empty when it
/// failed.
pub(super) fn snapshot(at: wrist_ble::Instant, s: Option<&wrist_ble::Snapshot>) {
    let mut bytes = [0; wrist_bluenrg2::shadow::trace::SNAPSHOT_MAX];
    let len = s.map_or(0, |s| wrist_bluenrg2::shadow::trace::encode(s, &mut bytes));
    push(at, record::SNAPSHOT, &bytes[..len]);
}

/// One record of `kind` ([`record::RECORDS`]) at `at`, the time its input is given to the shadow,
/// but never before the latest record, since the replay reads a time going back as a reset.
pub(super) fn push(at: wrist_ble::Instant, kind: u8, p: &[u8]) {
    mirror(RECORDS.lock(|r| {
        let mut r = r.borrow_mut();
        let ms = at.0.max(r.latest());
        r.push(ms, kind, p)
    }));
}

/// The record as the ring kept it, or would have but for a dump, to the USB host as it happens.
#[cfg(feature = "ble-trace")]
fn mirror(record: Option<Record>) {
    let Some(record) = record else { return };
    // USB only: mirrored over the air, each line would make the packets that trace the next.
    let dropped = DROPPED.load(Ordering::Relaxed);
    if dropped > 0 {
        let mut line = Line::new();
        let _ = MirrorDropped(dropped).write(&mut line);
        line.push(b"\r\n");
        if !crate::console::usb_only(line.bytes()) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            return;
        }
        DROPPED.fetch_sub(dropped, Ordering::Relaxed);
    }
    let mut line = Line::new();
    let _ = record.write(&mut line);
    line.push(b"\r\n");
    if !crate::console::usb_only(line.bytes()) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(not(feature = "ble-trace"))]
fn mirror(_: Option<Record>) {}

/// Trace lines the USB host has not had since it was last told how many.
#[cfg(feature = "ble-trace")]
static DROPPED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// `ble dump [since <n>]`: the records from position `n`, held while they go out so that
/// the dump's own notifications cannot push them out.
pub async fn dump(args: &[u8], uart: Uart) {
    let Some(since) = wrist_logic::console::since(args) else {
        return uart.write_line("[ble] usage: ble dump [since <n>]");
    };
    let mut dump = RECORDS.lock(|r| {
        let mut r = r.borrow_mut();
        r.hold();
        Dump::new(&r, since)
    });
    let mut dropped = 0;
    while let Some(r) = RECORDS.lock(|r| dump.next(&r.borrow())) {
        dropped += write_record(uart, &r).await;
    }
    let ms = Instant::now().as_millis();
    let end = RECORDS.lock(|r| dump.end(&mut r.borrow_mut(), ms, dropped));
    let mut line = Line::new();
    let _ = end.write(&mut line);
    line.push(b"\r\n");
    crate::journal::replay(uart, line.len, || uart.write_bytes(line.bytes())).await;
}

/// One record's line; how many lines the mirror dropped meanwhile.
async fn write_record(uart: Uart, r: &Record) -> u32 {
    // The USB pipe drops what does not fit, and a dump outruns it.
    crate::console::make_room().await;
    let mut line = Line::new();
    let _ = r.write(&mut line);
    line.push(b"\r\n");
    let dropped = crate::journal::replay(uart, line.len, || uart.write_bytes(line.bytes())).await;
    uart.pace().await;
    dropped
}

struct Line {
    buf: [u8; record::LINE_MAX],
    len: usize,
}

impl Line {
    fn new() -> Self {
        Self { buf: [0; record::LINE_MAX], len: 0 }
    }

    fn push(&mut self, bytes: &[u8]) {
        let n = bytes.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
    }

    fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.push(s.as_bytes());
        Ok(())
    }
}
