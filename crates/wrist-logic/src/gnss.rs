//! What the receiver is doing while a workout records a route, as the wearer is told it.

use core::num::NonZeroU8;

use wrist_nmea::{Fix, Startup, Step, L1_ONLY};

/// How long the receiver may say nothing, after power-on or its last sentence, before it counts
/// as not answering.
pub const SILENT_MS: u64 = 5_000;

/// How long the wearer is told a fix holds with no newer position, longer than the log's
/// [`wrist_nmea::FIX_MAX_AGE_MS`] so that one missed sentence is not a lost fix.
pub const FIX_HOLDS_MS: u64 = 3_000;

const _: () = assert!(FIX_HOLDS_MS < SILENT_MS, "a held fix is lost before the receiver is silent");

/// The receiver's state, with the figure the wearer sees beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Powered, and nothing heard yet.
    Starting,
    /// Heard, and no fix since power-on: the seconds since power-on.
    Searching { s: u32 },
    /// A fix that holds, and the satellites it used if the receiver said.
    Fixed { sats: Option<NonZeroU8> },
    /// A fix since power-on and none now: the seconds since its last position.
    Lost { s: u32 },
    /// Nothing heard for [`SILENT_MS`].
    Silent,
}

/// What the receiver has done since it was powered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heard {
    /// When it was powered on, in milliseconds since boot.
    pub on_since_ms: u64,
    /// When its last sentence came, good or bad.
    pub last_heard_ms: Option<u64>,
    pub fix: Fix,
}

impl Heard {
    /// The state at `now_ms`.
    #[must_use]
    pub fn state(&self, now_ms: u64) -> State {
        let since = |ms: u64| u32::try_from(now_ms.saturating_sub(ms) / 1000).unwrap_or(u32::MAX);
        if now_ms >= self.silent_from() {
            State::Silent
        } else if self.last_heard_ms.is_none() {
            State::Starting
        } else if self.fix_holds_until().is_some_and(|until| now_ms < until) {
            State::Fixed { sats: NonZeroU8::new(self.fix.sats) }
        } else if let Some(at) = self.fix.fixed_at() {
            State::Lost { s: since(at) }
        } else {
            State::Searching { s: since(self.on_since_ms) }
        }
    }

    /// When the state at `now_ms` changes unless something is heard first.
    #[must_use]
    pub fn next_change(&self, now_ms: u64) -> Option<u64> {
        match self.state(now_ms) {
            State::Silent => None,
            State::Fixed { .. } => self.fix_holds_until(),
            State::Starting | State::Searching { .. } | State::Lost { .. } => Some(self.silent_from()),
        }
    }

    fn silent_from(&self) -> u64 {
        self.last_heard_ms.unwrap_or(self.on_since_ms).saturating_add(SILENT_MS)
    }

    fn fix_holds_until(&self) -> Option<u64> {
        self.fix.last_at().map(|at| at.saturating_add(FIX_HOLDS_MS))
    }
}

/// The signals the receiver tracks, chosen by the wearer and taken at its next power-on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Band {
    /// L1 and L5.
    #[default]
    Dual,
    /// L1 alone.
    L1,
}

impl Band {
    pub const ALL: [Self; 2] = [Self::Dual, Self::L1];

    /// As the console takes it and the log shows it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Dual => "L1+L5",
            Self::L1 => "L1",
        }
    }

    /// `L1+L5` or `L1`, in any case.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.name().eq_ignore_ascii_case(word))
    }

    #[must_use]
    pub const fn other(self) -> Self {
        match self {
            Self::Dual => Self::L1,
            Self::L1 => Self::Dual,
        }
    }

    /// What `startup` has the receiver tracking.
    #[must_use]
    pub const fn tracked(startup: &Startup) -> Self {
        if startup.dual_band() {
            Self::Dual
        } else {
            Self::L1
        }
    }

    /// What is sent at power-on to track this band.
    #[must_use]
    pub const fn setup(self) -> &'static [Step] {
        match self {
            Self::Dual => &[],
            Self::L1 => &L1_ONLY,
        }
    }

    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// From [`Band::to_u8`]; anything else is the default.
    #[must_use]
    pub const fn from_u8(b: u8) -> Self {
        match b {
            1 => Self::L1,
            _ => Self::Dual,
        }
    }
}

/// The band chosen and the one tracked while the receiver is on, on a watch with the receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gps {
    pub chosen: Band,
    pub tracking: Option<Band>,
}

impl Gps {
    /// The receiver tracks another band than the one chosen, which it takes from its next power-on.
    #[must_use]
    pub fn later(self) -> bool {
        self.tracking.is_some_and(|t| t != self.chosen)
    }
}
