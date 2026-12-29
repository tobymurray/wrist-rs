//! Every page as it usually looks, dark and light, worn on either wrist and in large text: the
//! pictures `examples/pages.rs` writes, and the sums `drawn/pages.txt` keeps of them.

use wrist_ble::policy::phone::Ask;
use wrist_ble::policy::status::PhoneStatus;
use wrist_ble::SixDigits;
use wrist_logic::tuning::Worn;
use wrist_display::glass::alarms::{compose_alarm_editor, compose_alarms};
use wrist_display::glass::bluetooth::compose_bluetooth;
use wrist_display::glass::face::{compose_choosing, compose_face, compose_ringing};
use wrist_display::glass::pages::{About, Admission, Bluetooth, ChosenPage, KeyNotice, Label, Picker, PickerRow, PickerScan, Restart, Status, WindowEnd, EN_GB};
use wrist_display::glass::peers::{Reading, Sensor};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sensor::{compose_picker, compose_sensor};
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::system::{compose_about, compose_restart, compose_system};
use wrist_display::glass::text::Glass;
use wrist_display::l10n::{Clock, Date, Msg};
use wrist_display::panel::Rotation;
use wrist_logic::alarm_editor::{Choice, Draft, Field, ListRow, Rows, View};
use wrist_logic::pages::{OnBluetooth::{Asks, Rows as Marked, Withheld as Without}, Withheld};
use wrist_logic::time::alarms::{Alarm, Alarms, Days, Summary};
use wrist_logic::wear::WearOrientation;

/// Each page by what it is and its look.
pub fn shown() -> Vec<(String, Glass)> {
    let mut alarms = Alarms::default();
    let first = Alarm { at: 7 * 60, days: Days::WEEKDAYS, on: true };
    alarms.set(first);
    alarms.set(Alarm { at: 9 * 60 + 30, days: Days::WEEKENDS, on: false });
    let at = Some((0, 3));
    let live = Sensor { reading: Some(Reading { value: 72, stale_s: None }), state: None, hint: None };
    let bt = Bluetooth { phone: PhoneStatus::Connected, bonded: Some(2), key: None, retry: None, pairing: Admission::Locked };
    let digits = SixDigits::from_low_digits(42_517);
    let asking = |ask| Bluetooth { phone: PhoneStatus::Pairing { ask: Some(ask), left: wrist_ble::Millis::secs(20) }, ..bt };
    let row = |label: &str, chosen| PickerRow::Sensor { label: Label::new(label), chosen };
    let heard = [row("Polar H10 720C3224", true), row("HR-SIM", false), row("Garmin 0451", false)];
    let draft = Draft { of: None, at: 7 * 60 + 5, days: Days::WEEKDAYS, field: Field::Hour };
    let status = Status {
        clock: Some(Clock { h: 16, m: 27, s: 0 }), date: Some(Date { year: 2026, month: 12, day: 26 }), soc_pct: Some(84), alarm: true, ..Status::default()
    };
    let white = Scheme::ALL[0].white();
    let mut all = Vec::new();
    for (name, scheme, side, large) in [("dark", *Scheme::ALL[0], Side::Right, false), ("light", white, Side::Right, false), ("left", *Scheme::ALL[0], Side::Left, false), ("large", *Scheme::ALL[0], Side::Right, true)] {
        let look = Look { scheme, side, locale: &EN_GB, under: false, large };
        let pages = vec![
            ("face", compose_face(Worn::Rail, &status, look)),
            ("face, low and recording", compose_face(Worn::Rail, &Status { soc_pct: Some(9), alarm: false, recording: true, ..status }, look)),
            ("face, with news", compose_face(Worn::Rail, &Status { missed: true, see_bluetooth: true, ..status }, look)),
            ("face, nothing known", compose_face(Worn::Rail, &Status::default(), look)),
            ("horizon", compose_face(Worn::Horizon, &status, look)),
            ("horizon at night, with news", compose_face(Worn::Horizon, &Status { clock: Some(Clock { h: 2, m: 5, s: 0 }), missed: true, ..status }, look)),
            ("Swiss", compose_face(Worn::Swiss, &status, look)),
            ("Swiss, low and recording", compose_face(Worn::Swiss, &Status { soc_pct: Some(9), recording: true, ..status }, look)),
            ("Swiss, nothing known", compose_face(Worn::Swiss, &Status::default(), look)),
            ("Swiss, being chosen", compose_choosing(Worn::Swiss, &status, look)),
            ("alarm ringing", compose_ringing(status.clock, look)),
            ("heart rate", compose_sensor(&live, at, look)),
            ("heart rate, old", compose_sensor(&Sensor { reading: Some(Reading { value: 148, stale_s: Some(12) }), ..live }, at, look)),
            ("heart rate, weak", compose_sensor(&Sensor { state: Some(Msg::SensorUnstable), ..live }, at, look)),
            ("heart rate, no strap", compose_sensor(&Sensor::NONE, at, look)),
            ("heart rate, finding one", compose_sensor(&Sensor { state: Some(Msg::SensorFinding), hint: Some(Msg::SensorWearIt), ..Sensor::NONE }, at, look)),
            ("next alarm", compose_alarms(Summary::Next(first), at, look)),
            ("no alarm", compose_alarms(Summary::NoneSet, at, look)),
            ("alarms", compose_alarm_editor(&View::List(Rows::list(&alarms, ListRow::New), None), look)),
            ("alarms, one marked", compose_alarm_editor(&View::List(Rows::list(&alarms, ListRow::At(first.at)), Some(873)), look)),
            ("an alarm chosen", compose_alarm_editor(&View::Chosen(first, Choice::Turn), look)),
            ("an alarm's hour", compose_alarm_editor(&View::Setting(draft), look)),
            ("an alarm's minute", compose_alarm_editor(&View::Setting(Draft { field: Field::Minute, ..draft }), look)),
            ("an alarm's days", compose_alarm_editor(&View::Setting(Draft { field: Field::Days, ..draft }), look)),
            ("Bluetooth", compose_bluetooth(&bt, Marked(0), look)),
            ("Bluetooth, pairing marked", compose_bluetooth(&bt, Marked(1), look)),
            ("Bluetooth, pairing open", compose_bluetooth(&Bluetooth { pairing: Admission::Until(WindowEnd::At(Clock { h: 9, m: 14, s: 0 })), ..bt }, Marked(1), look)),
            ("Bluetooth, off", compose_bluetooth(&Bluetooth { phone: PhoneStatus::Off, ..bt }, Marked(0), look)),
            ("Bluetooth, an old key", compose_bluetooth(&Bluetooth { key: Some(KeyNotice::OldKey), ..bt }, Marked(0), look)),
            ("Bluetooth, an old key by pairing", compose_bluetooth(&Bluetooth { key: Some(KeyNotice::OldKey), ..bt }, Marked(1), look)),
            ("Bluetooth, off by pairing", compose_bluetooth(&Bluetooth { phone: PhoneStatus::Off, bonded: None, ..bt }, Marked(1), look)),
            ("a pairing's digits compared", compose_bluetooth(&asking(Ask::Compare(digits)), Asks(Ask::Compare(digits)), look)),
            ("a pairing's digits to type", compose_bluetooth(&asking(Ask::Passkey(digits)), Asks(Ask::Passkey(digits)), look)),
            ("a pairing over", compose_bluetooth(&bt, Without(Withheld::Over), look)),
            ("picker, looking", compose_picker(&Picker::window(&[], 0, PickerScan::Looking), look)),
            ("picker, the chosen marked", compose_picker(&Picker::window(&heard, 0, PickerScan::Done), look)),
            ("picker, another marked", compose_picker(&Picker::window(&heard, 1, PickerScan::Looking), look)),
            ("picker, an address", compose_picker(&Picker::window(&[row("C0:DE:C0:DE:88:D8", false)], 0, PickerScan::Done), look)),
            ("picker, the radio off", compose_picker(&Picker::window(&heard, 0, PickerScan::Off), look)),
            ("a chosen strap", compose_picker(&Picker { page: Some(ChosenPage { label: Label::new("Polar H10 720C3224"), try_again: true, selected: 0 }), ..Picker::window(&heard, 0, PickerScan::Done) }, look)),
            ("worn on", compose_system(WearOrientation::LeftWrist, look)),
            ("about", compose_about(&About { version: "0.8.0", build: "5784ec72019b-dirty", crc: Some(0x1BAD_F00D) }, look)),
            ("restart in 3", compose_restart(Restart::In(3), Rotation::Upright, look)),
            ("restarting", compose_restart(Restart::Now, Rotation::Upright, look)),
        ];
        all.extend(pages.into_iter().map(|(what, (glass, _))| (format!("{name} {what}"), glass)));
    }
    all
}
