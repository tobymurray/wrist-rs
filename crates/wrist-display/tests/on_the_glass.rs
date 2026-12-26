#![allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]

use core::num::NonZeroU8;

use inscribed_disc::audit::off_glass;
use inscribed_disc::{Abgr2222, Clip, Surface};
use wrist_ble::policy::phone::Ask;
use wrist_logic::alarm_editor::{Choice, Draft, Field, ListRow, Rows, View};
use wrist_logic::time::alarms::{Alarm, Alarms, Days};
use wrist_display::glass::pages::{
    compose, compose_about, compose_alarm_editor, compose_alarms, compose_bluetooth, compose_bluetooth_withheld, compose_picker, compose_restart, compose_sensor, compose_sports, compose_system, compose_workout, render, About, Bluetooth, Clock, Date, Faces, Admission, KeyNotice, WindowEnd, Label, Picker,
    ChosenPage, PickerRow, PickerScan, Recording, Restart, Short, Status, System, Workout,
    ATKINSON, EN_GB,
    POPPINS,
};
use wrist_ble::policy::chip::FaultCause;
use wrist_ble::policy::peripheral::StopReason;
use wrist_ble::policy::plan::{Conflict, PlanHealth};
use wrist_ble::policy::profile::Kind;
use wrist_ble::policy::status::{PeerState, PeerStatus, PhoneStatus, RadioStatus, Status as CoreStatus, Unreachable};
use wrist_ble::Millis;
use wrist_logic::pages::Withheld;
use wrist_display::glass::peers::{Row, Sensor};
use wrist_display::glass::symbols::{Mark, Shape};
use wrist_display::glass::text::{Glass, Placed, Tint};
use wrist_display::glass::{ring, HEIGHT, MARGIN, RING_INSET, RING_STROKE, WIDTH};
use wrist_display::panel::Rotation;
use wrist_logic::pages::Kind as Sport;
use wrist_logic::wear::{PhysicalButton, WearOrientation};
use wrist_logic::gnss::{Band, Gps, State as Gnss};
use wrist_logic::workout::Refusal;

const W: usize = WIDTH as usize;
const H: usize = HEIGHT as usize;
const WI: i32 = WIDTH as i32;
const HI: i32 = HEIGHT as i32;
const BLACK: u8 = 0;
const FAMILIES: [&Faces; 2] = [&POPPINS, &ATKINSON];

fn cases() -> Vec<(&'static str, Status)> {
    vec![
        (
            "max",
            Status {
                clock: Some(Clock { h: 23, m: 59, s: 59 }),
                date: Some(Date { year: u16::MAX, month: 9, day: 30 }),
                soc_pct: Some(u8::MAX),
                alarm: Some(Clock { h: 23, m: 59, s: 0 }),
                ringing: false,
                missed: false,
                see_bluetooth: false,
                row: Row::default(),
                recording: true,
                route: Some(Gnss::Lost { s: u32::MAX }),
            },
        ),
        (
            "min",
            Status {
                clock: Some(Clock { h: 0, m: 0, s: 0 }),
                date: Some(Date { year: 0, month: 13, day: 0 }),
                soc_pct: Some(0),
                alarm: Some(Clock { h: 0, m: 0, s: 0 }),
                ringing: false,
                missed: false,
                see_bluetooth: false,
                row: Row::default(),
                recording: false,
                route: None,
            },
        ),
        ("none", Status::default()),
        ("typical", typical()),
        (
            "wed-30-sept",
            Status {
                clock: Some(Clock { h: 23, m: 59, s: 0 }),
                date: Some(Date { year: 2026, month: 9, day: 30 }),
                soc_pct: Some(100),
                ..Status::default()
            },
        ),
        ("alarm", Status { alarm: Some(Clock { h: 7, m: 0, s: 0 }), ..typical() }),
        ("ringing", Status { alarm: Some(Clock { h: 7, m: 0, s: 0 }), ringing: true, ..typical() }),
        ("missed", Status { alarm: Some(Clock { h: 7, m: 0, s: 0 }), missed: true, ..typical() }),
        ("see-bluetooth", Status { alarm: Some(Clock { h: 23, m: 59, s: 0 }), missed: true, see_bluetooth: true, ..typical() }),
        ("recording", Status { recording: true, ..typical() }),
        ("recording-starting", Status { recording: true, route: Some(Gnss::Starting), ..typical() }),
        ("recording-fixed", Status { recording: true, route: Some(Gnss::Fixed { sats: NonZeroU8::new(12) }), ..typical() }),
    ]
}

fn typical() -> Status {
    Status {
        clock: Some(Clock { h: 16, m: 27, s: 33 }),
        date: Some(Date { year: 2026, month: 10, day: 17 }),
        soc_pct: Some(100),
        ..Status::default()
    }
}

/// Every page at its extremes in both typefaces: the face's cases, then the other pages'.
fn every_page() -> Vec<(String, (Glass, Short))> {
    FAMILIES.iter().flat_map(|f| pages(f).into_iter().map(|(name, g)| (format!("{}/{name}", f.name), g))).collect()
}

/// 06:30 on weekdays, 09:00 at weekends, 13:20 once and off, 22:45 every day.
fn alarms() -> Alarms {
    let mut all = Alarms::new();
    for (h, m, on, days) in [(6, 30, true, Days::WEEKDAYS), (9, 0, true, Days::WEEKENDS), (13, 20, false, Days::ONCE), (22, 45, true, Days::EVERY_DAY)] {
        all.set(Alarm { on, ..Alarm::new(h, m, days).unwrap() });
    }
    all
}

fn alarm_pages(faces: &Faces) -> Vec<(&'static str, (Glass, Short))> {
    let all = alarms();
    let draft = |of, at, days, field| View::Setting(Draft { of, at, days, field });
    let mut pages = vec![
        ("none", compose_alarms(&Rows::default(), &EN_GB, faces)),
        ("page", compose_alarms(&Rows::overview(&all, Some(540)), &EN_GB, faces)),
    ];
    for (name, view) in [
        ("list-new", View::List(Rows::list(&all, ListRow::New), None)),
        ("list-next", View::List(Rows::list(&all, ListRow::At(540)), Some(9 * 60 + 25))),
        ("list-off", View::List(Rows::list(&all, ListRow::At(800)), None)),
        ("chosen", View::Chosen(all.get(390).unwrap(), Choice::Turn)),
        ("chosen-off", View::Chosen(all.get(800).unwrap(), Choice::Delete)),
        ("hour", draft(None, 420, Days::ONCE, Field::Hour)),
        ("minute", draft(None, 450, Days::ONCE, Field::Minute)),
        ("days", draft(Some(390), 450, Days::WEEKDAYS, Field::Days)),
    ] {
        pages.push((name, compose_alarm_editor(&view, &EN_GB, faces)));
    }
    pages
}

#[test]
fn the_alarm_pages_read_as_meant() {
    for faces in FAMILIES {
        let expect: [(&str, &[&str]); 10] = [
            ("none", &["ALARMS", "none set", "Select adds one"]),
            ("page", &["ALARMS", "06:30 Mon-Fri", "09:00 Sat-Sun", "13:20 off", "Select sets them"]),
            ("list-new", &["ALARMS", "> + new alarm", "06:30 Mon-Fri", "09:00 Sat-Sun", "Select chooses"]),
            ("list-next", &["ALARMS", "06:30 Mon-Fri", "> 09:00 Sat-Sun", "13:20 off", "in 9 h 25 min"]),
            ("list-off", &["ALARMS", "09:00 Sat-Sun", "> 13:20 off", "22:45 every day", "Select chooses"]),
            ("chosen", &["06:30", "> turn off", "edit", "delete", "Select chooses"]),
            ("chosen-off", &["13:20", "turn on", "edit", "> delete", "Select chooses"]),
            ("hour", &["NEW ALARM", "07:00", "once", "Select: next"]),
            ("minute", &["NEW ALARM", "07:30", "once", "hold: 1 min"]),
            ("days", &["EDIT ALARM", "07:30", "Mon-Fri", "Select saves"]),
        ];
        for ((name, (glass, short)), (expected, lines)) in alarm_pages(faces).into_iter().zip(expect) {
            assert_eq!((name, texts(&glass).as_slice()), (expected, lines));
            assert_eq!(short, 0, "{name}");
        }
    }
}

#[test]
fn the_next_alarm_and_the_field_being_set_stand_out() {
    let faces = FAMILIES[0];
    let all = alarm_pages(faces);
    for (name, lit) in [
        ("page", vec!["ALARMS", "09:00Sat-Sun", "Selectsetsthem"]),
        ("hour", vec!["NEWALARM", "07", "Select:next"]),
        ("minute", vec!["NEWALARM", "30", "hold:1min"]),
        ("days", vec!["EDITALARM", "Mon-Fri", "Selectsaves"]),
    ] {
        let (_, (glass, _)) = all.iter().find(|(n, _)| *n == name).unwrap();
        let shown: Vec<String> = glass.lines().map(|l| l.glyphs().filter(|g| g.tint == Tint::Ink && g.ch != ' ').map(|g| g.ch).collect()).filter(|l: &String| !l.is_empty()).collect();
        assert_eq!(shown, lit, "{name}");
    }
}

#[test]
fn the_wait_for_an_alarm_is_in_its_two_largest_units() {
    for (minutes, words) in [(59, "in 59 min"), (60, "in 1 h 0 min"), (1439, "in 23 h 59 min"), (1440, "in 1 d 0 h"), (2 * 1440 + 3 * 60 + 5, "in 2 d 3 h")] {
        let (glass, _) = compose_alarm_editor(&View::List(Rows::default(), Some(minutes)), &EN_GB, FAMILIES[0]);
        assert_eq!(texts(&glass).last(), Some(&words));
    }
}

fn pages(faces: &Faces) -> Vec<(String, (Glass, Short))> {
    let mut all: Vec<_> =
        cases().into_iter().map(|(name, s)| (format!("face-{name}"), compose(&s, &EN_GB, faces))).collect();
    let abouts = [
        ("release", About { version: "0.1.0", build: "5784ec72019b", crc: Some(0xFDEE_7BC0) }),
        ("dirty", About { version: "0.1.0", build: "5784ec72019b-dirty", crc: Some(0xFDEE_7BC0) }),
        ("variant", About { version: "0.1.0+ble.local", build: "5784ec72019b", crc: Some(0xFDEE_7BC0) }),
        ("widest", About { version: "100.100.100", build: "a-name-longer-than-1", crc: None }),
        ("long-version", About { version: LONG_VERSION, build: "5784ec72019b", crc: None }),
        ("long-build", About { version: "0.1.0", build: "a-name-longer-than-two-lines-of-the-page", crc: None }),
    ];
    for (name, a) in abouts {
        all.push((format!("about-{name}"), compose_about(&a, &EN_GB, faces)));
    }
    all.extend(system_pages(faces));
    for sport in Sport::ALL {
        all.push((format!("sports-{}", sport.word()), compose_sports(sport, &EN_GB, faces)));
    }
    for (name, page) in alarm_pages(faces) {
        all.push((format!("alarms-{name}"), page));
    }
    for (name, r) in [("restart-in-3", Restart::In(3)), ("restart-in-max", Restart::In(u8::MAX)), ("restart-now", Restart::Now)] {
        all.push((name.to_owned(), compose_restart(r, Rotation::Upright, &EN_GB, faces)));
    }
    all.push(("restart-now-turned".to_owned(), compose_restart(Restart::Now, Rotation::Half, &EN_GB, faces)));
    for (name, state) in peer_states() {
        for (phone_name, phone) in [("connected", PhoneStatus::Connected), ("discoverable", PhoneStatus::Discoverable { interval_ms: Some(995) })] {
            let core = core(phone, Some(state));
            all.push((format!("face-{phone_name}-{name}"), compose(&Status { row: Row::of(&core), ..typical() }, &EN_GB, faces)));
        }
        let core = core(PhoneStatus::Connected, Some(state));
        all.push((format!("sensor-{name}"), compose_sensor(&Sensor::of(&core), &EN_GB, faces)));
        for (what, recording) in workouts() {
            all.push((format!("workout-{what}-{name}"), compose_workout(&Workout::of(&Sensor::of(&core), recording), &EN_GB, faces)));
        }
    }
    for (strap, sensor) in [("none", Sensor::NONE), ("radio-off", Sensor::of(&core(PhoneStatus::Off, Some(PeerState::Connecting))))] {
        for (what, recording) in workouts() {
            let w = Workout::of(&sensor, recording);
            all.push((format!("workout-{what}-{strap}"), compose_workout(&w, &EN_GB, faces)));
            if matches!(recording, Recording::Ready { .. }) {
                all.push((format!("workout-{what}-{strap}-unarchived"), compose_workout(&w.with_unarchived(true), &EN_GB, faces)));
            }
        }
    }
    let wanted = core(PhoneStatus::Off, Some(PeerState::Connecting));
    all.push(("sensor-radio-off".into(), compose_sensor(&Sensor::of(&wanted), &EN_GB, faces)));
    let none = core(PhoneStatus::Connected, None);
    all.push(("sensor-none".into(), compose_sensor(&Sensor::of(&none), &EN_GB, faces)));
    for (name, phone) in [
        ("securing", PhoneStatus::Securing),
        ("fault", PhoneStatus::Fault { cause: FaultCause::StartFailed, retry_at: wrist_ble::Instant(0) }),
        ("unreachable", PhoneStatus::Unreachable { reason: Unreachable::Starting, since: Millis(4_000) }),
    ] {
        all.push((format!("face-{name}"), compose(&Status { row: Row::of(&core(phone, None)), ..typical() }, &EN_GB, faces)));
    }
    let polar = PickerRow::Sensor { label: Label::new("Polar H10 A1B2C3D4"), chosen: false };
    let chosen = PickerRow::Sensor { label: Label::new("HR-SIM"), chosen: true };
    let bare = PickerRow::Sensor { label: Label::new("DC:A6:32:01:02:03"), chosen: false };
    let pickers = [
        ("looking", Picker::window(&[], 0, PickerScan::Looking)),
        ("none-found", Picker::window(&[], 0, PickerScan::Done)),
        ("refused", Picker::window(&[], 0, PickerScan::Refused)),
        ("looking-one", Picker::window(&[polar], 0, PickerScan::Looking)),
        ("chosen", Picker::window(&[chosen, polar, bare], 0, PickerScan::Looking)),
        ("other", Picker::window(&[chosen, polar, bare], 1, PickerScan::Done)),
    ];
    let page = |try_again, selected| ChosenPage { label: Label::new("Polar H10 A1B2C3D4"), try_again, selected };
    let pickers = pickers.into_iter().chain([
        ("chosen-page", Picker { page: Some(page(true, 0)), ..Picker::window(&[chosen], 0, PickerScan::Done) }),
        ("chosen-page-forget", Picker { page: Some(page(true, 1)), ..Picker::window(&[chosen], 0, PickerScan::Done) }),
        ("chosen-page-sought", Picker { page: Some(page(false, 0)), ..Picker::window(&[chosen], 0, PickerScan::Done) }),
    ]);
    for (name, p) in pickers.chain(held_pickers()) {
        all.push((format!("picker-{name}"), compose_picker(&p, &EN_GB, faces)));
    }
    let asked = [Ask::Compare(wrist_ble::SixDigits::from_low_digits(888_888)), Ask::Passkey(wrist_ble::SixDigits::from_low_digits(0))].map(|a| PhoneStatus::Pairing { ask: Some(a), left: Millis(9_000) });
    for phone in phones().into_iter().chain(asked) {
        for (key, suffix) in [(None, ""), (Some(KeyNotice::OldKey), "-old-key"), (Some(KeyNotice::LostBond), "-lost-bond")] {
            let retry = Some(LATE);
            let bt = Bluetooth { phone, bonded: Some(u8::MAX), key, retry, pairing: Admission::Open };
            all.push((format!("bluetooth-{phone:?}{suffix}"), compose_bluetooth(&bt, &EN_GB, faces)));
            for why in [Withheld::Finishing, Withheld::Over] {
                all.push((format!("bluetooth-{why:?}-{phone:?}{suffix}"), compose_bluetooth_withheld(&bt, why, &EN_GB, faces)));
            }
        }
        for (pairing, suffix) in [(Admission::Locked, "locked"), (Admission::Until(WindowEnd::At(LATE)), "pair-by"), (Admission::Until(WindowEnd::ClockUnset), "pairing-open")] {
            let bt = Bluetooth { phone, bonded: Some(u8::MAX), key: None, retry: None, pairing };
            all.push((format!("bluetooth-{phone:?}-{suffix}"), compose_bluetooth(&bt, &EN_GB, faces)));
        }
    }
    all
}

/// The rower's picker with a change refused, on the list and on the chosen rower's page.
fn held_pickers() -> [(&'static str, Picker); 2] {
    let pm5 = |label, chosen| PickerRow::Sensor { label: Label::new(label), chosen };
    let rows = [pm5("PM5 431337826 Row", true), pm5("PM5 430112233 Row", false)];
    let page = ChosenPage { label: Label::new("PM5 431337826 Row"), try_again: true, selected: 1 };
    let held = |selected, page| Picker {
        target: wrist_logic::pages::Target::Rower,
        page,
        held: true,
        ..Picker::window(&rows, selected, PickerScan::Done)
    };
    [("rower-held", held(1, None)), ("rower-held-forget", held(0, Some(page)))]
}

/// The longest recording the pages are drawn for.
const LONGEST_S: u32 = 99 * 3600 + 59 * 60 + 59;

/// The system page for every wear, without the receiver and with each band, chosen or to come.
fn system_pages(faces: &Faces) -> Vec<(String, (Glass, Short))> {
    let gps = Band::ALL.into_iter().flat_map(|chosen| [None, Some(chosen.other())].map(|tracking| Some(Gps { chosen, tracking })));
    let gps = [None].into_iter().chain(gps);
    let mut all = Vec::new();
    for wear in WearOrientation::ALL {
        for gps in gps.clone() {
            let name = match gps {
                None => format!("system-{}", wear.name()),
                Some(g) => format!("system-{}-{}{}", wear.name(), g.chosen.name(), if g.later() { "-next" } else { "" }),
            };
            all.push((name, compose_system(&System { wear, gps }, &EN_GB, faces)));
        }
    }
    all
}

/// Each receiver state at its narrowest and widest, its times widest under an hour and at the
/// longest recording.
fn gnss_extremes() -> [Gnss; 10] {
    [
        Gnss::Starting,
        Gnss::Searching { s: 0 },
        Gnss::Searching { s: 3_599 },
        Gnss::Searching { s: LONGEST_S },
        Gnss::Fixed { sats: None },
        Gnss::Fixed { sats: NonZeroU8::new(1) },
        Gnss::Fixed { sats: NonZeroU8::new(u8::MAX) },
        Gnss::Lost { s: 3_599 },
        Gnss::Lost { s: LONGEST_S },
        Gnss::Silent,
    ]
}

const LATE: wrist_display::l10n::Clock = wrist_display::l10n::Clock { h: 23, m: 59, s: 0 };

/// The workout page's extremes: every refusal, the widest room and recording, the stop's
/// question, and a start's warnings.
fn workouts() -> Vec<(String, Recording)> {
    let mut all = vec![("ready-unmounted".to_owned(), Recording::Ready { room_s: None, refused: None, route: None })];
    for refused in [None, Some(Refusal::Clock), Some(Refusal::Log)] {
        all.push((format!("ready-{refused:?}"), Recording::Ready { room_s: Some(99 * 3600 + 59 * 60), refused, route: None }));
    }
    for (elapsed_s, laps) in [(0, 0), (1, 1), (LONGEST_S, 9_999)] {
        all.push((format!("running-{elapsed_s}-{laps}"), Recording::Running { elapsed_s, laps, confirm: false, route: None }));
    }
    for route in gnss_extremes() {
        for (elapsed_s, laps) in [(0, 0), (LONGEST_S, 9_999)] {
            all.push((format!("running-{elapsed_s}-{laps}-{route:?}"), Recording::Running { elapsed_s, laps, confirm: false, route: Some(route) }));
        }
    }
    all.push(("confirm".to_owned(), Recording::Running { elapsed_s: 1, laps: 1, confirm: true, route: None }));
    all.push(("confirm-route".to_owned(), Recording::Running { elapsed_s: 1, laps: 1, confirm: true, route: Some(Gnss::Fixed { sats: NonZeroU8::new(8) }) }));
    for route in [false, true] {
        for refused in [None, Some(Refusal::Clock), Some(Refusal::Log)] {
            all.push((format!("ready-route-{route}-{refused:?}"), Recording::Ready { room_s: Some(99 * 3600 + 59 * 60), refused, route: Some(route) }));
        }
        all.push((format!("ready-route-{route}-unmounted"), Recording::Ready { room_s: None, refused: None, route: Some(route) }));
    }
    for left in [0, 4, 888] {
        all.push((format!("warning-{left}"), Recording::Warning { left }));
    }
    all
}

/// One phone status for each word the Bluetooth page has for it, and so each look of its rune.
fn phones() -> [PhoneStatus; 9] {
    [
        PhoneStatus::Off,
        PhoneStatus::Unreachable { reason: Unreachable::Starting, since: Millis(0) },
        PhoneStatus::Unreachable { reason: Unreachable::Busy(Conflict::Scan), since: Millis(0) },
        PhoneStatus::Discoverable { interval_ms: None },
        PhoneStatus::Securing,
        PhoneStatus::Unsecured { since: Millis(9_000) },
        PhoneStatus::Pairing { ask: None, left: Millis(9_000) },
        PhoneStatus::Connected,
        PhoneStatus::Fault { cause: FaultCause::StartFailed, retry_at: wrist_ble::Instant(0) },
    ]
}

/// Every kind of peripheral status, at its widest.
fn peer_states() -> Vec<(&'static str, PeerState)> {
    let s = Millis::secs;
    vec![
        ("finding", PeerState::Finding { slow: false, since: s(12) }),
        ("finding-slow", PeerState::Finding { slow: true, since: s(12) }),
        ("connecting", PeerState::Connecting),
        ("live", PeerState::Live { value: 188, age: Millis(800), current: true }),
        ("live-stale", PeerState::Live { value: 188, age: Millis(4_900), current: false }),
        ("unstable", PeerState::Unstable { value: Some(188), age: Millis(800), current: true }),
        ("unstable-stale", PeerState::Unstable { value: Some(188), age: s(28), current: false }),
        ("unstable-none", PeerState::Unstable { value: None, age: s(40), current: false }),
        ("idle", PeerState::Idle),
        ("no-contact", PeerState::NoContact),
        ("quiet", PeerState::Quiet { value: Some(188), age: s(28) }),
        ("quiet-none", PeerState::Quiet { value: None, age: s(28) }),
        ("reconnecting", PeerState::Reconnecting { since: s(12), attempts: u16::MAX }),
        ("rechecking", PeerState::Rechecking { left: Some(s(9)) }),
        ("not-found", PeerState::Stopped(StopReason::NotFound)),
        ("kept-dropping", PeerState::Stopped(StopReason::KeptDropping)),
        ("pairing-failed", PeerState::Stopped(StopReason::PairingFailed)),
        ("busy", PeerState::Busy(Conflict::Transfer)),
        ("incompatible", PeerState::Incompatible),
    ]
}

/// The core's status with `phone` and, if any, one heart-rate strap in `peer`.
fn core(phone: PhoneStatus, peer: Option<PeerState>) -> CoreStatus {
    let mut peers = [None; 3];
    peers[0] = peer.map(|state| PeerStatus { kind: Kind::HeartRate, unit: "bpm", state });
    CoreStatus { radio: if phone == PhoneStatus::Off { RadioStatus::Off } else { RadioStatus::Ok }, phone, links: [None; 2], peers, plan: PlanHealth::Ok, drift: Millis(0), pairing: wrist_ble::policy::status::Admission::Locked }
}

fn text_frame(glass: &Glass, clip: Clip) -> Vec<u8> {
    let mut fb = vec![BLACK; W * H];
    let mut surface = match clip {
        Clip::Disc => Surface::<Abgr2222>::round(&mut fb, WIDTH, HEIGHT),
        Clip::Rect => Surface::<Abgr2222>::rect(&mut fb, WIDTH, HEIGHT),
    }
    .unwrap();
    glass.draw_with(&mut surface, Abgr2222::WHITE);
    fb
}

fn texts(glass: &Glass) -> Vec<&str> {
    glass.lines().map(Placed::text).collect()
}

const LONG_VERSION: &str = "0.10.0-rc.10+20261026.5784ec72019b";

#[test]
fn no_line_is_cut_short_at_any_extreme() {
    for (name, (glass, short)) in every_page().into_iter().filter(|(n, _)| !n.contains("/about-long")) {
        assert_eq!(short, 0, "{name}: lines {short:#010b} did not fit: {:?}", texts(&glass));
    }
}

#[test]
fn lines_do_not_overlap() {
    for (name, (glass, _)) in every_page() {
        let mut bands: Vec<_> = glass.lines().map(Placed::ink_rows).filter(|r| !r.is_empty()).collect();
        bands.sort_unstable_by_key(|r| r.start);
        for pair in bands.windows(2) {
            assert!(pair[0].end <= pair[1].start, "{name}: lines overlap: {bands:?}");
        }
    }
}

#[test]
fn the_face_is_centred() {
    for faces in FAMILIES {
        let (glass, _) = compose(&typical(), &EN_GB, faces);
        let top = glass.lines().map(|l| l.ink_rows().start).min().unwrap();
        let bottom = glass.lines().map(|l| l.ink_rows().end).max().unwrap();
        assert!((top - (HI - bottom)).abs() <= 2, "{}: rows {top} to {bottom} are off centre", faces.name);
    }
}

#[test]
fn unclipped_text_is_inside_the_ring() {
    let inside_ring = RING_INSET + i32::try_from(RING_STROKE).unwrap();
    assert!(MARGIN >= inside_ring);
    for (name, (glass, _)) in every_page() {
        let fb = text_frame(&glass, Clip::Rect);
        let off: Vec<_> = off_glass(&fb, WI, HI, inside_ring, BLACK).collect();
        assert!(off.is_empty(), "{name}: {} glyph pixels under the ring or off the glass, first at {:?}", off.len(), off[0]);
    }
}

#[test]
fn the_disc_clip_drops_no_glyph_pixel() {
    for (name, (glass, _)) in every_page() {
        assert!(text_frame(&glass, Clip::Disc) == text_frame(&glass, Clip::Rect), "{name}: glyph pixels lost to the clip");
    }
}

#[test]
fn the_ring_is_on_the_glass() {
    let mut fb = vec![BLACK; W * H];
    let mut surface = Surface::<Abgr2222>::rect(&mut fb, WIDTH, HEIGHT).unwrap();
    ring(&mut surface);
    assert_eq!(off_glass(&fb, WI, HI, 0, BLACK).count(), 0);
    assert!(fb.iter().any(|&b| b != BLACK), "the ring drew nothing");
}

#[test]
fn the_stepwise_render_is_the_same_frame() {
    for (name, (glass, _)) in every_page() {
        let mut whole = vec![BLACK; W * H];
        assert!(render(&mut whole, &glass));
        let mut steps = vec![BLACK; W * H];
        assert!(wrist_display::glass::pages::backdrop(&mut steps, glass.switch()));
        for i in 0..glass.len() {
            assert!(wrist_display::glass::pages::draw_line(&mut steps, &glass, i));
        }
        assert!(whole == steps, "{name}: the stepwise frame differs");
        let mut strips = vec![0xA5; W * H];
        let scene = wrist_display::glass::scene::Scene::of(&glass);
        for x in (0..WI).step_by(9) {
            assert!(wrist_display::glass::pages::repaint(&mut strips, &scene, None, x..x + 9, glass.switch()));
        }
        assert!(whole == strips, "{name}: the frame repainted in strips differs");
    }
}

#[test]
fn the_background_painted_box_by_box_is_the_background() {
    let mut whole = vec![0x5A; W * H];
    assert!(wrist_display::glass::pages::background(&mut whole));
    for (bw, bh) in [(1, 1), (7, 30), (16, 240), (61, 13), (240, 1), (240, 240)] {
        let mut boxes = vec![0xA5; W * H];
        for y in (-5..HI).step_by(bh) {
            for x in (-3..WI).step_by(bw) {
                let (w, h) = (i32::try_from(bw).unwrap(), i32::try_from(bh).unwrap());
                wrist_display::glass::pages::background_in(&mut boxes, y..y + h, x..x + w);
            }
        }
        assert!(whole == boxes, "boxes of {bw} x {bh}");
    }
}

#[test]
fn a_wrong_sized_buffer_draws_nothing() {
    let mut fb = vec![BLACK; 10];
    assert!(!render(&mut fb, &Glass::new()));
}

#[test]
fn the_face_reads_right() {
    for faces in FAMILIES {
        let (glass, _) = compose(&typical(), &EN_GB, faces);
        assert_eq!(texts(&glass), ["Sat 17 Oct", "16:27", "100 %"]);
        let faces_used: Vec<u8> = glass.lines().map(|l| l.font.face.px).collect();
        assert_eq!(faces_used, [faces.words.face.px, faces.time.face.px, faces.words.face.px]);
        let (glass, _) = compose(&Status::default(), &EN_GB, faces);
        assert_eq!(texts(&glass), ["set time", "‒‒:‒‒", "‒‒ %"]);
        let a_second_later = Status { clock: Some(Clock { h: 16, m: 27, s: 34 }), ..typical() };
        assert_eq!(compose(&typical(), &EN_GB, faces).0, compose(&a_second_later, &EN_GB, faces).0);
        let on = Status { alarm: Some(Clock { h: 7, m: 5, s: 0 }), ..typical() };
        let (glass, _) = compose(&on, &EN_GB, faces);
        assert_eq!(texts(&glass), ["Sat 17 Oct", "16:27", "100 %", "07:05"]);
        assert_eq!(glass.lines().nth(3).unwrap().font.face.px, faces.id.face.px);
        let (glass, _) = compose(&Status { ringing: true, ..on }, &EN_GB, faces);
        assert_eq!(texts(&glass), ["ALARM", "16:27", "100 %", "07:05"]);
        let (glass, _) = compose(&Status { ringing: true, ..Status::default() }, &EN_GB, faces);
        assert_eq!(texts(&glass), ["ALARM", "‒‒:‒‒", "‒‒ %"]);
        let (glass, _) = compose(&Status { missed: true, ..on }, &EN_GB, faces);
        assert_eq!(texts(&glass), ["MISSED", "16:27", "100 %", "07:05"]);
        // A ring after a miss says so, not the miss.
        let (glass, _) = compose(&Status { ringing: true, missed: true, ..on }, &EN_GB, faces);
        assert_eq!(texts(&glass)[0], "ALARM");
        let (glass, _) = compose(&Status { see_bluetooth: true, ..on }, &EN_GB, faces);
        assert_eq!(texts(&glass), ["Sat 17 Oct", "16:27", "100 %", "see Bluetooth"]);
        let (glass, _) = compose(&Status { see_bluetooth: true, ..typical() }, &EN_GB, faces);
        assert_eq!(texts(&glass)[3], "see Bluetooth");
    }
}

#[test]
fn the_pages_read_right() {
    for faces in FAMILIES {
        let (glass, _) = compose_about(&About { version: "0.1.0", build: "5784ec72019b", crc: None }, &EN_GB, faces);
        assert_eq!(texts(&glass), ["ABOUT", "wrist-rs", "0.1.0", "5784EC72019B"]);
        assert_eq!(glass.lines().nth(3).unwrap().font.face.px, faces.id.face.px);
        for s in [3, 2, 1] {
            for rotation in [Rotation::Upright, Rotation::Half] {
                let (glass, _) = compose_restart(Restart::In(s), rotation, &EN_GB, faces);
                assert_eq!(texts(&glass), ["Restarting in", &s.to_string(), "let go to cancel"]);
                assert_eq!(glass.lines().nth(1).unwrap().font.face.px, faces.charge.face.px);
            }
        }
        for wear in WearOrientation::ALL {
            let corner = match wear.as_drawn(PhysicalButton::POWER) {
                PhysicalButton::TopRight => "top-right",
                PhysicalButton::BottomLeft => "bottom-left",
                other => panic!("{wear:?}: no hint names {other:?}"),
            };
            let (glass, short) = compose_restart(Restart::Now, Rotation::of(wear), &EN_GB, faces);
            assert_eq!(texts(&glass), ["Restarting", "for USB mode, hold", corner], "{wear:?}");
            assert_eq!(short, 0, "{wear:?}");
        }
        for (wear, words, corner) in [
            (WearOrientation::LeftWrist, "left wrist", "top-right"),
            (WearOrientation::RightWristMirrored, "right wrist", "top-left"),
            (WearOrientation::Inverted180, "upside down", "top-right"),
        ] {
            let (glass, short) = compose_system(&System { wear, gps: None }, &EN_GB, faces);
            let hint = texts(&glass)[2..].join(" ");
            assert_eq!((&texts(&glass)[..2], hint.as_str()), (&["SYSTEM", words][..], format!("press {corner} to change").as_str()), "{wear:?}");
            assert_eq!(short, 0, "{wear:?}");
            for (band, tracking, said, tint) in [
                (Band::Dual, None, "GPS L1+L5, hold Select for L1", Tint::Ink),
                (Band::L1, Some(Band::L1), "GPS L1, hold Select for L1+L5", Tint::Ink),
                (Band::Dual, Some(Band::L1), "GPS L1+L5 from next start", Tint::Amber),
                (Band::L1, Some(Band::Dual), "GPS L1 from next start", Tint::Amber),
            ] {
                let (glass, short) = compose_system(&System { wear, gps: Some(Gps { chosen: band, tracking }) }, &EN_GB, faces);
                let lines = texts(&glass);
                let gps = lines.iter().position(|l| l.starts_with("GPS")).unwrap();
                assert_eq!(lines[2..gps].join(" "), format!("press {corner} to change"), "{wear:?} {band:?}");
                assert_eq!(lines[gps..].join(" "), said, "{wear:?} {band:?}");
                assert!(glass.lines().skip(gps).all(|l| l.glyphs().all(|g| g.tint == tint)), "{wear:?} {band:?}");
                assert_eq!(short, 0, "{wear:?} {band:?}");
            }
        }
        for (sport, rows) in [
            (Sport::Cardio, ["INDOOR ROWING", "> WORKOUT", "SQUASH"]),
            (Sport::Squash, ["WORKOUT", "> SQUASH", "VOLLEYBALL"]),
            (Sport::Volleyball, ["SQUASH", "> VOLLEYBALL", "INDOOR ROWING"]),
            (Sport::Rowing, ["VOLLEYBALL", "> INDOOR ROWING", "WORKOUT"]),
        ] {
            let (glass, short) = compose_sports(sport, &EN_GB, faces);
            assert_eq!(texts(&glass), [&["SPORT"][..], &rows, &["Select chooses"]].concat(), "{sport:?}");
            assert_eq!(short, 0, "{sport:?}");
            let px: Vec<_> = glass.lines().map(|l| l.font.face.px).collect();
            let middle = if sport == Sport::Rowing { faces.id } else { faces.words };
            assert_eq!(px[1..4], [faces.id.face.px, middle.face.px, faces.id.face.px], "{sport:?}: the middle row the larger where it fits");
        }
        let (glass, _) = compose_about(&About { version: "0.1.0", build: "5784ec72019b-dirty", crc: None }, &EN_GB, faces);
        assert_eq!(texts(&glass), ["ABOUT", "wrist-rs", "0.1.0", "5784EC72019B", "DIRTY"]);
        let (glass, _) = compose_about(&About { version: "0.1.0", build: "gate-test", crc: None }, &EN_GB, faces);
        assert_eq!(texts(&glass), ["ABOUT", "wrist-rs", "0.1.0", "GATE-TEST"]);
        let (glass, _) = compose_about(&About { version: "0.1.0+ble.local", build: "5784ec72019b", crc: None }, &EN_GB, faces);
        assert_eq!(texts(&glass), ["ABOUT", "wrist-rs", "0.1.0+ble.local", "5784EC72019B"]);
        // The CRC takes the next free line.
        let (glass, _) = compose_about(&About { version: "0.1.0", build: "5784ec72019b", crc: Some(0xFDEE_7BC0) }, &EN_GB, faces);
        assert_eq!(texts(&glass), ["ABOUT", "wrist-rs", "0.1.0", "5784EC72019B", "CRC FDEE7BC0"]);
        let (glass, _) =
            compose_about(&About { version: "0.1.0", build: "5784ec72019b-dirty", crc: Some(0x0000_00A1) }, &EN_GB, faces);
        assert_eq!(texts(&glass), ["ABOUT", "wrist-rs", "0.1.0", "5784EC72019B", "DIRTY", "CRC 000000A1"]);
        assert!(glass.lines().nth(5).unwrap().ink_rows().start >= glass.lines().nth(4).unwrap().ink_rows().end);
    }
}

#[test]
fn a_version_too_long_is_cut_and_says_so() {
    for faces in FAMILIES {
        let (glass, short) = compose_about(&About { version: LONG_VERSION, build: "5784ec72019b", crc: None }, &EN_GB, faces);
        let shown = texts(&glass)[2];
        assert!(shown.len() > 5 && shown.len() < LONG_VERSION.len() && LONG_VERSION.starts_with(shown), "{shown}");
        assert_eq!(short, 1 << 2);
    }
}

#[test]
fn a_build_name_too_long_is_cut_and_says_so() {
    for faces in FAMILIES {
        let (glass, short) =
            compose_about(&About { version: "0.1.0", build: "a-name-longer-than-two-lines-of-the-page", crc: None }, &EN_GB, faces);
        let (id, suffix) = (texts(&glass)[3], texts(&glass)[4]);
        assert_eq!(id, "A-NAME-LONGE");
        assert!(suffix.len() > 5 && suffix.len() < 28 && "R-THAN-TWO-LINES-OF-THE-PAGE".starts_with(suffix), "{suffix}");
        assert_eq!(short, 1 << 4);
    }
}

#[test]
fn weekdays() {
    let wd = |year, month, day| Date { year, month, day }.weekday();
    assert_eq!(wd(2026, 10, 17), 5);
    assert_eq!(wd(2000, 1, 1), 5);
    assert_eq!(wd(2024, 2, 29), 3);
    assert_eq!(wd(1970, 1, 1), 3);
}

#[cfg(feature = "preview")]
#[test]
fn previews() {
    use inscribed_disc::preview::{to_rgba, write_png, Bezel, Options};
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("wrist-display");
    let opts = Options { scale: 2, bezel: Bezel::Fill([40, 40, 40]) };
    for (name, (glass, _)) in every_page() {
        let mut fb = vec![BLACK; W * H];
        assert!(render(&mut fb, &glass));
        let rgba = to_rgba(&fb, WIDTH, HEIGHT, opts);
        let path = dir.join(format!("{name}.png"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_png(path, &rgba, WIDTH * 2, HEIGHT * 2).unwrap();
    }
    eprintln!("previews in {}", dir.display());
}

#[test]
fn the_bluetooth_page_shows_six_digits_with_leading_zeros() {
    for ask in [Ask::Compare(wrist_ble::SixDigits::from_low_digits(42)), Ask::Passkey(wrist_ble::SixDigits::from_low_digits(42))] {
        let phone = PhoneStatus::Pairing { ask: Some(ask), left: Millis(0) };
        let (glass, _) = compose_bluetooth(&Bluetooth { phone, bonded: Some(1), key: None, retry: None, pairing: Admission::Open }, &EN_GB, &ATKINSON);
        assert!(texts(&glass).contains(&"000042"), "{:?}", texts(&glass));
    }
}

#[test]
fn the_bluetooth_page_stands_its_switch_where_the_radio_is() {
    use wrist_display::glass::switch::Switch;
    let bt = |phone| Bluetooth { phone, bonded: Some(2), key: None, retry: None, pairing: Admission::Open };
    for phone in phones() {
        let switch = match phone {
            PhoneStatus::Off => Switch::Off,
            PhoneStatus::Unreachable { reason: Unreachable::Starting, .. } => Switch::Moving,
            _ => Switch::On,
        };
        let (glass, _) = compose_bluetooth(&bt(phone), &EN_GB, &ATKINSON);
        assert_eq!(glass.switch(), Some(switch), "{phone:?}");
        assert!(texts(&glass).contains(&"2 bonded"));
    }
    let (glass, _) = compose_bluetooth(&bt(PhoneStatus::Pairing { ask: Some(Ask::Compare(wrist_ble::SixDigits::from_low_digits(1))), left: Millis(0) }), &EN_GB, &ATKINSON);
    assert_eq!(glass.switch(), None);
    assert_eq!(texts(&glass)[3..], ["select: it matches", "back: no match"]);
    let (glass, _) = compose_bluetooth(&Bluetooth { bonded: None, ..bt(PhoneStatus::Off) }, &EN_GB, &ATKINSON);
    assert!(!texts(&glass).iter().any(|t| t.contains("bonded")), "{:?}", texts(&glass));
    let rune = wrist_display::glass::symbols::symbol(Shape::Rune, Mark::Hollow);
    for (key, words) in [(KeyNotice::OldKey, "forget & pair"), (KeyNotice::LostBond, "pair again")] {
        let (glass, _) = compose_bluetooth(&Bluetooth { key: Some(key), ..bt(PhoneStatus::Discoverable { interval_ms: None }) }, &EN_GB, &ATKINSON);
        assert_eq!(texts(&glass)[1..], [format!("{rune} discoverable").as_str(), words]);
    }
}

/// A compared pairing just over, the page says so where its switch stands and is otherwise as ever;
/// one asked again shows as ever.
#[test]
fn the_bluetooth_page_says_the_pairing_is_over_in_its_switchs_place() {
    let asked = PhoneStatus::Pairing { ask: Some(Ask::Compare(wrist_ble::SixDigits::from_low_digits(1))), left: Millis(0) };
    for phone in phones().into_iter().chain([asked]) {
        let bt = Bluetooth { phone, bonded: Some(2), key: None, retry: None, pairing: Admission::Open };
        let ((settling, _), (settled, _)) = (compose_bluetooth_withheld(&bt, Withheld::Over, &EN_GB, &ATKINSON), compose_bluetooth(&bt, &EN_GB, &ATKINSON));
        assert_eq!(settling.switch(), None, "{phone:?}");
        assert_eq!(settled.switch().is_some(), phone.ask().is_none(), "{phone:?}");
        // Its pairing still under way, the page says nothing in the switch's place.
        let (finishing, _) = compose_bluetooth_withheld(&bt, Withheld::Finishing, &EN_GB, &ATKINSON);
        assert_eq!((finishing.switch(), texts(&finishing)), (None, texts(&settled)), "{phone:?}");
        let mut want = texts(&settled);
        if phone.ask().is_none() {
            want.insert(1, "pairing over");
            for faces in FAMILIES {
                let (glass, short) = compose_bluetooth_withheld(&bt, Withheld::Over, &EN_GB, faces);
                let ink = glass.lines().nth(1).unwrap().ink_rows();
                let rows = wrist_display::glass::switch::ROWS;
                assert!(short == 0 && rows.start <= ink.start && ink.end <= rows.end, "{phone:?}: {ink:?}, {short:#b}");
            }
        }
        assert_eq!(texts(&settling), want, "{phone:?}");
    }
}

/// The page's word for each phone status, beside its rune; none with the radio off.
#[test]
fn the_bluetooth_page_names_the_phones_link() {
    use wrist_display::glass::peers::phone_link;
    let words = ["off", "starting", "on", "discoverable", "connecting", "connecting", "pairing", "secure link", "failed"];
    for (phone, word) in phones().into_iter().zip(words) {
        let (glass, _) = compose_bluetooth(&Bluetooth { phone, bonded: None, key: None, retry: None, pairing: Admission::Open }, &EN_GB, &ATKINSON);
        let want = phone_link(phone).map_or(word.to_owned(), |l| format!("{} {word}", l.symbol.char()));
        assert_eq!(texts(&glass)[1], want, "{phone:?}");
    }
}

#[test]
fn no_text_runs_into_the_switch() {
    for (name, (glass, _)) in every_page().into_iter().filter(|(_, (g, _))| g.switch().is_some()) {
        for line in glass.lines() {
            let ink = line.ink_rows();
            assert!(ink.end <= wrist_display::glass::switch::ROWS.start || ink.start >= wrist_display::glass::switch::ROWS.end, "{name}: {ink:?}");
        }
    }
}

#[test]
fn the_backdrop_painted_box_by_box_is_the_backdrop() {
    use wrist_display::glass::switch::Switch;
    for switch in [Switch::On, Switch::Off, Switch::Moving] {
        let mut whole = vec![0x5A; W * H];
        assert!(wrist_display::glass::pages::backdrop(&mut whole, Some(switch)));
        for (bw, bh) in [(1, 1), (7, 30), (16, 240), (61, 13), (240, 1)] {
            let mut boxes = vec![0xA5; W * H];
            for y in (0..HI).step_by(bh) {
                for x in (0..WI).step_by(bw) {
                    wrist_display::glass::pages::backdrop_in(&mut boxes, Some(switch), y..y + bh as i32, x..x + bw as i32);
                }
            }
            assert!(whole == boxes, "{switch:?} in boxes of {bw} by {bh}");
        }
    }
}

/// A radio held after a fault says when it is tried again, in place of the count; with the clock
/// unset, the count.
#[test]
fn the_bluetooth_page_says_when_a_held_radio_is_tried_again() {
    let at = wrist_display::l10n::Clock { h: 14, m: 5, s: 0 };
    let held = PhoneStatus::Fault { cause: FaultCause::StartFailed, retry_at: wrist_ble::Instant(0) };
    let bt = Bluetooth { phone: held, bonded: Some(2), key: None, retry: Some(at), pairing: Admission::Open };
    let (glass, _) = compose_bluetooth(&bt, &EN_GB, &ATKINSON);
    let shown = texts(&glass);
    assert!(shown.iter().any(|t| t.ends_with(" failed")), "{shown:?}");
    assert!(shown.iter().any(|t| t.starts_with("retry") && t.contains("14")), "{shown:?}");
    assert!(!shown.contains(&"2 bonded"), "{shown:?}");
    let (glass, _) = compose_bluetooth(&Bluetooth { retry: None, ..bt }, &EN_GB, &ATKINSON);
    assert!(texts(&glass).contains(&"2 bonded"));
    let (glass, _) = compose_bluetooth(&Bluetooth { phone: PhoneStatus::Discoverable { interval_ms: None }, ..bt }, &EN_GB, &ATKINSON);
    assert!(texts(&glass).contains(&"2 bonded"), "only a held radio has a retry");
}

/// Advertising to bonded centrals alone is not called discoverable, and a pairing window the
/// wearer opened says when it ends in place of the count, whatever the link; a held radio's retry
/// and a key's notice come before it.
#[test]
fn the_bluetooth_page_says_who_can_pair() {
    let by = wrist_display::l10n::Clock { h: 14, m: 32, s: 0 };
    let advertising = PhoneStatus::Discoverable { interval_ms: None };
    let shown = |bt: Bluetooth| texts(&compose_bluetooth(&bt, &EN_GB, &ATKINSON).0).into_iter().map(str::to_owned).collect::<Vec<_>>();
    let bt = |phone, pairing| Bluetooth { phone, bonded: Some(2), key: None, retry: None, pairing };
    let has = |shown: &[String], end: &str| shown.iter().any(|t| t.ends_with(end));
    let locked = shown(bt(advertising, Admission::Locked));
    assert!(has(&locked, " bonded only") && has(&locked, "2 bonded") && !has(&locked, "discoverable"), "{locked:?}");
    let open = shown(bt(advertising, Admission::Open));
    assert!(has(&open, " discoverable") && has(&open, "2 bonded") && !has(&open, "bonded only"), "{open:?}");
    for phone in [advertising, PhoneStatus::Connected] {
        let window = shown(bt(phone, Admission::Until(WindowEnd::At(by))));
        assert!(window.iter().any(|t| t.starts_with("pair by ") && t.contains("14") && t.contains("32")), "{window:?}");
        assert!(!has(&window, "2 bonded") && !has(&window, "bonded only"), "{window:?}");
    }
    let unset = shown(bt(PhoneStatus::Connected, Admission::Until(WindowEnd::ClockUnset)));
    assert!(unset.contains(&"pairing open".to_owned()) && !has(&unset, "2 bonded"), "{unset:?}");
    assert!(has(&shown(bt(PhoneStatus::Connected, Admission::Locked)), "secure link"), "a link's word is its own");
    let held = PhoneStatus::Fault { cause: FaultCause::StartFailed, retry_at: wrist_ble::Instant(0) };
    let retried = shown(Bluetooth { retry: Some(by), ..bt(held, Admission::Until(WindowEnd::At(by))) });
    assert!(retried.iter().any(|t| t.starts_with("retry")) && !retried.iter().any(|t| t.starts_with("pair by")), "{retried:?}");
    let noticed = shown(Bluetooth { key: Some(KeyNotice::LostBond), ..bt(advertising, Admission::Until(WindowEnd::At(by))) });
    assert!(noticed.contains(&"pair again".to_owned()) && !noticed.iter().any(|t| t.starts_with("pair by")), "{noticed:?}");
}

/// The Bluetooth page draws the rune the face draws, in its colour, beside the radio's state; at
/// rest, where the face draws none, the page still does, so the wearer learns it.
#[test]
fn the_bluetooth_page_explains_the_faces_rune() {
    use wrist_display::glass::peers::phone_link;
    use wrist_display::glass::text::Glyph;
    let first = |glass: &Glass, i: usize| glass.lines().nth(i).and_then(|l| l.glyphs().next()).map(|g: Glyph| (g.ch, g.tint));
    for faces in FAMILIES {
        for phone in phones() {
            let link = phone_link(phone);
            let shown = link.map(|l| (l.symbol.char(), l.symbol.tint));
            let (face, _) = compose(&Status { row: Row::of(&core(phone, None)), ..typical() }, &EN_GB, faces);
            let on_face = link.is_some_and(|l| l.on_face);
            assert_eq!(face.len(), if on_face { 4 } else { 3 }, "{phone:?}: {:?}", texts(&face));
            if on_face {
                assert_eq!(first(&face, 0), shown, "{phone:?}");
            }
            let bt = Bluetooth { phone, bonded: Some(2), key: None, retry: None, pairing: Admission::Open };
            let (page, _) = compose_bluetooth(&bt, &EN_GB, faces);
            assert_eq!(first(&page, 1).filter(|_| shown.is_some()), shown, "{phone:?}");
            if let PhoneStatus::Pairing { left, .. } = phone {
                let asked = PhoneStatus::Pairing { ask: Some(Ask::Compare(wrist_ble::SixDigits::from_low_digits(1))), left };
                let (paired, _) = compose_bluetooth(&Bluetooth { phone: asked, ..bt }, &EN_GB, faces);
                assert_eq!(first(&paired, 1), shown, "{phone:?} while asking");
            }
        }
    }
}

/// The sensor page draws the strap's heart as the face's row does.
#[test]
fn the_sensor_page_draws_the_rows_heart() {
    for faces in FAMILIES {
        for (name, state) in peer_states() {
            let c = core(PhoneStatus::Connected, Some(state));
            let (face, _) = compose(&Status { row: Row::of(&c), ..typical() }, &EN_GB, faces);
            let heart = Row::of(&c).peers[0].map(|p| wrist_display::glass::symbols::symbol(p.shape, p.mark));
            assert!(heart.is_none_or(|h| face.lines().next().unwrap().text().contains(h)), "{name}");
            let (page, _) = compose_sensor(&Sensor::of(&c), &EN_GB, faces);
            let first = page.lines().next().unwrap().glyphs().next().map(|g| g.ch);
            assert_eq!(first.filter(|_| heart.is_some()), heart, "{name}");
        }
    }
}
