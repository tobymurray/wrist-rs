//! The Bluetooth page: the radio and pairing as rows, and a pairing's digits over them.

use wrist_ble::policy::phone::Ask;
use wrist_ble::policy::status::{PhoneStatus, Unreachable};
use wrist_logic::pages::{Item, OnBluetooth, Withheld, BLUETOOTH_ROWS};

use crate::glass::icons::Icon;
use crate::glass::lists::{around, choose, heading, Choosing};
use crate::glass::pages::{Admission, Bluetooth, KeyNotice, Short, WindowEnd};
use crate::glass::scheme::Place;
use crate::glass::sheet::{Look, Sheet, LARGE, SMALL};
use crate::glass::text::{Glass, Line, Overflow};
use crate::l10n::Msg;

/// The baselines of a pairing's first three digits, its last three, and what is asked of them.
const FIRST: i32 = 116;
const LAST: i32 = 182;
const UNDER: i32 = 207;

/// What [`Nav::bluetooth`](wrist_logic::pages::Nav::bluetooth) says is up.
#[must_use]
pub fn compose_bluetooth(bt: &Bluetooth, up: OnBluetooth, look: Look) -> (Glass, Short) {
    let locale = look.locale;
    let head = |l: &mut Line| locale.message(l, Msg::ListBluetooth);
    let marked = match up {
        OnBluetooth::Asks(ask) => return digits(ask, look),
        OnBluetooth::Withheld(why) => {
            let over = why == Withheld::Over;
            let msg = if over { Msg::BluetoothPairingOver } else { Msg::BluetoothPairing };
            // How it ended.
            let link = |l: &mut Line| if over { locale.message(l, phone_word(bt.phone)).map(|()| true) } else { Ok(false) };
            return choose(&Choosing { place: Place::Utilities, does: None, count: None, around: (None, None), chosen: 0, head: &head, name: &|l, _| locale.message(l, msg), value: &link }, look).done();
        }
        OnBluetooth::Rows(marked) => marked,
    };
    let pairs = |at: usize| BLUETOOTH_ROWS.get(at) == Some(&Item::Pairing);
    choose(&Choosing {
        place: Place::Utilities,
        does: (!pairs(marked) || bt.pairing_select().is_some()).then_some(Icon::Accept),
        count: Some((marked, BLUETOOTH_ROWS.len())),
        around: around(marked, BLUETOOTH_ROWS.len()),
        chosen: marked,
        head: &head,
        name: &|l, at| locale.message(l, if pairs(at) { pairing_does(bt.pairing) } else { radio_does(bt.phone) }),
        value: &|l| if pairs(marked) { pairing(l, bt, look) } else { radio(l, bt, look).map(|()| true) },
    }, look)
    .done()
}

const fn radio_does(phone: PhoneStatus) -> Msg {
    if matches!(phone, PhoneStatus::Off) { Msg::BluetoothTurnOn } else { Msg::BluetoothTurnOff }
}

const fn pairing_does(pairing: Admission) -> Msg {
    if matches!(pairing, Admission::Until(_)) { Msg::BluetoothStopPairing } else { Msg::BluetoothPairNew }
}

/// The phone's link, or when a radio that failed is tried again.
fn radio(l: &mut Line, bt: &Bluetooth, look: Look) -> Result<(), Overflow> {
    let locale = look.locale;
    match (bt.phone, bt.retry) {
        (PhoneStatus::Fault { .. }, Some(at)) => {
            locale.message(l, Msg::BluetoothRetry)?;
            l.push_verbatim(" ")?;
            locale.time(l, at)
        }
        _ => locale.message(l, phone_word(bt.phone)),
    }
}

/// What the wearer does about a pairing key's trouble.
const fn cure(key: KeyNotice) -> Msg {
    match key {
        KeyNotice::OldKey => Msg::BluetoothOldKey,
        KeyNotice::LostBond => Msg::BluetoothLostBond,
    }
}

/// The word for the phone's link.
#[must_use]
pub const fn phone_word(phone: PhoneStatus) -> Msg {
    match phone {
        PhoneStatus::Off => Msg::BluetoothOff,
        PhoneStatus::Unreachable { reason: Unreachable::Starting, .. } => Msg::BluetoothStarting,
        PhoneStatus::Unreachable { .. } | PhoneStatus::Discoverable { .. } => Msg::BluetoothNoPhone,
        PhoneStatus::Securing | PhoneStatus::Unsecured { .. } => Msg::BluetoothConnecting,
        PhoneStatus::Pairing { .. } => Msg::BluetoothPairing,
        PhoneStatus::Connected => Msg::BluetoothSecure,
        PhoneStatus::Fault { .. } => Msg::BluetoothFailed,
    }
}

/// The radio down, a key's trouble, until when one can pair, or how many have paired, if that is
/// known.
fn pairing(l: &mut Line, bt: &Bluetooth, look: Look) -> Result<bool, Overflow> {
    let locale = look.locale;
    let down = match bt.phone {
        PhoneStatus::Off => Some(Msg::SensorRadioOff),
        PhoneStatus::Fault { .. } => Some(Msg::SensorRadioHeld),
        _ => None,
    };
    if let Some(down) = down {
        return locale.message(l, down).map(|()| true);
    }
    match (bt.pairing, bt.key, bt.bonded) {
        // An old key is only met while pairing is open.
        (_, Some(key), _) => locale.message(l, cure(key))?,
        (Admission::Until(WindowEnd::At(by)), ..) => {
            locale.message(l, Msg::BluetoothPairBy)?;
            l.push_verbatim(" ")?;
            locale.time(l, by)?;
        }
        (Admission::Until(WindowEnd::ClockUnset) | Admission::Open, ..) => locale.message(l, Msg::BluetoothPairingOpen)?,
        (Admission::Locked, _, Some(n)) => locale.message(l, Msg::BluetoothBonded { n: n.into() })?,
        (Admission::Locked, _, None) => return Ok(false),
    }
    Ok(true)
}

/// Three over three. Of a comparison, Select says they match, and Back that they do not.
fn digits(ask: Ask, look: Look) -> (Glass, Short) {
    // Back is its no.
    let mut sheet = Sheet::new(Look { under: false, ..look });
    let (locale, edge, paint) = (look.locale, sheet.edge(), sheet.base());
    let (value, asks, accept) = match ask {
        Ask::Compare(value) => (value, Msg::BluetoothSame, true),
        Ask::Passkey(value) => (value, Msg::BluetoothTypePasskey, false),
    };
    sheet.strip(Place::Utilities, accept.then_some(Icon::Accept), None, accept.then_some(Icon::Refuse));
    heading(&mut sheet, Place::Utilities, |l| locale.message(l, Msg::BluetoothPairing));
    let digits = value.digits();
    let (first, last) = digits.as_str().split_at_checked(3).unwrap_or_default();
    sheet.line(LARGE, FIRST, (edge, paint), |l| l.push_verbatim(first));
    sheet.line(LARGE, LAST, (edge, paint), |l| l.push_verbatim(last));
    sheet.line(SMALL, UNDER, (edge, paint), |l| locale.message(l, asks));
    sheet.done()
}
