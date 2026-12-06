//! `ble scan`: a scan the core runs as its goal, each advertiser heard listed.

use bluenrg2::{gap_proc, Address, BleStatus, LeAdvEventKind, Uuid};
use wrist_ble::policy::goals::{Goals, ScanGoal};
use wrist_ble::policy::plan::Verdict;
use wrist_ble::{Millis, ScanParams, Slots};
use wrist_bluenrg2::wake::ble::{scan, Scan};

use super::{now_ms, trace, write_address, Link, Request};
use crate::uart::Uart;

const SCAN_DEFAULT_S: u8 = 10;
/// The chip ends a general discovery itself soon after (HARDWARE.md).
const SCAN_MAX_S: u8 = 10;

/// Lines one scan prints; past this, advertisers are only counted.
const SCAN_LINES: u32 = 48;
/// Advertisers one scan tells apart; past this, repeats may print again.
const SCAN_SEEN: usize = 32;

pub(super) const USAGE: &str = "[ble] usage: ble scan [seconds, 1 to 10 [interval ms window ms]]";

/// The words after `ble scan`; `None` if mistyped.
pub(super) fn parse(args: &[u8]) -> Option<Request> {
    let text = core::str::from_utf8(args).ok()?;
    let mut words = text.split_whitespace();
    let seconds = words.next().map(str::parse::<u8>);
    let ms = |w: Option<&str>| w.and_then(|w| w.parse::<u32>().ok());
    let duty = match (ms(words.next()), ms(words.next())) {
        (None, None) => None,
        // Core Specification: 2.5 ms to 10.24 s, the window no longer than the interval.
        (Some(i), Some(w)) if (3..=10_240).contains(&i) && (3..=i).contains(&w) => Some(Scan {
            interval: u16::try_from(i * 8 / 5).unwrap_or(16),
            window: u16::try_from(w * 8 / 5).unwrap_or(16),
        }),
        _ => return None,
    };
    if words.next().is_some() {
        return None;
    }
    match seconds {
        None => Some(Request::Scan(SCAN_DEFAULT_S, None)),
        Some(Ok(s)) if (1..=SCAN_MAX_S).contains(&s) => Some(Request::Scan(s, duty)),
        _ => None,
    }
}

fn write_uuid(uart: Uart, u: Uuid) {
    match u {
        Uuid::U16(v) => {
            uart.write_hex8((v >> 8) as u8);
            uart.write_hex8((v & 0xFF) as u8);
        }
        Uuid::U128(b) => {
            for (i, byte) in b.iter().rev().enumerate() {
                if matches!(i, 4 | 6 | 8 | 10) {
                    uart.write_str("-");
                }
                uart.write_hex8(*byte);
            }
        }
    }
}

/// 0.625 ms units, exactly.
fn write_ms(uart: Uart, units: u16) {
    let us = u32::from(units) * 625;
    uart.write_u32(us / 1000);
    let (mut rest, mut digit) = (us % 1000, 100);
    if rest != 0 {
        uart.write_str(".");
    }
    while rest != 0 {
        uart.write_u32(rest / digit);
        rest %= digit;
        digit /= 10;
    }
    uart.write_str(" ms");
}

/// Printable ASCII as is, anything else as `?`.
fn write_name(uart: Uart, name: &[u8]) {
    uart.write_str("\"");
    for &b in name.iter().take(29) {
        uart.write_byte(if (0x20..0x7F).contains(&b) && b != b'"' { b } else { b'?' });
    }
    uart.write_str("\"");
}

#[derive(Default)]
pub(super) struct Scanner {
    /// The chip took the central role at GAP init.
    available: bool,
    /// A scan runs: lines printed and reports heard.
    scan: Option<(u32, u32)>,
    /// The scan wanted last started on the chip.
    began: bool,
    /// The picker asked for the scan wanted, and leaving it stops it.
    pub(super) for_picker: bool,
    /// The advertisers this scan has printed (address, a scan response), oldest replaced.
    seen: [Option<(Address, bool)>; SCAN_SEEN],
    seen_next: usize,
}

impl Scanner {
    /// The radio is up: whether the chip took the central role.
    pub(super) fn started(&mut self, available: bool) {
        *self = Self { available, ..Self::default() };
    }

    pub(super) fn central(&self) -> bool {
        self.available
    }

    /// LE Advertising Report while a scan runs: one line per advertiser, up to [`SCAN_LINES`].
    pub(super) fn advertising(&mut self, data: &[u8], uart: Uart) {
        let Some((printed, heard)) = self.scan.as_mut() else {
            return;
        };
        let picking = super::picker::is_open();
        for r in bluenrg2::reports(data) {
            *heard += 1;
            if picking {
                let heart_rate = bluenrg2::ad_uuid16s(r.data).any(|u| u == wrist_ble::profiles::heart_rate::SERVICE);
                super::picker::heard(r.address, r.rssi, bluenrg2::ad_name(r.data), heart_rate);
            }
            // One line per advertiser and kind.
            let key = (r.address, r.kind == LeAdvEventKind::ScanRsp);
            if *printed >= SCAN_LINES || self.seen.contains(&Some(key)) {
                continue;
            }
            self.seen[self.seen_next] = Some(key);
            self.seen_next = (self.seen_next + 1) % SCAN_SEEN;
            *printed += 1;
            uart.write_str("[ble] seen ");
            write_address(uart, r.address);
            uart.write_str(" ");
            if r.rssi < 0 {
                uart.write_str("-");
            }
            uart.write_u32(u32::from(r.rssi.unsigned_abs()));
            uart.write_str(" dBm");
            if r.kind == LeAdvEventKind::ScanRsp {
                uart.write_str(" (scan response)");
            }
            if let Some(name) = bluenrg2::ad_name(r.data) {
                uart.write_str(" ");
                write_name(uart, name);
            }
            for u in bluenrg2::ad_uuid16s(r.data) {
                uart.write_str(" ");
                write_uuid(uart, Uuid::U16(u));
            }
            for u in bluenrg2::ad_uuid128s(r.data) {
                uart.write_str(" ");
                write_uuid(uart, Uuid::U128(*u));
            }
            uart.write_line("");
        }
    }

    /// The chip ended a procedure: a scan's failure said; the core, which hears it too, decides
    /// whether the scan is over.
    pub(super) fn gap_proc_complete(&self, code: u8, status: BleStatus, uart: Uart) {
        if code == gap_proc::GENERAL_DISCOVERY && self.scan.is_some() && status != BleStatus::SUCCESS {
            uart.write_str("[ble] the chip ended the scan, status ");
            uart.write_hex8(status.into_inner());
            uart.write_line("");
        }
    }
}

fn ended(scan: Option<(u32, u32)>, uart: Uart) {
    if let Some((printed, heard)) = scan {
        uart.write_str("[ble] scan done: ");
        uart.write_u32(heard);
        uart.write_str(" reports, ");
        uart.write_u32(printed);
        uart.write_line(" advertisers printed");
    }
}

impl Link<'_> {
    /// `ble scan`: for `seconds`, at `duty` or the power source's, as the core's goal.
    pub(super) fn scan_request(&mut self, seconds: u8, duty: Option<Scan>) {
        if !self.scanner.available {
            return self.uart.write_line("[ble] the central role is not available on this chip (see the start-up log)");
        }
        if self.scanner.scan.is_some() || self.shadow.goals().scan.is_some() {
            return self.uart.write_line("[ble] a scan is already running");
        }
        self.scanner.seen = [None; SCAN_SEEN];
        self.scanner.seen_next = 0;
        self.scanner.began = false;
        self.scanner.for_picker = false;
        let advertising = self.shadow.state().radio.advertising.map(|a| a.interval_min.as_u16());
        let d = duty.unwrap_or(scan(advertising));
        let duration = Millis(u32::from(seconds) * 1_000);
        self.set_scan(Some(ScanGoal { duration, interval: Slots::from_u16(d.interval), window: Slots::from_u16(d.window) }));
    }

    fn set_scan(&mut self, scan: Option<ScanGoal>) {
        let goals = Goals { scan, ..self.shadow.goals() };
        trace::goals(&goals);
        self.shadow.set_goals(now_ms(), goals);
    }

    /// The scan wanted is over, or will not run: it is wanted no more.
    pub(super) fn end_scan(&mut self) {
        if self.shadow.goals().scan.is_some() {
            self.set_scan(None);
        }
        // Paused by the plan, no stop will come to say it is done.
        if self.shadow.state().radio.scanning.is_none() {
            ended(self.scanner.scan.take(), self.uart);
        }
        self.scanner.for_picker = false;
        super::picker::ended(!self.scanner.began);
    }

    /// The picker left: the scan it asked for is not wanted.
    pub(super) fn picker_closed(&mut self) {
        if self.scanner.for_picker {
            self.end_scan();
        }
    }

    /// The core's scan, or its stop at the scan's time, as the chip answered it.
    pub(super) fn scan_issued(&mut self, p: Option<ScanParams>, status: Result<u8, &'static str>) {
        match (p, status) {
            (Some(p), Ok(0)) => {
                // Started again after a stop the plan made, it keeps its counts.
                self.scanner.scan.get_or_insert((0, 0));
                self.scanner.began = true;
                let (interval, window) = (p.interval.as_u16(), p.window.as_u16());
                self.uart.write_str("[ble] scanning for ");
                self.uart.write_u32(p.duration.0 / 1_000);
                self.uart.write_str(" s, listening ");
                self.uart.write_u32(u32::from(window) * 100 / u32::from(interval));
                self.uart.write_str("% of the time (");
                write_ms(self.uart, window);
                self.uart.write_str(" in every ");
                write_ms(self.uart, interval);
                self.uart.write_line(")");
            }
            (Some(_), Ok(status)) => {
                self.uart.write_str("[ble] scan refused, status ");
                self.uart.write_hex8(status);
                self.uart.write_line("");
                self.end_scan();
            }
            (Some(_), Err(why)) => {
                self.uart.write_str("[ble] scan: ");
                self.uart.write_line(why);
                self.end_scan();
            }
            (None, Ok(0)) if self.shadow.goals().scan.is_none() => ended(self.scanner.scan.take(), self.uart),
            // A stop the plan made: the core starts the scan again, or `scan_check` finds it over.
            (None, _) => {}
        }
    }

    /// A scan wanted that the plan cannot fit is given up, and one the core has seen end by any
    /// other way, a lost event or a chip restart, is over.
    pub(super) fn scan_check(&mut self) {
        if self.shadow.goals().scan.is_none() {
            // Over once the chip stops, however its stop went.
            if self.shadow.state().radio.scanning.is_none() {
                ended(self.scanner.scan.take(), self.uart);
            }
            return;
        }
        match self.shadow.target().scan {
            Verdict::Busy(_) if self.scanner.scan.is_none() => {
                self.uart.write_line("[ble] scan not started: the radio is busy");
                self.end_scan();
            }
            Verdict::NotWanted => {
                ended(self.scanner.scan.take(), self.uart);
                self.end_scan();
            }
            _ => {}
        }
    }
}
