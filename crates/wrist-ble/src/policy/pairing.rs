//! Whether a central with no bond may connect and pair: answered here and nowhere else.

use crate::{Admits, Instant, Millis};

/// How long pairing stays open once the wearer opens it: long enough to find the watch in a
/// phone's settings and compare the digits, short enough that a watch left open locks itself
/// before it is forgotten.
pub const PAIRING_WINDOW: Millis = Millis::secs(180);

/// At rest only bonded centrals are taken. The wearer opens pairing for [`PAIRING_WINDOW`], a
/// phone's pairing completing closes it, and a chip that keeps no bond is open, or the first
/// central could never pair: the wearer has nothing to open on it. Until the driver has read the
/// bonds there are taken to be none: the chip makes no whitelist without a bond, so only a chip
/// known to keep one is closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Pairing {
    /// The bonds the chip keeps, as the driver last read them.
    bonds: Option<u8>,
    until: Option<Instant>,
}

impl Pairing {
    pub const UNREAD: Self = Self { bonds: None, until: None };

    #[must_use]
    pub fn open(&self, now: Instant) -> bool {
        self.bonds.is_none_or(|n| n == 0) || self.until(now).is_some()
    }

    /// When the wearer's window ends, while it is open and a bond makes it matter.
    #[must_use]
    pub fn until(&self, now: Instant) -> Option<Instant> {
        self.until.filter(|&t| now < t && self.bonds.is_some_and(|n| n > 0))
    }

    /// Whose connection advertising takes at `now`.
    #[must_use]
    pub fn admits(&self, now: Instant) -> Admits {
        if self.open(now) { Admits::Anyone } else { Admits::Bonded }
    }

    #[must_use]
    pub(crate) fn opened(self, now: Instant) -> Self {
        let until = if self.bonds.is_some_and(|n| n > 0) { Some(now + PAIRING_WINDOW) } else { self.until };
        Self { until, ..self }
    }

    #[must_use]
    pub(crate) fn closed(self) -> Self {
        Self { until: None, ..self }
    }

    /// The chip keeps `bonds`.
    #[must_use]
    pub(crate) fn with_bonds(self, bonds: u8) -> Self {
        Self { bonds: Some(bonds), ..self }
    }
}
