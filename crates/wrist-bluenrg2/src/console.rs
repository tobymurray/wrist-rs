//! The chip's values as the watch's console words them.

use bluenrg2::{AddrKind, Address, BdAddr, BootReason, LeAdvEventKind, PairingReason, PairingStatus};
use core::fmt::{self, Write as _};

use wrist_ble::{Interval, Millis, ScanDuty};

use crate::bonds::Dropped;
use crate::driver::{Unanswered, REPLY_WITHIN_US};
use crate::interval_ns;

/// What a boot reason says of the chip's last start, in a few words.
#[must_use]
pub const fn boot_reason(reason: BootReason) -> &'static str {
    match reason {
        BootReason::STARTED => "the stack started",
        BootReason::UPDATER_BY_COMMAND => "the updater, by command",
        BootReason::UPDATER_BAD_FLAG => "the updater, the stack not marked valid",
        BootReason::UPDATER_BY_PIN => "the updater, by the IRQ pin",
        BootReason::WATCHDOG => "a watchdog reset",
        BootReason::LOCKUP => "a lockup reset",
        BootReason::BROWNOUT => "a brownout reset",
        BootReason::CRASH => "a crash reset",
        BootReason::ECC_ERROR => "an ECC error reset",
        _ => "a reason unknown",
    }
}

/// A failed pairing as `status 02 FAILED, reason 0B SMP_SC_DHKEY_CHECK_FAILED`, a code without a
/// name bare and a missing reason `none`.
#[must_use]
pub const fn pairing_failed(status: PairingStatus, reason: Option<PairingReason>) -> PairingFailed {
    PairingFailed { status, reason }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairingFailed {
    status: PairingStatus,
    reason: Option<PairingReason>,
}

impl fmt::Display for PairingFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "status ")?;
        named(f, self.status.into_inner(), self.status.name())?;
        write!(f, ", reason ")?;
        match self.reason {
            Some(r) => named(f, r.into_inner(), r.name()),
            None => write!(f, "none"),
        }
    }
}

fn named(f: &mut fmt::Formatter<'_>, code: u8, name: Option<&str>) -> fmt::Result {
    write!(f, "{code:02X}")?;
    name.map_or(Ok(()), |n| write!(f, " {n}"))
}

/// `0A:1B:2C:3D:4E:5F`, then ` (random)` for a random address, resolved or not, or
/// ` (public)` for a public one that could be static random, as [`parse_address`] reads it back.
#[must_use]
pub fn address(a: Address) -> AddressText {
    let mut text = AddressText { buf: [0; 26], len: 0 };
    let kind = if a.kind.as_raw() & 0x01 != 0 {
        " (random)"
    } else if could_be_static(a.addr) {
        " (public)"
    } else {
        ""
    };
    // 26 bytes hold the longest; a write past them is impossible.
    let _ = write!(text, "{a}{kind}");
    text
}

/// What [`address`] writes, kept as text for a label.
#[derive(Clone, Copy)]
pub struct AddressText {
    buf: [u8; 26],
    len: usize,
}

impl AddressText {
    #[must_use]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("?")
    }
}

impl fmt::Write for AddressText {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let to = self.buf.get_mut(self.len..self.len + s.len()).ok_or(fmt::Error)?;
        to.copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

impl fmt::Display for AddressText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A bond the chip dropped, and why, as a line without its end.
#[must_use]
pub const fn dropped(bond: Dropped) -> DroppedText {
    DroppedText(bond)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DroppedText(Dropped);

impl fmt::Display for DroppedText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Dropped::Replaced { bond, by } => write!(f, "the bond of {} was replaced by that of {}, the same address with the other type", address(bond), address(by)),
            Dropped::ForRoom(bond) => write!(f, "the chip dropped the bond of {}, its store full; pair it again", address(bond)),
        }
    }
}

/// A connection interval in 1.25 ms units as milliseconds, `48.75 ms`.
#[must_use]
pub const fn interval(units: Interval) -> IntervalText {
    IntervalText(units)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntervalText(Interval);

impl fmt::Display for IntervalText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hundredths = interval_ns(self.0) / 10_000;
        write!(f, "{}.{:02} ms", hundredths / 100, hundredths % 100)
    }
}

/// Why a command went unanswered, in a few words.
#[must_use]
pub const fn unanswered(why: Unanswered) -> &'static str {
    match why {
        Unanswered::TooLong => "not sent: parameters past 255 bytes",
        Unanswered::NotTaken => "the chip did not take the command",
        Unanswered::NoReply => "no reply within 1 s",
        Unanswered::Restarted => "not sent: the chip restarted",
    }
}

// `unanswered` names the driver's reply window.
const _: () = assert!(REPLY_WITHIN_US == 1_000_000);

/// Why `hr` refused an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrapAddress {
    Unreadable,
    /// Bare, with a static random address's top two bits, which a public address can have too.
    EitherType,
}

/// A peer's address for `hr`, as [`parse_address`] reads it or with ` (public)` after it.
///
/// # Errors
///
/// [`StrapAddress::EitherType`] for a bare address that could be static random, whose type must
/// then be said; [`StrapAddress::Unreadable`] for anything else not an address.
pub fn parse_strap(text: &str) -> Result<Address, StrapAddress> {
    if let Some(rest) = text.trim().strip_suffix("(public)") {
        return parse_address(rest).filter(|a| a.kind == AddrKind::PUBLIC).ok_or(StrapAddress::Unreadable);
    }
    let a = parse_address(text).ok_or(StrapAddress::Unreadable)?;
    let bare_static = a.kind == AddrKind::PUBLIC && could_be_static(a.addr);
    if bare_static {
        Err(StrapAddress::EitherType)
    } else {
        Ok(a)
    }
}

/// A static random address's top two bits, which a public address can have too.
fn could_be_static(addr: BdAddr) -> bool {
    addr.into_inner()[5] & 0xC0 == 0xC0
}

/// An address as [`address`] writes it, read back: colons or dashes, either case, and a public one
/// with ` (public)` after it or none.
#[must_use]
pub fn parse_address(text: &str) -> Option<Address> {
    let text = text.trim();
    let (text, kind) = match (text.strip_suffix("(random)"), text.strip_suffix("(public)")) {
        (Some(rest), _) => (rest.trim_end(), AddrKind::RANDOM),
        (_, Some(rest)) => (rest.trim_end(), AddrKind::PUBLIC),
        _ => (text, AddrKind::PUBLIC),
    };
    let mut bytes = [0u8; 6];
    let mut parts = text.split([':', '-']);
    for i in (0..6).rev() {
        let part = parts.next()?;
        if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        bytes[i] = u8::from_str_radix(part, 16).ok()?;
    }
    parts.next().is_none().then_some(Address { kind, addr: BdAddr::new(bytes) })
}

/// How long `ble scan` runs when not told, in seconds.
pub const SCAN_DEFAULT_S: u8 = 10;
/// The longest `ble scan`, in whole seconds: the chip ends a general discovery itself.
#[allow(clippy::cast_possible_truncation, reason = "a discovery lasts seconds")]
pub const SCAN_MAX_S: u8 = match crate::CAPABILITIES.discovery_max {
    Some(Millis(ms)) => (ms / 1_000) as u8,
    None => u8::MAX,
};

/// What `ble scan` takes, as [`parse_scan`] reads it.
///
/// # Errors
///
/// When `w` does.
pub fn write_scan_usage(w: &mut impl fmt::Write) -> fmt::Result {
    write!(w, "ble scan [seconds, 1 to {SCAN_MAX_S} [interval ms window ms]]")
}

/// The words after `ble scan`: its seconds and scan duty; `None` if mistyped.
#[must_use]
pub fn parse_scan(text: &str) -> Option<(u8, Option<ScanDuty>)> {
    let mut words = text.split_whitespace();
    let seconds = words.next().map(str::parse::<u8>);
    let ms = |w: Option<&str>| w.and_then(|w| w.parse::<u32>().ok());
    let slots = |ms: u32| u16::try_from(u64::from(ms) * 1_000 / 625).ok();
    let duty = match (ms(words.next()), ms(words.next())) {
        (None, None) => None,
        (Some(i), Some(w)) => Some(ScanDuty::new(slots(i)?, slots(w)?)?),
        _ => return None,
    };
    if words.next().is_some() {
        return None;
    }
    match seconds {
        None => Some((SCAN_DEFAULT_S, None)),
        Some(Ok(s)) if (1..=SCAN_MAX_S).contains(&s) => Some((s, duty)),
        _ => None,
    }
}

/// Lines one scan prints.
pub const SCAN_LINES: usize = 48;

/// The advertisers one scan has printed, one line for each address and kind of report.
#[derive(Debug)]
pub struct Seen {
    keys: [Option<(Address, bool)>; SCAN_LINES],
    printed: usize,
}

impl Default for Seen {
    fn default() -> Self {
        Self { keys: [None; SCAN_LINES], printed: 0 }
    }
}

impl Seen {
    /// Whether a report from `address` gets a line: the first of its kind from it, with a line
    /// left to print.
    pub fn first(&mut self, address: Address, kind: LeAdvEventKind) -> bool {
        let key = Some((address, matches!(kind, LeAdvEventKind::ScanRsp)));
        if self.keys.contains(&key) {
            return false;
        }
        let Some(slot) = self.keys.get_mut(self.printed) else { return false };
        *slot = key;
        self.printed += 1;
        true
    }

    #[must_use]
    pub fn printed(&self) -> usize {
        self.printed
    }
}
