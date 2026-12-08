//! How often a live reading, such as a strap's heart rate, is redrawn: battery first. On a cable,
//! every second. On battery the face takes the newest reading with its redraw each minute, and
//! every second only while the wearer is looking: for [`LOOK_MS`] after a press, in a workout,
//! and on the sensor page, which is opened to be read.

use crate::pages::{Page, GLANCE_MS};

/// How long after the wearer looks at the watch a live reading is redrawn every second.
pub const LOOK_MS: u64 = GLANCE_MS;

/// How often a changed reading redraws the page it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cadence {
    /// Each new reading, about once a second for a strap.
    EverySecond,
    /// Only with the page's own redraw, each minute on the face.
    WithTheMinute,
}

/// The console's choice (`page hr`), as `ble profile` chooses the radio's timing: the power
/// source's policy, or one source's whatever the watch is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    #[default]
    Auto,
    /// Every second.
    Cable,
    /// With the minute unless the wearer is looking, as on battery.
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
    /// When the wearer last looked at the watch: a press, or a raise of the wrist once the IMU
    /// gives one.
    pub looked_at_ms: Option<u64>,
}

impl Now {
    /// The policy's cadence.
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
