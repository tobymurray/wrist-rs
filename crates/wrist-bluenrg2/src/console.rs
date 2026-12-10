//! The chip's values as the watch's console words them.

use bluenrg2::{AddrKind, Address, BdAddr, BootReason, PairingReason, PairingStatus};
use core::fmt;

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

/// A failed pairing's status and reason as `status 02 FAILED, reason 0B SMP_SC_DHKEY_CHECK_FAILED`,
/// each code with ST's name for it when it has one (`bluenrg1_events.h`); a reason the chip left
/// out is `none`.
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
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut text = AddressText { buf: [0; 26], len: 17 };
    for (i, b) in a.addr.into_inner().iter().rev().enumerate() {
        text.buf[3 * i] = HEX[usize::from(b >> 4)];
        text.buf[3 * i + 1] = HEX[usize::from(b & 0xF)];
        text.buf[3 * i + 2] = b':';
    }
    if a.kind.as_raw() & 0x01 != 0 {
        text.buf[17..].copy_from_slice(b" (random)");
        text.len = 26;
    } else if could_be_static(a.addr) {
        text.buf[17..].copy_from_slice(b" (public)");
        text.len = 26;
    }
    text
}

/// What [`address`] writes, made without the formatting machinery, which costs the watch.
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

impl fmt::Display for AddressText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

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
