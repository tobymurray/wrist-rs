//! What the sensor and workout pages show of Bluetooth: the core's status
//! (`wrist_ble::policy::status`) as a reading, a symbol and messages.

use wrist_ble::policy::peripheral::StopReason;
use wrist_ble::policy::profile::Kind;
use wrist_ble::policy::status::{PeerState, PeerStatus, RadioStatus, Status as Core};

use crate::glass::symbols::{Mark, Shape, Symbol};
use crate::glass::text::Tint;
use crate::l10n::Msg;

/// A reading to show as a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub value: u16,
    /// Whole seconds since it came, once it is no longer current: shown with its age.
    pub stale_s: Option<u32>,
}

/// A wanted peripheral's symbol, for the workout page.
const fn peer_symbol(p: &PeerStatus) -> Option<Symbol> {
    // A PM5's stroke rate is no heart rate, so it shows no heart.
    if matches!(p.kind, Kind::Concept2) { return None; }
    match peer_mark(p.state) {
        Some(mark) => Some(Symbol { shape: Shape::Heart, mark, tint: Tint::Ink }),
        None => None,
    }
}

/// A peripheral's glyph: none when not wanted.
#[must_use]
pub const fn peer_mark(s: PeerState) -> Option<Mark> {
    Some(match s {
        PeerState::Off => return None,
        s if s.connected() => Mark::Solid,
        PeerState::Finding { .. } | PeerState::Reconnecting { .. } => Mark::Hollow,
        PeerState::Connecting | PeerState::Rechecking { .. } => Mark::Half,
        _ => Mark::Struck,
    })
}

/// The value to show, if any: current, or with its age once it is not. The status holds no
/// value for a reading without skin contact or one past `HIDE_AFTER`.
#[must_use]
pub const fn reading(s: PeerState) -> Option<Reading> {
    let (value, age, current) = match s {
        PeerState::Live { value, age, current } | PeerState::Unstable { value: Some(value), age, current } => (value, age, current),
        PeerState::Quiet { value: Some(value), age } => (value, age, false),
        _ => return None,
    };
    Some(Reading { value, stale_s: if current { None } else { Some(age.0 / 1_000) } })
}

/// The sensor page: the first wanted peripheral's status in words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sensor {
    pub reading: Option<Reading>,
    /// What it is doing, when something is wrong with it or it has no reading.
    pub state: Option<Msg>,
    /// What the wearer can do, or what it does next; none beside a reading, which has no room.
    pub hint: Option<Msg>,
    /// The peripheral's symbol; none with none chosen, or the radio off.
    pub symbol: Option<Symbol>,
}

impl Sensor {
    /// No sensor chosen.
    pub const NONE: Self = Self { reading: None, state: Some(Msg::SensorNone), hint: Some(Msg::SensorSelectChooses), symbol: None };

    /// The page for `core`'s first wanted peripheral, or that the radio is off or held.
    #[must_use]
    pub fn of(core: &Core) -> Self {
        let Some(p) = core.peers.iter().flatten().find(|p| p.state != PeerState::Off && p.kind != Kind::Concept2) else {
            return Self::NONE;
        };
        match core.radio {
            RadioStatus::Off => return Self { state: Some(Msg::SensorRadioOff), hint: None, ..Self::NONE },
            RadioStatus::Fault(_) => return Self { state: Some(Msg::SensorRadioHeld), hint: Some(Msg::BluetoothSeePage), ..Self::NONE },
            RadioStatus::Starting | RadioStatus::Ok => {}
        }
        let (state, hint) = words(p.state);
        let reading = reading(p.state);
        let hint = if reading.is_some() { None } else { hint.or(Some(Msg::SensorSelectChanges)) };
        Self { reading, state, hint, symbol: peer_symbol(p) }
    }
}

/// What a peripheral in `s` is doing and what the wearer can do; no state words beside a value,
/// unless it is unstable.
const fn words(s: PeerState) -> (Option<Msg>, Option<Msg>) {
    let (state, hint) = match s {
        PeerState::Off => (Msg::SensorNone, None),
        PeerState::Finding { .. } => (Msg::SensorFinding, Some(Msg::SensorWearIt)),
        PeerState::Connecting => (Msg::SensorConnecting, None),
        PeerState::Unstable { .. } => (Msg::SensorUnstable, Some(Msg::SensorCheckFit)),
        PeerState::Live { .. } | PeerState::Quiet { value: Some(_), .. } => return (None, None),
        PeerState::Quiet { value: None, .. } => (Msg::SensorQuiet, None),
        PeerState::Idle => (Msg::SensorIdle, None),
        PeerState::NoContact => (Msg::SensorNoContact, None),
        PeerState::Reconnecting { attempts, .. } => (Msg::SensorReconnecting, Some(Msg::SensorAttempt { n: attempts as u32 })),
        PeerState::Rechecking { .. } => (Msg::SensorServiceMissing, Some(Msg::SensorLookingAgain)),
        PeerState::Stopped(StopReason::NotFound) => (Msg::SensorNotFound, Some(Msg::PickerTryAgain)),
        PeerState::Stopped(StopReason::KeptDropping) => (Msg::SensorKeptDropping, Some(Msg::PickerTryAgain)),
        PeerState::Stopped(StopReason::PairingFailed) => (Msg::SensorPairingFailed, None),
        PeerState::Busy(_) => (Msg::SensorBusy, Some(Msg::SensorBusyHint)),
        PeerState::Stopped(StopReason::Incompatible) | PeerState::Incompatible => (Msg::SensorIncompatible, None),
    };
    (Some(state), hint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wrist_ble::policy::chip::FaultCause;
    use wrist_ble::policy::goals::MAX_PERIPHERALS;
    use wrist_ble::policy::plan::{Conflict, PlanHealth};
    use wrist_ble::policy::status::{Admission, PeerStatus, PhoneStatus};
    use wrist_ble::Millis;

    fn core(radio: RadioStatus, peers: [Option<PeerState>; MAX_PERIPHERALS]) -> Core {
        let peers = peers.map(|p| p.map(|state| PeerStatus { kind: Kind::HeartRate, unit: "bpm", state }));
        let phone = if radio == RadioStatus::Off { PhoneStatus::Off } else { PhoneStatus::Connected };
        Core { radio, phone, peers, links: [None; 2], plan: PlanHealth::Ok, drift: Millis(0), pairing: Admission::Locked }
    }

    fn page(state: PeerState) -> Sensor {
        Sensor::of(&core(RadioStatus::Ok, [Some(state), None, None]))
    }

    /// Each peripheral status: the value shown, with its age once not current, and the words.
    #[test]
    fn each_peripheral_status_on_the_page() {
        let s = Millis::secs;
        let r = |value, stale_s| Some(Reading { value, stale_s });
        let rows = [
            (PeerState::Finding { slow: false, since: s(3) }, None, Some(Msg::SensorFinding), Some(Msg::SensorWearIt)),
            (PeerState::Finding { slow: true, since: s(3) }, None, Some(Msg::SensorFinding), Some(Msg::SensorWearIt)),
            (PeerState::Connecting, None, Some(Msg::SensorConnecting), None),
            (PeerState::Live { value: 72, age: Millis(1_999), current: true }, r(72, None), None, None),
            (PeerState::Live { value: 72, age: Millis(2_999), current: false }, r(72, Some(2)), None, None),
            (PeerState::Unstable { value: Some(90), age: Millis(500), current: true }, r(90, None), Some(Msg::SensorUnstable), None),
            (PeerState::Unstable { value: Some(90), age: s(7), current: false }, r(90, Some(7)), Some(Msg::SensorUnstable), None),
            (PeerState::Unstable { value: None, age: s(31), current: false }, None, Some(Msg::SensorUnstable), Some(Msg::SensorCheckFit)),
            (PeerState::Idle, None, Some(Msg::SensorIdle), None),
            (PeerState::NoContact, None, Some(Msg::SensorNoContact), None),
            (PeerState::Quiet { value: Some(60), age: s(12) }, r(60, Some(12)), None, None),
            (PeerState::Quiet { value: None, age: s(12) }, None, Some(Msg::SensorQuiet), None),
            (PeerState::Reconnecting { since: s(4), attempts: 2 }, None, Some(Msg::SensorReconnecting), Some(Msg::SensorAttempt { n: 2 })),
            (PeerState::Rechecking { left: Some(s(9)) }, None, Some(Msg::SensorServiceMissing), Some(Msg::SensorLookingAgain)),
            (PeerState::Stopped(StopReason::NotFound), None, Some(Msg::SensorNotFound), Some(Msg::PickerTryAgain)),
            (PeerState::Stopped(StopReason::KeptDropping), None, Some(Msg::SensorKeptDropping), Some(Msg::PickerTryAgain)),
            (PeerState::Stopped(StopReason::PairingFailed), None, Some(Msg::SensorPairingFailed), None),
            (PeerState::Busy(Conflict::Transfer), None, Some(Msg::SensorBusy), Some(Msg::SensorBusyHint)),
            (PeerState::Incompatible, None, Some(Msg::SensorIncompatible), None),
        ];
        for (state, reading, words, hint) in rows {
            assert_eq!(page(state), Sensor { reading, state: words, hint: hint.or(Some(Msg::SensorSelectChanges)).filter(|_| reading.is_none()), symbol: page(state).symbol }, "{state:?}");
        }
        assert_eq!(page(PeerState::Off), Sensor::NONE);
    }

    /// With the radio off or held after a fault nothing is looked for, and the page says why.
    #[test]
    fn a_radio_down_says_so_for_any_strap_chosen() {
        let fault = RadioStatus::Fault(FaultCause::KeptResetting);
        for state in [PeerState::Reconnecting { since: Millis(0), attempts: 2 }, PeerState::Live { value: 72, age: Millis(0), current: true }] {
            let of = |radio| Sensor::of(&core(radio, [Some(state), None, None]));
            assert_eq!(of(RadioStatus::Off), Sensor { reading: None, state: Some(Msg::SensorRadioOff), hint: None, symbol: None });
            assert_eq!(of(fault), Sensor { reading: None, state: Some(Msg::SensorRadioHeld), hint: Some(Msg::BluetoothSeePage), symbol: None });
        }
        assert_eq!(Sensor::of(&core(RadioStatus::Off, [None; MAX_PERIPHERALS])), Sensor::NONE);
    }

    #[test]
    fn the_page_is_the_first_wanted_peripherals() {
        let c = core(RadioStatus::Ok, [None, Some(PeerState::Connecting), Some(PeerState::Idle)]);
        assert_eq!(Sensor::of(&c).state, Some(Msg::SensorConnecting));
    }

    /// A value is current until the status says not, then shows its age in whole seconds.
    #[test]
    fn an_age_is_whole_seconds() {
        let age = |ms| reading(PeerState::Live { value: 1, age: Millis(ms), current: false }).unwrap().stale_s;
        assert_eq!([age(2_000), age(2_999), age(3_000), age(29_999)], [Some(2), Some(2), Some(3), Some(29)]);
        assert_eq!(reading(PeerState::Live { value: 1, age: Millis(29_999), current: true }).unwrap().stale_s, None);
    }

    #[test]
    fn a_heart_says_how_far_the_link_is() {
        let mark = |state| page(state).symbol.map(|s| s.mark);
        assert_eq!(mark(PeerState::Connecting), Some(Mark::Half));
        assert_eq!(mark(PeerState::Finding { slow: false, since: Millis(0) }), Some(Mark::Hollow));
        assert_eq!(mark(PeerState::NoContact), Some(Mark::Solid));
        assert_eq!(mark(PeerState::Incompatible), Some(Mark::Struck));
        assert_eq!(mark(PeerState::Off), None);
    }
}
