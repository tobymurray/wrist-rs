//! What the watch knows, as records: each says what it is and whether it still stands, so that one
//! widget draws every record of its kind and none passes an old value off as new.

use crate::picker::Name;
use crate::power::ChargeNow;

/// What a record means, which picks how it is drawn; [`Kind::Number`] and [`Kind::Switch`] are
/// the general ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Number,
    Switch,
    /// A time of day to come.
    Alarm,
    Battery,
    HeartRate,
}

impl Kind {
    pub const ALL: [Self; 5] = [Self::Number, Self::Switch, Self::Alarm, Self::Battery, Self::HeartRate];
}

/// What a record is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Label {
    Battery,
    HeartRate,
    NextAlarm,
    Bluetooth,
    Satellites,
    /// A name it was given, such as a sensor's.
    Given(Name),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Number(u32),
    On(bool),
    /// Minutes since midnight.
    At(u16),
}

/// How much a record matters, as its source judges it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Severity {
    #[default]
    Normal,
    /// Worth a look, such as a charge running low.
    Notice,
}

/// How a record stands now, as its source judges it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Fresh(State),
    /// Shown, and marked with its age in seconds.
    Stale(State, u32),
    /// None yet, and one is being looked for.
    Waiting,
    Gone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub kind: Kind,
    pub label: Label,
    pub standing: Standing,
    /// The most the state can be, for one that is a part of a whole.
    pub of: Option<u32>,
    pub severity: Severity,
}

impl Record {
    #[must_use]
    pub const fn new(kind: Kind, label: Label, standing: Standing) -> Self {
        Self { kind, label, standing, of: None, severity: Severity::Normal }
    }

    /// The charge, sought until the gauge gives one or has long not answered; a notice at
    /// [`LOW_PCT`] and under.
    #[must_use]
    pub const fn battery(charge: ChargeNow) -> Self {
        let standing = match (charge.pct, charge.unanswered_s) {
            (Some(pct), None) => Standing::Fresh(State::Number(pct as u32)),
            (Some(pct), Some(s)) => Standing::Stale(State::Number(pct as u32), s),
            (None, None) => Standing::Waiting,
            (None, Some(_)) => Standing::Gone,
        };
        let severity = match charge.pct {
            Some(..=LOW_PCT) => Severity::Notice,
            _ => Severity::Normal,
        };
        Self { of: Some(100), severity, ..Self::new(Kind::Battery, Label::Battery, standing) }
    }
}

/// A charge at or under this is low.
pub const LOW_PCT: u8 = 15;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_charge_is_sought_then_current_then_old_or_given_up() {
        let charge = |pct, unanswered_s| Record::battery(ChargeNow { pct, unanswered_s }).standing;
        assert_eq!(charge(None, None), Standing::Waiting);
        assert_eq!(charge(None, Some(300)), Standing::Gone);
        assert_eq!(charge(Some(84), None), Standing::Fresh(State::Number(84)));
        assert_eq!(charge(Some(84), Some(300)), Standing::Stale(State::Number(84), 300));
    }

    #[test]
    fn a_low_charge_is_a_notice() {
        for (pct, severity) in [(0, Severity::Notice), (15, Severity::Notice), (16, Severity::Normal), (100, Severity::Normal)] {
            assert_eq!(Record::battery(ChargeNow::of(pct)).severity, severity, "{pct}");
        }
    }
}
