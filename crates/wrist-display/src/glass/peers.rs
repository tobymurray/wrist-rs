//! What the face's glyph row, the Bluetooth page and the sensor page show of Bluetooth: the
//! core's status (`wrist_ble::policy::status`) as symbols, readings and messages. Each symbol is
//! decided here once, so a page explains the symbol the face shows.

use wrist_ble::policy::goals::MAX_PERIPHERALS;
use wrist_ble::policy::peripheral::StopReason;
use wrist_ble::policy::profile::Kind;
use wrist_ble::policy::status::{PeerState, PeerStatus, PhoneStatus, RadioStatus, Status as Core};

use crate::glass::symbols::{Mark, Shape, Symbol};
use crate::glass::text::Tint;
use crate::l10n::Msg;

/// The glyph row: the phone's rune while its link is news, then each wanted peripheral; empty with
/// the radio off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub phone: Option<Symbol>,
    pub peers: [Option<Peer>; MAX_PERIPHERALS],
}

/// A wanted peripheral in the glyph row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peer {
    pub shape: Shape,
    pub mark: Mark,
    /// Its value, and whether it is current: grey once it is not. The row leaves its age to the
    /// sensor page, so the face changes once as a reading ages, not every second.
    pub value: Option<(u16, bool)>,
}

/// A reading to show as a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub value: u16,
    /// Whole seconds since it came, once it is no longer current: drawn grey with its age.
    pub stale_s: Option<u32>,
}

impl Row {
    pub const EMPTY: Self = Self { phone: None, peers: [None; MAX_PERIPHERALS] };

    #[must_use]
    pub fn of(core: &Core) -> Self {
        let peer = |p: &PeerStatus| {
            let value = reading(p.state).map(|r| (r.value, r.stale_s.is_none()));
            let Symbol { shape, mark, .. } = peer_symbol(p)?;
            Some(Peer { shape, mark, value })
        };
        let peers = if radio_down(core) { [None; MAX_PERIPHERALS] } else { core.peers.map(|p| p.as_ref().and_then(peer)) };
        Self { phone: phone_link(core.phone).and_then(Link::news), peers }
    }

    /// The row with each value's number taken out, keeping whether a value shows and whether it
    /// is current.
    #[must_use]
    pub fn without_numbers(self) -> Self {
        let peer = |p: Peer| Peer { value: p.value.map(|(_, current)| (0, current)), ..p };
        Self { peers: self.peers.map(|p| p.map(peer)), ..self }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.phone.is_none() && self.peers.iter().all(Option::is_none)
    }
}

/// Off, or held after a fault: nothing is looked for, whatever the peripherals' states say.
#[must_use]
pub const fn radio_down(core: &Core) -> bool {
    matches!(core.radio, RadioStatus::Off | RadioStatus::Fault(_))
}

const fn shape(_: Kind) -> Shape {
    Shape::Heart
}

/// The phone's link as its rune shows it, wherever it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub symbol: Symbol,
    /// Worth a glance, so the face shows it; the Bluetooth page always does.
    pub on_face: bool,
}

impl Link {
    /// The symbol, if the face shows it.
    #[must_use]
    pub const fn news(self) -> Option<Symbol> {
        if self.on_face {
            Some(self.symbol)
        } else {
            None
        }
    }
}

/// The phone's rune for each status, on the face and the Bluetooth page alike.
#[must_use]
pub const fn phone_link(p: PhoneStatus) -> Option<Link> {
    let (mark, tint, on_face) = match p {
        PhoneStatus::Off => return None,
        // Found or not, nothing is linked and the wearer has nothing to do.
        PhoneStatus::Discoverable { .. } | PhoneStatus::Unreachable { .. } => (Mark::Hollow, Tint::Dim, false),
        PhoneStatus::Pairing { .. } | PhoneStatus::Securing | PhoneStatus::Unsecured { .. } => (Mark::Half, Tint::Ink, true),
        PhoneStatus::Connected => (Mark::Solid, Tint::Blue, true),
        PhoneStatus::Fault { .. } => (Mark::Struck, Tint::Amber, true),
    };
    Some(Link { symbol: Symbol { shape: Shape::Rune, mark, tint }, on_face })
}

/// A wanted peripheral's symbol, on the face's row and its page alike.
const fn peer_symbol(p: &PeerStatus) -> Option<Symbol> {
    // A PM5's stroke rate is no heart rate, so it shows no heart.
    if matches!(p.kind, Kind::Concept2) { return None; }
    match peer_mark(p.state) {
        Some(mark) => Some(Symbol { shape: shape(p.kind), mark, tint: Tint::Ink }),
        None => None,
    }
}

/// A peripheral's glyph: none when not wanted.
#[must_use]
pub const fn peer_mark(s: PeerState) -> Option<Mark> {
    Some(match s {
        PeerState::Off => return None,
        PeerState::Finding { .. } | PeerState::Reconnecting { .. } => Mark::Hollow,
        PeerState::Connecting | PeerState::Rechecking { .. } => Mark::Half,
        PeerState::Live { .. } | PeerState::Unstable { .. } | PeerState::Idle | PeerState::NoContact | PeerState::Quiet { .. } => Mark::Solid,
        PeerState::Stopped(_) | PeerState::Incompatible => Mark::Struck,
    })
}

/// The value to show, if any: current, or grey with its age once it is not. The status holds no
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
    pub title: Msg,
    /// Drawn large, grey with its age once not current.
    pub reading: Option<Reading>,
    pub unit: Option<Msg>,
    /// What it is doing: in place of the reading's unit when something is wrong with it.
    pub state: Option<Msg>,
    /// What the wearer can do, or what it does next; the page puts a stale reading's age in its
    /// place.
    pub hint: Option<Msg>,
    /// The peripheral's symbol as the face's row shows it; none while the row shows none.
    pub symbol: Option<Symbol>,
}

impl Sensor {
    /// No sensor chosen.
    pub const NONE: Self =
        Self { title: Msg::SensorTitleHeartRate, reading: None, unit: None, state: Some(Msg::SensorNone), hint: Some(Msg::SensorSelectChooses), symbol: None };

    /// The page for `core`'s first wanted peripheral, or that the radio is off or held.
    #[must_use]
    pub fn of(core: &Core) -> Self {
        let Some(p) = core.peers.iter().flatten().find(|p| p.state != PeerState::Off && p.kind != Kind::Concept2) else {
            return Self::NONE;
        };
        let title = match p.kind {
            Kind::HeartRate => Msg::SensorTitleHeartRate,
            Kind::Ftms(_) | Kind::Csc | Kind::Cps | Kind::Concept2 => Msg::SensorTitle,
        };
        match core.radio {
            RadioStatus::Off => return Self { title, reading: None, unit: None, state: Some(Msg::SensorRadioOff), hint: None, symbol: None },
            RadioStatus::Fault(_) => {
                return Self { title, reading: None, unit: None, state: Some(Msg::SensorRadioHeld), hint: Some(Msg::BluetoothSeePage), symbol: None };
            }
            RadioStatus::Starting | RadioStatus::Ok => {}
        }
        let unit = match p.kind {
            Kind::HeartRate => Some(Msg::SensorUnitBpm),
            Kind::Ftms(_) | Kind::Csc | Kind::Cps | Kind::Concept2 => None,
        };
        let (state, hint) = words(p.state);
        Self { title, reading: reading(p.state), unit, state, hint: hint.or(Some(Msg::SensorSelectChanges)), symbol: peer_symbol(p) }
    }
}

/// What a peripheral in `s` is doing and what the wearer can do; no state words beside a value,
/// unless it is unstable.
const fn words(s: PeerState) -> (Option<Msg>, Option<Msg>) {
    let (state, hint) = match s {
        PeerState::Off => (Msg::SensorNone, None),
        PeerState::Finding { slow: false, .. } => (Msg::SensorFinding, Some(Msg::SensorWearIt)),
        PeerState::Finding { slow: true, .. } => (Msg::SensorFindingSlow, Some(Msg::SensorWearIt)),
        PeerState::Connecting => (Msg::SensorConnecting, None),
        PeerState::Unstable { .. } => (Msg::SensorUnstable, Some(Msg::SensorCheckFit)),
        PeerState::Live { .. } | PeerState::Quiet { value: Some(_), .. } => return (None, None),
        PeerState::Quiet { value: None, .. } => (Msg::SensorQuiet, None),
        PeerState::Idle => (Msg::SensorIdle, None),
        PeerState::NoContact => (Msg::SensorNoContact, None),
        PeerState::Reconnecting { attempts, .. } => (Msg::SensorReconnecting, Some(Msg::SensorAttempt { n: attempts as u32 })),
        PeerState::Rechecking { .. } => (Msg::SensorServiceMissing, Some(Msg::SensorLookingAgain)),
        PeerState::Stopped(StopReason::NotFound) => (Msg::SensorNotFound, Some(Msg::SensorWearIt)),
        PeerState::Stopped(StopReason::KeptDropping) => (Msg::SensorKeptDropping, Some(Msg::SensorCheckFit)),
        PeerState::Stopped(StopReason::PairingFailed) => (Msg::SensorPairingFailed, None),
        PeerState::Stopped(StopReason::RadioBusy(_)) => (Msg::SensorBusy, Some(Msg::SensorBusyHint)),
        PeerState::Stopped(StopReason::Incompatible) | PeerState::Incompatible => (Msg::SensorIncompatible, None),
    };
    (Some(state), hint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wrist_ble::policy::chip::FaultCause;
    use wrist_ble::policy::plan::{Conflict, PlanHealth};
    use wrist_ble::policy::status::Unreachable;
    use wrist_ble::{Instant, Millis};

    fn core(phone: PhoneStatus, peers: [Option<PeerState>; MAX_PERIPHERALS]) -> Core {
        let peers = peers.map(|p| p.map(|state| PeerStatus { kind: Kind::HeartRate, unit: "bpm", state }));
        let radio = if phone == PhoneStatus::Off { RadioStatus::Off } else { RadioStatus::Ok };
        Core { radio, phone, peers, plan: PlanHealth::Ok, drift: Millis(0) }
    }

    /// The phone's rune: on the face only while it is news, blue linked, white on its way, amber
    /// stopped; grey at rest, on the Bluetooth page alone; nothing with the radio off.
    #[test]
    fn the_phone_rune_for_each_status() {
        use Mark::{Half, Hollow, Solid, Struck};
        use Tint::{Amber, Blue, Dim, Ink};
        let s = Millis::secs;
        for (p, want) in [
            (PhoneStatus::Off, None),
            (PhoneStatus::Discoverable { interval_ms: Some(995) }, Some((Hollow, Dim, false))),
            (PhoneStatus::Discoverable { interval_ms: None }, Some((Hollow, Dim, false))),
            (PhoneStatus::Unreachable { reason: Unreachable::Starting, since: s(1) }, Some((Hollow, Dim, false))),
            (PhoneStatus::Unreachable { reason: Unreachable::Hidden, since: s(4) }, Some((Hollow, Dim, false))),
            (PhoneStatus::Unreachable { reason: Unreachable::Busy(Conflict::Scan), since: s(4) }, Some((Hollow, Dim, false))),
            (PhoneStatus::Unreachable { reason: Unreachable::NotConverged, since: s(4) }, Some((Hollow, Dim, false))),
            (PhoneStatus::Securing, Some((Half, Ink, true))),
            (PhoneStatus::Pairing { ask: None, left: s(30) }, Some((Half, Ink, true))),
            (PhoneStatus::Unsecured { since: s(12) }, Some((Half, Ink, true))),
            (PhoneStatus::Connected, Some((Solid, Blue, true))),
            (PhoneStatus::Fault { cause: FaultCause::KeptResetting, retry_at: Instant(0) }, Some((Struck, Amber, true))),
        ] {
            let link = phone_link(p);
            assert_eq!(link.map(|l| (l.symbol.mark, l.symbol.tint, l.on_face)), want, "{p:?}");
            assert!(link.is_none_or(|l| l.symbol.shape == Shape::Rune), "{p:?}");
            let row = Row::of(&core(p, [None; MAX_PERIPHERALS]));
            assert_eq!(row.phone, link.filter(|l| l.on_face).map(|l| l.symbol), "{p:?}: the face shows only news");
        }
    }

    /// The sensor page carries the same symbol as the face's row.
    #[test]
    fn the_sensor_page_carries_the_rows_symbol() {
        for state in [PeerState::Finding { slow: false, since: Millis(0) }, PeerState::Connecting, PeerState::Idle, PeerState::Incompatible] {
            let c = core(PhoneStatus::Connected, [Some(state), None, None]);
            let peer = Row::of(&c).peers[0].unwrap();
            assert_eq!(Sensor::of(&c).symbol, Some(Symbol { shape: peer.shape, mark: peer.mark, tint: Tint::Ink }), "{state:?}");
        }
        assert_eq!(Sensor::of(&core(PhoneStatus::Off, [Some(PeerState::Connecting), None, None])).symbol, None, "radio off");
        assert_eq!(Sensor::of(&core(PhoneStatus::Connected, [None; MAX_PERIPHERALS])).symbol, None, "none chosen");
    }

    /// Each peripheral status: the symbol, the value shown (grey with its age once not current),
    /// and the page's words.
    #[test]
    fn each_peripheral_status_on_the_row_and_the_page() {
        use Mark::{Half, Hollow, Solid, Struck};
        let s = Millis::secs;
        let r = |value, stale_s| Some(Reading { value, stale_s });
        let rows = [
            (PeerState::Off, None, None, Some(Msg::SensorNone), Some(Msg::SensorSelectChooses)),
            (PeerState::Finding { slow: false, since: s(3) }, Some(Hollow), None, Some(Msg::SensorFinding), Some(Msg::SensorWearIt)),
            (PeerState::Finding { slow: true, since: s(3) }, Some(Hollow), None, Some(Msg::SensorFindingSlow), Some(Msg::SensorWearIt)),
            (PeerState::Connecting, Some(Half), None, Some(Msg::SensorConnecting), None),
            (PeerState::Live { value: 72, age: Millis(1_999), current: true }, Some(Solid), r(72, None), None, None),
            (PeerState::Live { value: 72, age: Millis(2_999), current: false }, Some(Solid), r(72, Some(2)), None, None),
            (PeerState::Unstable { value: Some(90), age: Millis(500), current: true }, Some(Solid), r(90, None), Some(Msg::SensorUnstable), Some(Msg::SensorCheckFit)),
            (PeerState::Unstable { value: Some(90), age: s(7), current: false }, Some(Solid), r(90, Some(7)), Some(Msg::SensorUnstable), Some(Msg::SensorCheckFit)),
            (PeerState::Unstable { value: None, age: s(31), current: false }, Some(Solid), None, Some(Msg::SensorUnstable), Some(Msg::SensorCheckFit)),
            (PeerState::Idle, Some(Solid), None, Some(Msg::SensorIdle), None),
            (PeerState::NoContact, Some(Solid), None, Some(Msg::SensorNoContact), None),
            (PeerState::Quiet { value: Some(60), age: s(12) }, Some(Solid), r(60, Some(12)), None, None),
            (PeerState::Quiet { value: None, age: s(12) }, Some(Solid), None, Some(Msg::SensorQuiet), None),
            (PeerState::Reconnecting { since: s(4), attempts: 2 }, Some(Hollow), None, Some(Msg::SensorReconnecting), Some(Msg::SensorAttempt { n: 2 })),
            (PeerState::Rechecking { left: Some(s(9)) }, Some(Half), None, Some(Msg::SensorServiceMissing), Some(Msg::SensorLookingAgain)),
            (PeerState::Stopped(StopReason::NotFound), Some(Struck), None, Some(Msg::SensorNotFound), Some(Msg::SensorWearIt)),
            (PeerState::Stopped(StopReason::KeptDropping), Some(Struck), None, Some(Msg::SensorKeptDropping), Some(Msg::SensorCheckFit)),
            (PeerState::Stopped(StopReason::PairingFailed), Some(Struck), None, Some(Msg::SensorPairingFailed), None),
            (PeerState::Stopped(StopReason::RadioBusy(Conflict::Transfer)), Some(Struck), None, Some(Msg::SensorBusy), Some(Msg::SensorBusyHint)),
            (PeerState::Incompatible, Some(Struck), None, Some(Msg::SensorIncompatible), None),
        ];
        for (state, mark, shown, words, hint) in rows {
            assert_eq!(peer_mark(state), mark, "{state:?}");
            assert_eq!(reading(state), shown, "{state:?}");
            let row = Row::of(&core(PhoneStatus::Connected, [Some(state), None, None]));
            assert_eq!(row.peers[0].map(|p| p.mark), mark, "{state:?}");
            assert_eq!(row.peers[0].and_then(|p| p.value), shown.map(|r| (r.value, r.stale_s.is_none())), "{state:?}");
            let page = Sensor::of(&core(PhoneStatus::Connected, [Some(state), None, None]));
            let hint = if state == PeerState::Off { hint } else { hint.or(Some(Msg::SensorSelectChanges)) };
            assert_eq!((page.reading, page.state, page.hint), (shown, words, hint), "{state:?}");
        }
    }

    /// A reading without skin contact is never a value: the status holds none, and nothing here
    /// makes one up.
    #[test]
    fn no_contact_shows_no_value() {
        let c = core(PhoneStatus::Connected, [Some(PeerState::NoContact), None, None]);
        assert_eq!(Row::of(&c).peers[0].unwrap().value, None);
        assert_eq!(Sensor::of(&c).reading, None);
    }

    #[test]
    fn the_row_is_empty_with_the_radio_off_and_the_page_says_so() {
        let c = core(PhoneStatus::Off, [None; MAX_PERIPHERALS]);
        assert!(Row::of(&c).is_empty());
        assert_eq!(Sensor::of(&c).state, Some(Msg::SensorNone));
        let wanted = core(PhoneStatus::Off, [Some(PeerState::Connecting), None, None]);
        assert!(Row::of(&wanted).is_empty());
        let page = Sensor::of(&wanted);
        assert_eq!((page.state, page.hint, page.reading), (Some(Msg::SensorRadioOff), None, None));
    }

    /// With the radio off or held after a fault nothing is looked for: no peripheral in the row,
    /// and the page says why.
    #[test]
    fn a_radio_down_shows_no_peripheral_looked_for() {
        use wrist_ble::policy::status::RadioStatus;
        let fault = PhoneStatus::Fault { cause: FaultCause::KeptResetting, retry_at: Instant(0) };
        for state in [PeerState::Reconnecting { since: Millis(0), attempts: 2 }, PeerState::Finding { slow: false, since: Millis(0) }] {
            let mut off = core(PhoneStatus::Off, [Some(state), None, None]);
            assert_eq!(Row::of(&off), Row::EMPTY, "{state:?}");
            assert_eq!(Sensor::of(&off).state, Some(Msg::SensorRadioOff));
            let mut held = core(fault, [Some(state), None, None]);
            held.radio = RadioStatus::Fault(FaultCause::KeptResetting);
            assert_eq!(Row::of(&held), Row { phone: phone_link(fault).and_then(Link::news), ..Row::EMPTY }, "{state:?}");
            assert_eq!(Row::of(&held).phone.map(|s| s.mark), Some(Mark::Struck));
            let page = Sensor::of(&held);
            assert_eq!((page.state, page.hint, page.reading), (Some(Msg::SensorRadioHeld), Some(Msg::BluetoothSeePage), None));
            off.radio = RadioStatus::Starting;
            assert_eq!(Row::of(&off).peers[0].map(|p| p.mark), Some(Mark::Hollow), "starting: looked for once it is up");
        }
    }

    /// The page is the first wanted peripheral's; the row has each in its slot.
    #[test]
    fn the_page_shows_the_first_wanted_and_the_row_each() {
        let c = core(PhoneStatus::Connected, [None, Some(PeerState::Connecting), Some(PeerState::Idle)]);
        assert_eq!(Sensor::of(&c).state, Some(Msg::SensorConnecting));
        let row = Row::of(&c);
        assert_eq!(row.peers.map(|p| p.map(|p| p.mark)), [None, Some(Mark::Half), Some(Mark::Solid)]);
        assert_eq!(row.phone.map(|s| (s.mark, s.tint)), Some((Mark::Solid, Tint::Blue)));
        assert!(!Row::of(&core(PhoneStatus::Connected, [None; MAX_PERIPHERALS])).is_empty(), "the phone alone");
    }

    /// A value is current until the status says not, then shows its age in whole seconds.
    #[test]
    fn an_age_is_whole_seconds() {
        let age = |ms| reading(PeerState::Live { value: 1, age: Millis(ms), current: false }).unwrap().stale_s;
        assert_eq!([age(2_000), age(2_999), age(3_000), age(29_999)], [Some(2), Some(2), Some(3), Some(29)]);
        assert_eq!(reading(PeerState::Live { value: 1, age: Millis(29_999), current: true }).unwrap().stale_s, None);
    }
}
