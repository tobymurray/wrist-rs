//! The glances, the alarms, Bluetooth and its pickers, the system pages and the restart, at every
//! value each can hold.

use wrist_ble::policy::chip::FaultCause;
use wrist_ble::policy::goals::MAX_PERIPHERALS;
use wrist_ble::policy::phone::Ask;
use wrist_ble::policy::plan::{Conflict, PlanHealth};
use wrist_ble::policy::profile::Kind;
use wrist_ble::policy::status::{PeerState, PeerStatus, PhoneStatus, RadioStatus, Status as Core, Unreachable};
use wrist_ble::{Instant, Millis, SixDigits};
use wrist_display::glass::alarms::{compose_alarm_editor, compose_alarms};
use wrist_display::glass::bluetooth::compose_bluetooth;
use wrist_display::glass::pages::{
    About, Admission, Bluetooth, ChosenPage, KeyNotice, Label, Picker, PickerRow, PickerScan, Restart, Short, WindowEnd, BUILT_IN, EN_GB,
};
use wrist_display::glass::peers::Sensor;
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sensor::{compose_picker, compose_sensor};
use wrist_display::glass::sheet::{Look, Side, BACK_ROW, SELECT_ROW};
use wrist_display::glass::system::{compose_about, compose_restart, compose_system};
use wrist_display::glass::text::{Across, Glass, Placed};
use wrist_display::l10n::Clock;
use wrist_display::panel::Rotation;
use wrist_logic::alarm_editor::{Choice, Draft, Field, ListRow, Rows, View};
use wrist_logic::pages::{OnBluetooth, Target, Withheld};
use wrist_logic::time::alarms::{Alarm, Alarms, Days, Summary};
use wrist_logic::wear::WearOrientation;

mod rules;
mod shown;

use rules::{check, looks, pinned, repaints, SIDES};

const AT: Option<(usize, usize)> = Some((0, 3));

fn look() -> Look<'static> {
    Look::new(Side::Right, &EN_GB)
}

fn whole(what: &str, (glass, short): (Glass, Short), look: Look) {
    assert_eq!(short, 0, "{what} is cut: {glass:?}");
    check(what, &glass, look);
}

/// The page's words, the strip's icons and numbers left out.
fn words((glass, _): &(Glass, Short)) -> Vec<&str> {
    glass.lines().filter(|l| !matches!(l.across, Across::Middle(_))).map(Placed::text).filter(|t| !t.starts_with(|c| c >= '\u{E000}')).collect()
}

/// Whether the strip has an icon beside Select, and beside Back.
fn answers((glass, _): &(Glass, Short)) -> [bool; 2] {
    let near = |row: i32| glass.lines().any(|l| l.text().starts_with(|c| c >= '\u{E000}') && l.ink_rows().contains(&row));
    [near(SELECT_ROW), near(BACK_ROW)]
}

fn core(state: Option<PeerState>) -> Core {
    let mut peers = [None; MAX_PERIPHERALS];
    peers[0] = state.map(|state| PeerStatus { kind: Kind::HeartRate, unit: "bpm", state });
    Core { radio: RadioStatus::Ok, phone: PhoneStatus::Connected, links: [None; 2], peers, plan: PlanHealth::Ok, drift: Millis(0), pairing: wrist_ble::policy::status::Admission::Locked }
}

/// A strap's states in the order a session meets them, each reading current and then not.
fn session() -> Vec<Option<PeerState>> {
    let s = Millis::secs;
    let mut states = vec![None, Some(PeerState::Finding { slow: false, since: s(1) }), Some(PeerState::Connecting)];
    for value in [58, 72, 72, 99, 100, 188, 9] {
        states.push(Some(PeerState::Live { value, age: Millis(900), current: true }));
        states.push(Some(PeerState::Live { value, age: s(2), current: false }));
    }
    states.extend([
        Some(PeerState::Unstable { value: Some(120), age: Millis(400), current: true }),
        Some(PeerState::Unstable { value: Some(120), age: s(3), current: false }),
        Some(PeerState::Unstable { value: Some(121), age: Millis(400), current: true }),
        Some(PeerState::NoContact),
        Some(PeerState::Quiet { value: Some(120), age: s(29) }),
        Some(PeerState::Reconnecting { since: s(1), attempts: 1 }),
        Some(PeerState::Rechecking { left: Some(s(9)) }),
        Some(PeerState::Busy(Conflict::Phone)),
        Some(PeerState::Incompatible),
        Some(PeerState::Live { value: 61, age: Millis(100), current: true }),
        None,
    ]);
    states
}

#[test]
fn the_heart_rates_glance_in_every_state_of_a_strap() {
    for l in BUILT_IN {
        looks(l, &mut |name, look| {
            for state in session() {
                whole(&format!("{state:?}, {name}"), compose_sensor(&Sensor::of(&core(state)), AT, look), look);
            }
            for attempts in [0, 9, 99, 999, u16::MAX] {
                let state = Some(PeerState::Reconnecting { since: Millis(0), attempts });
                whole(&format!("attempt {attempts}, {name}"), compose_sensor(&Sensor::of(&core(state)), AT, look), look);
            }
            for radio in [RadioStatus::Off, RadioStatus::Fault(FaultCause::StartFailed)] {
                let down = Core { radio, ..core(Some(PeerState::Connecting)) };
                whole(&format!("{radio:?}, {name}"), compose_sensor(&Sensor::of(&down), AT, look), look);
            }
        });
    }
    for value in 0..=255 {
        for (current, age) in [(true, 0), (false, 0), (false, 29_999)] {
            let state = Some(PeerState::Live { value, age: Millis(age), current });
            let page = compose_sensor(&Sensor::of(&core(state)), AT, look());
            whole(&format!("{value} {current}"), page, look());
            assert_eq!(words(&page).iter().any(|w| w.ends_with(" old")), !current, "{value}: {page:?}");
        }
    }
}

/// Between two others, on each line in turn.
fn among(alarm: Alarm) -> Alarms {
    let mut all = Alarms::new();
    for near in [(alarm.at + 1439) % 1440, (alarm.at + 1) % 1440] {
        all.set(Alarm { at: near, on: true, days: Days::EVERY_DAY });
    }
    all.set(alarm);
    all
}

/// Every page of an alarm: the glance, the list, its choices and each step of setting it.
fn alarm_pages(alarm: Alarm, look: Look) -> Vec<(Glass, Short)> {
    let Alarm { at, days, .. } = alarm;
    let all = among(alarm);
    let mut pages = vec![
        compose_alarms(Summary::Next(alarm), AT, look),
        compose_alarm_editor(&View::List(Rows::list(&all, ListRow::At(at)), Some(u32::from(at))), look),
        compose_alarm_editor(&View::List(Rows::list(&all, ListRow::New), None), look),
    ];
    pages.extend(Choice::ALL.map(|c| compose_alarm_editor(&View::Chosen(alarm, c), look)));
    pages.extend([Field::Hour, Field::Minute, Field::Days].map(|field| compose_alarm_editor(&View::Setting(Draft { of: Some(at), at, days, field }), look)));
    pages
}

#[test]
fn every_alarm_keeps_the_layout() {
    let days = || Days::CHOICES.map(|(d, _)| d).into_iter().chain(Days::from_bits(1));
    for l in BUILT_IN {
        looks(l, &mut |name, look| {
            for (days, at) in days().flat_map(|d| (0..1440).step_by(97).chain([1439]).map(move |at| (d, at))) {
                for on in [true, false] {
                    for page in alarm_pages(Alarm { at, on, days }, look) {
                        whole(&format!("{at} {on} {days:?}, {name}"), page, look);
                    }
                }
            }
            for none in [Summary::NoneSet, Summary::NoneDue] {
                whole(name, compose_alarms(none, AT, look), look);
            }
        });
        for side in SIDES {
            let look = Look::new(side, l);
            for (days, at) in days().flat_map(|d| (0..1440).map(move |at| (d, at))) {
                for page in alarm_pages(Alarm { at, on: true, days }, look) {
                    whole(&format!("{at} {days:?}, {side:?}"), page, look);
                }
            }
            // To a week and a change of zone.
            let rows = Rows::list(&among(Alarm { at: 0, on: true, days: Days::ONCE }), ListRow::At(0));
            for minutes in 0..=9 * 1440 {
                whole(&format!("in {minutes}, {side:?}"), compose_alarm_editor(&View::List(rows, Some(minutes)), look), look);
            }
        }
    }
}

#[test]
fn an_alarm_reads_as_it_is_set() {
    let alarm = Alarm { at: 7 * 60 + 5, on: true, days: Days::WEEKDAYS };
    let pages = alarm_pages(alarm, look());
    let read: Vec<_> = pages.iter().map(words).collect();
    assert_eq!(read[0], ["07:05", "next alarm", "Mon-Fri"]);
    assert_eq!(read[1], ["alarms", "07:05 Mon-Fri", "in 7 h 5 min", "07:04 daily", "07:06 daily"]);
    assert_eq!(read[2], ["alarms", "new alarm", "07:06 daily", "07:04 daily"]);
    assert_eq!(read[3], ["alarm", "turn off", "07:05 Mon-Fri", "delete", "edit"]);
    assert_eq!(read[6], ["07:05 Mon-Fri", "07", "hour"]);
    assert_eq!(read[7], ["07:05 Mon-Fri", "05", "minute"]);
    assert_eq!(read[8], ["rings", "Mon-Fri", "07:05", "daily", "Sat-Sun"]);
    let off = compose_alarm_editor(&View::Chosen(Alarm { on: false, ..alarm }, Choice::Turn), look());
    assert_eq!(words(&off), ["alarm", "turn on", "07:05 off", "delete", "edit"]);
    let once = compose_alarms(Summary::Next(Alarm { days: Days::ONCE, ..alarm }), AT, look());
    assert_eq!(words(&once), ["07:05", "next alarm", "once"]);
    let rows = Rows::list(&among(alarm), ListRow::At(alarm.at));
    let due = |minutes| words(&compose_alarm_editor(&View::List(rows, Some(minutes)), look()))[2].to_owned();
    assert_eq!([59, 60, 23 * 60 + 59, 24 * 60, 51 * 60].map(due), ["in 59 min", "in 1 h 0 min", "in 23 h 59 min", "in 1 d 0 h", "in 2 d 3 h"]);
    let none = |alarms| words(&compose_alarms(alarms, AT, look()))[1..].iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    assert_eq!((none(Summary::NoneSet), none(Summary::NoneDue)), (vec!["next alarm".to_owned(), "none set".to_owned()], vec!["next alarm".to_owned(), "none due".to_owned()]));
}

fn phones() -> [PhoneStatus; 9] {
    [
        PhoneStatus::Off,
        PhoneStatus::Unreachable { reason: Unreachable::Starting, since: Millis(0) },
        PhoneStatus::Unreachable { reason: Unreachable::Hidden, since: Millis(0) },
        PhoneStatus::Discoverable { interval_ms: None },
        PhoneStatus::Securing,
        PhoneStatus::Unsecured { since: Millis(0) },
        PhoneStatus::Pairing { ask: None, left: Millis(0) },
        PhoneStatus::Connected,
        PhoneStatus::Fault { cause: FaultCause::StartFailed, retry_at: Instant(0) },
    ]
}

fn bluetooths() -> Vec<Bluetooth> {
    let late = Clock { h: 20, m: 58, s: 0 };
    let mut all = Vec::new();
    for phone in phones() {
        for bonded in [None, Some(0), Some(2), Some(u8::MAX)] {
            for key in [None, Some(KeyNotice::OldKey), Some(KeyNotice::LostBond)] {
                for retry in [None, Some(late)] {
                    for pairing in [Admission::Locked, Admission::Open, Admission::Until(WindowEnd::At(late)), Admission::Until(WindowEnd::ClockUnset)] {
                        all.push(Bluetooth { phone, bonded, key, retry, pairing });
                    }
                }
            }
        }
    }
    all
}

const LINKED: Bluetooth = Bluetooth { phone: PhoneStatus::Connected, bonded: Some(2), key: None, retry: None, pairing: Admission::Locked };

fn asking(ask: Ask) -> Bluetooth {
    Bluetooth { phone: PhoneStatus::Pairing { ask: Some(ask), left: Millis::secs(20) }, ..LINKED }
}

#[test]
fn bluetooths_rows_and_questions_keep_the_layout() {
    for l in BUILT_IN {
        looks(l, &mut |name, look| {
            for bt in bluetooths() {
                for marked in [0, 1] {
                    whole(&format!("{bt:?} {marked}, {name}"), compose_bluetooth(&bt, OnBluetooth::Rows(marked), look), look);
                }
            }
            for why in [Withheld::Finishing, Withheld::Over] {
                whole(&format!("{why:?}, {name}"), compose_bluetooth(&LINKED, OnBluetooth::Withheld(why), look), look);
            }
            // Every digit in every place.
            for n in (0..10).map(|d| d * 111_111).chain([42_517]) {
                for ask in [Ask::Compare(SixDigits::from_low_digits(n)), Ask::Passkey(SixDigits::from_low_digits(n))] {
                    whole(&format!("{ask:?}, {name}"), compose_bluetooth(&asking(ask), OnBluetooth::Asks(ask), look), look);
                }
            }
        });
    }
}

#[test]
fn bluetooths_rows_say_what_select_does_and_how_things_stand() {
    let of = |bt: Bluetooth, marked| words(&compose_bluetooth(&bt, OnBluetooth::Rows(marked), look())).into_iter().map(str::to_owned).collect::<Vec<_>>();
    let late = Clock { h: 14, m: 32, s: 0 };
    assert_eq!(of(LINKED, 0), ["Bluetooth", "turn off", "phone linked", "pair a phone"]);
    assert_eq!(of(LINKED, 1), ["Bluetooth", "pair a phone", "2 paired", "turn off"]);
    assert_eq!(of(Bluetooth { phone: PhoneStatus::Off, ..LINKED }, 0)[1..3], ["turn on", "now off"]);
    assert_eq!(of(Bluetooth { pairing: Admission::Until(WindowEnd::At(late)), ..LINKED }, 1)[1..3], ["stop pairing", "until 14:32"]);
    assert_eq!(of(Bluetooth { bonded: Some(0), pairing: Admission::Open, ..LINKED }, 1)[2], "open now");
    let unread = Bluetooth { bonded: None, ..LINKED };
    assert_eq!(of(unread, 1), ["Bluetooth", "pair a phone", "turn off"], "locked, and how many are paired not yet read");
    for key in [None, Some(KeyNotice::OldKey)] {
        let failed = PhoneStatus::Fault { cause: FaultCause::StartFailed, retry_at: Instant(0) };
        for (phone, why, radio) in [(PhoneStatus::Off, "Bluetooth off", "turn on"), (failed, "Bluetooth failed", "turn off")] {
            assert_eq!(of(Bluetooth { phone, key, ..LINKED }, 1), ["Bluetooth", "pair a phone", why, radio], "why Select does nothing");
        }
    }
    // The radio's row says how it is, and pairing's what to do about a key.
    let held = Bluetooth { phone: phones()[8], retry: Some(late), key: Some(KeyNotice::OldKey), ..LINKED };
    assert_eq!(of(held, 0)[1..3], ["turn off", "retry 14:32"]);
    assert_eq!(of(Bluetooth { retry: None, ..held }, 0)[2], "failed");
    for pairing in [Admission::Locked, Admission::Open, Admission::Until(WindowEnd::At(late))] {
        for (key, cure) in [(KeyNotice::OldKey, "forget and pair"), (KeyNotice::LostBond, "pair again")] {
            let trouble = Bluetooth { key: Some(key), pairing, ..LINKED };
            assert_eq!((&*of(trouble, 0)[2], &*of(trouble, 1)[2]), ("phone linked", cure));
        }
    }
}

/// Pairing's row offers Select only where it does something.
#[test]
fn select_is_offered_on_pairings_row_only_with_the_radio_on_and_a_bond() {
    let until = Admission::Until(WindowEnd::ClockUnset);
    for bt in bluetooths() {
        let up = !matches!(bt.phone, PhoneStatus::Off | PhoneStatus::Fault { .. });
        let does = match bt.pairing {
            Admission::Locked if up => Some(true),
            p if up && p != Admission::Open => Some(false),
            _ => None,
        };
        assert_eq!(bt.pairing_select(), does, "{bt:?}");
        assert_eq!(answers(&compose_bluetooth(&bt, OnBluetooth::Rows(1), look()))[0], does.is_some(), "{bt:?}");
        assert!(answers(&compose_bluetooth(&bt, OnBluetooth::Rows(0), look()))[0]);
    }
    assert_eq!(Bluetooth { pairing: until, ..LINKED }.pairing_select(), Some(false));
}

/// The digits with their zeros, and an answer beside the button that gives it: none where Select
/// answers nothing.
#[test]
fn a_pairings_question_is_answered_beside_its_buttons() {
    let digits = SixDigits::from_low_digits(42_517);
    let compare = compose_bluetooth(&asking(Ask::Compare(digits)), OnBluetooth::Asks(Ask::Compare(digits)), look());
    assert_eq!((words(&compare), answers(&compare)), (vec!["pairing", "042", "517", "same code?"], [true, true]));
    let passkey = compose_bluetooth(&asking(Ask::Passkey(digits)), OnBluetooth::Asks(Ask::Passkey(digits)), look());
    assert_eq!((words(&passkey), answers(&passkey)), (vec!["pairing", "042", "517", "type this"], [false, false]));
    // Back is its no, not the way back.
    let under = Look { under: true, ..look() };
    assert_eq!(compose_bluetooth(&asking(Ask::Compare(digits)), OnBluetooth::Asks(Ask::Compare(digits)), under), compare);
    for (why, says) in [(Withheld::Finishing, vec!["pairing"]), (Withheld::Over, vec!["pairing over", "phone linked"])] {
        let page = compose_bluetooth(&LINKED, OnBluetooth::Withheld(why), look());
        assert_eq!((words(&page)[1..].to_vec(), answers(&page)), (says, [false, false]));
    }
}

fn row(label: &str, chosen: bool) -> PickerRow {
    PickerRow::Sensor { label: Label::new(label), chosen }
}

#[test]
fn the_picker_keeps_the_layout_whatever_a_sensor_is_called() {
    let names = ["Polar H10 720C3224", "WWWWWWWWWWWWWWWWWWWW", "W 88888888888888888", "PM5 431337826 Row", "i", "88:88:88:88:88:88"];
    for l in BUILT_IN {
        looks(l, &mut |look_name, look| {
            for scan in [PickerScan::Looking, PickerScan::Done, PickerScan::Refused, PickerScan::Off] {
                for target in [Target::HeartRate, Target::Rower] {
                    whole(&format!("{scan:?}, {look_name}"), compose_picker(&Picker { target, ..Picker::window(&[], 0, scan) }, look), look);
                    for name in names {
                        for chosen in [true, false] {
                            let heard = [row(name, false), row(name, chosen), row(name, false)];
                            for at in 0..3 {
                                let p = Picker { target, ..Picker::window(&heard, at, scan) };
                                // A name may be cut, never run into anything.
                                check(&format!("{name} {at} {scan:?}, {look_name}"), &compose_picker(&p, look).0, look);
                                for (try_again, selected) in [(true, 0), (true, 1), (false, 0)] {
                                    let page = ChosenPage { label: Label::new(name), try_again, selected };
                                    check(&format!("{name}'s page, {look_name}"), &compose_picker(&Picker { page: Some(page), ..p }, look).0, look);
                                }
                            }
                        }
                    }
                }
            }
        });
    }
}

/// A strip that does not count a list's rows leaves its neighbours to say there are more.
#[test]
fn large_text_still_says_there_are_other_rows() {
    let look = Look { large: true, ..look() };
    let heard = [row("Polar H10 1234", false), row("Polar H10 5678", false)];
    assert!(words(&compose_picker(&Picker::window(&heard, 0, PickerScan::Done), look)).contains(&"Polar H10 5678"));
    let alarm = Alarm::new(7, 0, Days::EVERY_DAY).unwrap();
    assert!(words(&compose_alarm_editor(&View::List(Rows::list(&among(alarm), ListRow::At(alarm.at)), None), look)).contains(&"07:01 daily"));
    let days = |days| compose_alarm_editor(&View::Setting(Draft { of: None, at: 420, days, field: Field::Days }), look);
    let page = days(Days::WEEKDAYS);
    assert!(words(&page).contains(&"daily") && words(&page).contains(&"Sat-Sun"));
    assert!(days(Days::from_bits(5).unwrap()).0.lines().any(|l| l.text() == "3"), "with none either side, the step");
}

/// What tells two straps of one make apart is always read whole.
#[test]
fn a_straps_number_is_whole_under_the_cursor() {
    let heard = [row("Polar H10 720C3224", true), row("Polar H10 A1B2C3D4", false), row("HR-SIM", false)];
    let of = |at, scan| compose_picker(&Picker::window(&heard, at, scan), look());
    assert_eq!(words(&of(0, PickerScan::Done))[..3], ["chosen", "Polar H10", "720C3224"]);
    assert_eq!(words(&of(0, PickerScan::Looking))[0], "looking");
    assert_eq!(words(&of(1, PickerScan::Done))[..3], ["heart strap", "Polar H10", "A1B2C3D4"]);
    assert_eq!(words(&of(2, PickerScan::Looking))[..2], ["looking", "HR-SIM"]);
    let page = ChosenPage { label: Label::new("Polar H10 720C3224"), try_again: true, selected: 0 };
    assert_eq!(words(&compose_picker(&Picker { page: Some(page), ..Picker::window(&heard, 0, PickerScan::Done) }, look())), ["heart strap", "try again", "720C3224", "forget it"]);
    assert_eq!(words(&of(1, PickerScan::Off))[..3], ["heart strap", "Polar H10", "look again"], "the heading names the page, and the row says what Select does");
    let none = |scan| compose_picker(&Picker::window(&[], 0, scan), look());
    assert_eq!((words(&none(PickerScan::Looking)), answers(&none(PickerScan::Looking))), (vec!["heart strap", "looking", "wear or wake it"], [false, false]));
    assert_eq!((words(&none(PickerScan::Done))[1..].to_vec(), answers(&none(PickerScan::Done))), (vec!["none found", "look again"], [true, false]));
}

/// Under the row chosen, in the list and on the chosen rower's page.
#[test]
fn a_refused_change_says_why() {
    let heard = [row("PM5 431337826 Row", true), row("PM5 430112233 Row", false)];
    let list = Picker { target: Target::Rower, held: true, ..Picker::window(&heard, 1, PickerScan::Done) };
    let page = ChosenPage { label: Label::new("PM5 431337826 Row"), try_again: true, selected: 1 };
    for l in BUILT_IN {
        looks(l, &mut |look_name, look| {
            for p in [list, Picker { page: Some(page), ..list }] {
                let shown = compose_picker(&p, look);
                assert_eq!(words(&shown)[2], "not during a row", "{look_name}");
                // The name beside it may be cut.
                check(look_name, &shown.0, look);
            }
        });
    }
}

/// A name or an address too long for one line has the second too; the chosen one's page has one
/// line, for its number, the whole of it, or what of it fits.
#[test]
fn a_long_name_or_an_address_is_whole_under_the_cursor() {
    for (label, parts, one) in [
        ("C0:DE:C0:DE:88:D8", ["C0:DE:C0:", "DE:88:D8"], "DE:88:D8"),
        ("Suunto Smart Sensor", ["Suunto Smart", "Sensor"], "Suunto Smart"),
        ("Decathlon Dual HR", ["Decathlon Dual", "HR"], "Decathlon Dual"),
        ("Heart Rate Sensor 12", ["Heart Rate", "Sensor 12"], "12"),
        ("Heart Strap XL", ["Heart Strap", "XL"], "Heart Strap XL"),
        ("HeartRateMonitor", ["HeartRat", "eMonitor"], "HeartRateMonit..."),
    ] {
        assert_eq!(words(&compose_picker(&Picker::window(&[row(label, false)], 0, PickerScan::Done), look()))[1..3], parts);
        let page = ChosenPage { label: Label::new(label), try_again: false, selected: 0 };
        let page = compose_picker(&Picker { page: Some(page), ..Picker::window(&[row(label, true)], 0, PickerScan::Done) }, look());
        assert_eq!((words(&page)[1..].to_vec(), page.1 == 0), (vec!["forget it", one], !one.ends_with("...")));
    }
}

/// The window keeps the cursor in view with a row before it where there is one, and fills itself
/// from the end of the list.
#[test]
fn the_window_keeps_the_cursor_in_view() {
    let row = |n: u8| row(&format!("strap {n}"), false);
    let all: Vec<_> = (0..6).map(row).collect();
    for (selected, first, at) in [(0, 0, 0), (1, 0, 1), (2, 1, 1), (4, 3, 1), (5, 3, 2)] {
        let p = Picker::window(&all, selected, PickerScan::Done);
        assert_eq!(p.rows, [Some(row(first)), Some(row(first + 1)), Some(row(first + 2))], "{selected}");
        assert_eq!(p.selected, at, "{selected}");
    }
    let p = Picker::window(&all[..2], 1, PickerScan::Done);
    assert_eq!((p.rows, p.selected), ([Some(row(0)), Some(row(1)), None], 1));
}

#[test]
fn a_label_is_printable_ascii_cut_to_its_bytes() {
    assert_eq!(Label::new("Polar H10 é").as_str(), "Polar H10 ??");
    assert_eq!(Label::new(&"a".repeat(30)).as_str().len(), wrist_display::glass::pages::LABEL_BYTES);
}

#[test]
fn the_system_pages_and_the_restart_keep_the_layout() {
    for l in BUILT_IN {
        looks(l, &mut |name, look| {
            for wear in WearOrientation::ALL {
                whole(&format!("{wear:?}, {name}"), compose_system(wear, look), look);
            }
            for build in ["5784ec72019b", "5784ec72019b-dirty", "888888888888-dirty"] {
                for crc in [None, Some(0x8888_8888), Some(0xDDDD_DDDD)] {
                    whole(&format!("{build} {crc:?}, {name}"), compose_about(&About { version: "100.100.100", build, crc }, look), look);
                }
            }
            // A feature build outside the recipe.
            whole(name, compose_about(&About { version: "0.3.0+ble.local", build: "5784ec72019b", crc: None }, look), look);
            for r in (0..=9).map(Restart::In).chain([Restart::Now]) {
                for rotation in [Rotation::Upright, Rotation::Half] {
                    let (glass, short) = compose_restart(r, rotation, look);
                    assert_eq!(short, 0, "{r:?} is cut, {name}");
                    assert!(glass.fills().iter().all(Option::is_none), "nothing competes with it");
                }
            }
        });
    }
    let about = compose_about(&About { version: "0.8.0", build: "5784ec72019b-dirty", crc: Some(0x0BAD_F00D) }, look());
    assert_eq!(words(&about), ["about", "0.8.0", "CRC 0BADF00D", "wrist-rs", "5784EC72019B", "DIRTY"]);
    let long = About { version: "0.10.0-rc.10+20261026.5784ec72019b", build: "a-name-longer-than-1", crc: None };
    assert_ne!(compose_about(&long, look()).1, 0, "a version too long says so");
}

#[test]
fn repainting_from_page_to_page_leaves_what_a_whole_render_draws() {
    let white = Scheme::ALL[0].white();
    let mut frames = Vec::new();
    for (scheme, side) in [(*Scheme::ALL[0], SIDES[0]), (white, SIDES[1])] {
        let look = Look { scheme, side, locale: &EN_GB, under: false, large: false };
        frames.extend(session().into_iter().map(|s| compose_sensor(&Sensor::of(&core(s)), AT, look).0));
        frames.extend(alarm_pages(Alarm { at: 425, on: true, days: Days::ONCE }, look).into_iter().map(|p| p.0));
        frames.extend(phones().map(|phone| compose_bluetooth(&Bluetooth { phone, ..LINKED }, OnBluetooth::Rows(0), look).0));
        frames.extend([1, 999_999].map(|n| compose_bluetooth(&asking(Ask::Compare(SixDigits::from_low_digits(n))), OnBluetooth::Asks(Ask::Compare(SixDigits::from_low_digits(n))), look).0));
        frames.extend(WearOrientation::ALL.map(|w| compose_system(w, look).0));
        frames.extend([Restart::In(7), Restart::In(1), Restart::Now].map(|r| compose_restart(r, Rotation::Upright, look).0));
    }
    repaints(&frames);
}

/// A strap gone quiet with the sensor page left up: the reading's age is shown, and redrawn, only
/// until the reading is hidden, however long the page stays up.
#[test]
fn a_quiet_straps_age_is_redrawn_for_under_half_a_minute() {
    use wrist_ble::policy::goals::Power;
    use wrist_ble::policy::peripheral::{Ctx, Event, Peripheral, Stage};
    use wrist_ble::policy::profile::{Contact, Reading, HEART_RATE};
    use wrist_ble::policy::status::{peer_state, HIDE_AFTER};
    use wrist_ble::{AddrKind, BdAddr, ConnHandle, PeerAddr};

    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    let c = Ctx { profile: &HEART_RATE, peer, power: Power::Battery, workout: false, radio: true };
    let link = ConnHandle::new(1);
    let mut p = [Event::Want, Event::LinkUp(link), Event::Discovered(true), Event::Subscribed(true)]
        .into_iter()
        .fold(Peripheral::default(), |p, e| p.step(&c, Instant(0), e));
    let page = |p: &Peripheral, now: Instant| {
        let mut peers = [None; MAX_PERIPHERALS];
        peers[0] = Some(PeerStatus { kind: Kind::HeartRate, unit: "bpm", state: peer_state(p, &HEART_RATE, now) });
        Sensor::of(&Core { radio: RadioStatus::Ok, phone: PhoneStatus::Connected, peers, links: [None; 2], plan: PlanHealth::Ok, drift: Millis(0), pairing: wrist_ble::policy::status::Admission::Locked })
    };
    let quiet_from = 60_000;
    let (mut shown, mut redraws, mut ages) = (page(&p, Instant(0)), 0, Vec::new());
    for ms in (100..quiet_from + 10 * 60_000).step_by(100) {
        let now = Instant(ms);
        p = if ms < quiet_from && ms % 1_000 == 0 {
            p.step(&c, now, Event::Reading(Reading { value: 60 + (ms / 1_000 % 2) as u16, contact: Contact::Detected }))
        } else {
            p.step(&c, now, Event::Tick)
        };
        // The strap is gone: the chip ends the drop at once, and takes each attempt, which fails.
        if let Stage::Dropping { link, .. } = p.stage {
            p = p.step(&c, now, Event::LinkDown(link, wrist_ble::Reason::CONN_TERMINATED_BY_LOCAL_HOST));
        }
        if matches!(p.stage, Stage::Seeking { since, .. } if since == now) {
            p = p.step(&c, now, Event::Attempting);
        }
        if ms % 1_000 != 0 {
            continue;
        }
        let next = page(&p, now);
        if next != shown && ms > quiet_from {
            redraws += 1;
            ages.extend(next.reading.and_then(|r| r.stale_s));
        }
        shown = next;
    }
    let hide = HIDE_AFTER.0 / 1_000;
    assert!(ages.iter().all(|&s| s <= hide), "{ages:?}");
    assert!(ages.len() < 30, "{} age redraws: {ages:?}", ages.len());
    // The rest are the strap's state changing: reconnecting, each attempt, stopped.
    assert!(redraws < ages.len() + 15, "{redraws} redraws, {} of them ages", ages.len());
}

#[test]
fn every_page_is_drawn_as_it_was_last_seen() {
    pinned("pages", shown::shown());
}
