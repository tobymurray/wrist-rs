//! Whether a central with no bond may connect and pair: answered here and nowhere else.

use crate::{Admits, Instant, Millis};

/// How long pairing stays open once the wearer opens it: long enough to find the watch in a
/// phone's settings and compare the digits, short enough that a watch left open locks itself
/// before it is forgotten.
pub const PAIRING_WINDOW: Millis = Millis::secs(180);

/// At rest only bonded centrals are taken. The wearer opens pairing for [`PAIRING_WINDOW`], a
/// phone's new pairing closes it, and a chip that keeps no bond is open, or the first
/// central could never pair: the wearer has nothing to open on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Pairing {
    bonds: Bonds,
    until: Option<Instant>,
}

/// The bonds the chip keeps, as far as the driver has read them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Bonds {
    /// None read yet, taken to be none.
    Unread,
    /// A read failed and none has succeeded: the chip may keep a bond, so the watch takes no
    /// central unless the wearer opens pairing, and makes no whitelist, which the chip refuses
    /// without a bond.
    Unreadable,
    Kept(u8),
    /// As a read gave them before the chip started again or a later read failed: they stand
    /// until a read succeeds.
    Stale(u8),
}

impl Pairing {
    pub const UNREAD: Self = Self { bonds: Bonds::Unread, until: None };

    /// Whether there is no bond to keep strangers from: then the watch is open without a window.
    fn bondless(&self) -> bool {
        matches!(self.bonds, Bonds::Unread | Bonds::Kept(0) | Bonds::Stale(0))
    }

    #[must_use]
    pub fn open(&self, now: Instant) -> bool {
        self.bondless() || self.until(now).is_some()
    }

    /// When the wearer's window ends, while it is open and a bond may make it matter.
    #[must_use]
    pub fn until(&self, now: Instant) -> Option<Instant> {
        self.until.filter(|&t| now < t && !self.bondless())
    }

    /// Whose connection advertising takes at `now`: `None` while closed with the bonds unreadable,
    /// when no advertising takes a connection.
    #[must_use]
    pub fn admits(&self, now: Instant) -> Option<Admits> {
        match self.bonds {
            _ if self.open(now) => Some(Admits::Anyone),
            Bonds::Unreadable => None,
            Bonds::Unread | Bonds::Kept(_) | Bonds::Stale(_) => Some(Admits::Bonded),
        }
    }

    /// The bonds a read last found, if one has.
    #[must_use]
    pub(crate) fn kept(&self) -> Option<u8> {
        match self.bonds {
            Bonds::Kept(n) | Bonds::Stale(n) => Some(n),
            Bonds::Unread | Bonds::Unreadable => None,
        }
    }

    /// Whether a read of the bonds has succeeded since the chip started, and none failed after it.
    #[must_use]
    pub fn read(&self) -> bool {
        matches!(self.bonds, Bonds::Kept(_))
    }

    /// Whether the wearer's window is open for a new phone, whose pairing the chip refuses beside
    /// another's encrypted link (HARDWARE.md): with the bonds unreadable, it is for a bonded one.
    #[must_use]
    pub(crate) fn one_phone(&self, now: Instant) -> bool {
        self.until(now).is_some() && self.bonds != Bonds::Unreadable
    }

    /// When the wearer's window ends or ended, until it is closed.
    #[must_use]
    pub(crate) const fn ends(&self) -> Option<Instant> {
        self.until
    }

    /// The window as a record of it left it, to end at `until`, whatever the bonds.
    #[must_use]
    pub(crate) fn resumed(self, until: Option<Instant>) -> Self {
        Self { until, ..self }
    }

    /// A window opened with the bonds unread is kept, for a read that finds one or fails.
    #[must_use]
    pub(crate) fn opened(self, now: Instant) -> Self {
        let until = if self.bondless() && self.bonds != Bonds::Unread { self.until } else { Some(now + PAIRING_WINDOW) };
        Self { until, ..self }
    }

    #[must_use]
    pub(crate) fn closed(self) -> Self {
        Self { until: None, ..self }
    }

    /// The chip keeps `bonds`.
    #[must_use]
    pub(crate) fn with_bonds(self, bonds: u8) -> Self {
        Self { bonds: Bonds::Kept(bonds), ..self }
    }

    /// A read of the bonds failed; one that succeeded before still stands.
    #[must_use]
    pub(crate) fn unreadable(self) -> Self {
        let bonds = match self.bonds {
            Bonds::Kept(n) | Bonds::Stale(n) => Bonds::Stale(n),
            Bonds::Unread | Bonds::Unreadable => Bonds::Unreadable,
        };
        Self { bonds, ..self }
    }

    /// The chip started again: its bonds are read again, the count read before standing meanwhile.
    #[must_use]
    pub(crate) fn restarted(self) -> Self {
        let bonds = match self.bonds {
            Bonds::Kept(n) => Bonds::Stale(n),
            b => b,
        };
        Self { bonds, ..self }
    }
}
