//! Whether the Bluetooth radio is on: the wearer's saved choice, or an update's need of it.

/// How an update reached the watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Cable,
    Air,
}

/// The radio's switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    Off,
    On,
    /// Off by choice, and on for an update that came over the air, which may have no other way to
    /// prove itself. Never saved.
    Lent,
}

impl Switch {
    /// At boot, from the saved choice and how the update not yet kept came, if there is one.
    #[must_use]
    pub const fn at_boot(saved: bool, unkept: Option<Way>) -> Self {
        match (saved, unkept) {
            (true, _) => Self::On,
            (false, Some(Way::Air)) => Self::Lent,
            (false, Some(Way::Cable) | None) => Self::Off,
        }
    }

    /// The wearer's or the console's choice, whatever the switch was.
    #[must_use]
    pub const fn chosen(on: bool) -> Self {
        if on { Self::On } else { Self::Off }
    }

    #[must_use]
    pub const fn on(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// Whether a lent radio is due back: the update is `kept`, and the radio not `in_use`, by a
    /// central linked, such as the one that proved it and has yet to read so, or by the wearer
    /// pairing one.
    #[must_use]
    pub const fn due_back(self, kept: bool, in_use: bool) -> bool {
        matches!(self, Self::Lent) && kept && !in_use
    }
}
