//! How often a live reading, such as a strap's heart rate, is redrawn: battery first.

use crate::pages::{Page, GLANCE_MS};

/// How long after the wearer looks at the watch a live reading is redrawn every second.
pub const LOOK_MS: u64 = GLANCE_MS;

/// How often a changed reading redraws the page it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cadence {
    /// Each new reading.
    EverySecond,
    /// Only with the page's own redraw.
    WithTheMinute,
}

/// The console's choice (`page hr`): the power source's policy, or one source's whatever the
/// watch is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    #[default]
    Auto,
    Cable,
    Battery,
}

impl Choice {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Cable, Self::Battery];

    /// As the console takes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cable => "cable",
            Self::Battery => "battery",
        }
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == word)
    }

    /// A byte for an atomic, read back by [`Choice::from_code`].
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// [`Choice::Auto`] for a byte no choice gives.
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Cable,
            2 => Self::Battery,
            _ => Self::Auto,
        }
    }

    /// The cadence for `now`, its power source replaced by the one chosen.
    #[must_use]
    pub const fn cadence(self, now: &Now) -> Cadence {
        let on_battery = match self {
            Self::Auto => now.on_battery,
            Self::Cable => false,
            Self::Battery => true,
        };
        Now { on_battery, ..*now }.cadence()
    }
}

/// What the cadence depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    pub ms: u64,
    /// The page up.
    pub page: Page,
    pub on_battery: bool,
    pub workout: bool,
    /// When the wearer last looked at the watch.
    pub looked_at_ms: Option<u64>,
}

impl Now {
    #[must_use]
    pub const fn cadence(&self) -> Cadence {
        let looking = match self.looked_at_ms {
            Some(at) => self.ms < at.saturating_add(LOOK_MS),
            None => false,
        };
        if !self.on_battery || self.workout || looking || matches!(self.page, Page::Sensor) {
            Cadence::EverySecond
        } else {
            Cadence::WithTheMinute
        }
    }
}
