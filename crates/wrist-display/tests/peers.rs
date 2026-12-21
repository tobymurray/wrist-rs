//! Bluetooth's glyph row on the face and the sensor page: every value fits, a reading turning grey
//! is redrawn where it is, and repainting through a strap's states leaves what a full render draws.

use wrist_ble::policy::goals::MAX_PERIPHERALS;
use wrist_ble::policy::peripheral::StopReason;
use wrist_ble::policy::plan::{Conflict, PlanHealth};
use wrist_ble::policy::profile::Kind;
use wrist_ble::policy::status::{PeerState, PeerStatus, PhoneStatus, RadioStatus, Status as Core};
use wrist_ble::Millis;
use wrist_display::glass::pages::{compose, compose_sensor, render, repaint, Clock, Date, Faces, Short, Status, ATKINSON, BUILT_IN, EN_GB, POPPINS};
use wrist_display::glass::peers::{Row, Sensor};
use wrist_display::glass::scene::Scene;
use wrist_display::glass::text::{strips, Glass, Placed, Tint};
use wrist_display::glass::{HEIGHT, WIDTH};

const FAMILIES: [&Faces; 2] = [&POPPINS, &ATKINSON];
const W: usize = WIDTH as usize;
const H: usize = HEIGHT as usize;

fn core(phone: PhoneStatus, state: Option<PeerState>) -> Core {
    let mut peers = [None; MAX_PERIPHERALS];
    peers[0] = state.map(|state| PeerStatus { kind: Kind::HeartRate, unit: "bpm", state });
    Core { radio: if phone == PhoneStatus::Off { RadioStatus::Off } else { RadioStatus::Ok }, phone, links: [None; 2], peers, plan: PlanHealth::Ok, drift: Millis(0), pairing: wrist_ble::policy::status::Admission::Locked }
}

fn face(faces: &Faces, phone: PhoneStatus, state: Option<PeerState>) -> (Glass, Short) {
    let status = Status {
        clock: Some(Clock { h: 23, m: 59, s: 0 }),
        date: Some(Date { year: 2026, month: 9, day: 30 }),
        soc_pct: Some(100),
        alarm: Some(Clock { h: 23, m: 59, s: 0 }),
        row: Row::of(&core(phone, state)),
        ..Status::default()
    };
    compose(&status, &EN_GB, faces)
}

fn sensor(faces: &Faces, state: Option<PeerState>) -> (Glass, Short) {
    compose_sensor(&Sensor::of(&core(PhoneStatus::Connected, state)), &EN_GB, faces)
}

fn whole(what: &str, (glass, short): (Glass, Short)) {
    assert_eq!(short, 0, "{what}: {glass:?}");
    let mut rows: Vec<_> = glass.lines().map(Placed::ink_rows).filter(|r| !r.is_empty()).collect();
    rows.sort_unstable_by_key(|r| r.start);
    assert!(rows.windows(2).all(|p| p[0].end <= p[1].start), "{what}: lines overlap: {glass:?}");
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
        Some(PeerState::Stopped(StopReason::RadioBusy(Conflict::Phone))),
        Some(PeerState::Incompatible),
        Some(PeerState::Live { value: 61, age: Millis(100), current: true }),
        None,
    ]);
    states
}

#[test]
fn every_reading_fits_the_row_and_the_page_in_every_locale() {
    for faces in FAMILIES {
        for l in BUILT_IN {
            // Figures are all as wide: past a byte's readings, one of each length.
            for value in (0..=255).chain([999, 9_999, u16::MAX]) {
                for current in [true, false] {
                    let state = PeerState::Live { value, age: Millis(if current { 0 } else { 29_999 }), current };
                    let c = core(PhoneStatus::Connected, Some(state));
                    let status = Status { soc_pct: Some(100), alarm: Some(Clock { h: 23, m: 59, s: 0 }), row: Row::of(&c), ..Status::default() };
                    let (glass, short) = compose(&status, l, faces);
                    let (page, page_short) = compose_sensor(&Sensor::of(&c), l, faces);
                    assert_eq!((short, page_short), (0, 0), "{} {} {value} {current}", faces.name, l.tag);
                    if value % 51 == 0 || value > 255 {
                        whole(&format!("{} {} face {value}", faces.name, l.tag), (glass, short));
                        whole(&format!("{} {} page {value}", faces.name, l.tag), (page, page_short));
                    }
                }
            }
            for attempts in [0, 9, 99, 999, u16::MAX] {
                let state = Some(PeerState::Reconnecting { since: Millis(0), attempts });
                whole(&format!("{} attempt {attempts}", faces.name), sensor(faces, state));
            }
        }
    }
}

#[test]
fn every_status_fits_beside_every_phone_status() {
    let phones = [
        PhoneStatus::Off,
        PhoneStatus::Connected,
        PhoneStatus::Securing,
        PhoneStatus::Discoverable { interval_ms: None },
        PhoneStatus::Fault { cause: wrist_ble::policy::chip::FaultCause::StartFailed, retry_at: wrist_ble::Instant(0) },
    ];
    for faces in FAMILIES {
        for state in session() {
            for phone in phones {
                whole(&format!("{} {phone:?} {state:?}", faces.name), face(faces, phone, state));
            }
            whole(&format!("{} page {state:?}", faces.name), sensor(faces, state));
        }
    }
}

/// A value turning grey changes no pixel but its own.
#[test]
fn a_reading_turning_grey_marks_only_its_own_columns() {
    for faces in FAMILIES {
        let live = |current| face(faces, PhoneStatus::Connected, Some(PeerState::Live { value: 72, age: Millis(0), current })).0;
        let (white, grey) = (live(true), live(false));
        let changed = grey.changed_columns(Some(&white));
        let digits: Vec<_> = grey.lines().next().unwrap().glyphs().filter(|g| g.ch.is_ascii_digit()).collect();
        assert!(digits.iter().all(|g| g.tint == Tint::Dim));
        let inked = |x: i32| digits.iter().any(|g| (g.ink.0..g.ink.1).contains(&x));
        for (x, &c) in changed.iter().enumerate() {
            let x = i32::try_from(x).unwrap();
            assert_eq!(c, inked(x), "{} column {x}", faces.name);
        }
    }
}

fn pixels(g: &Glass) -> Vec<u8> {
    let mut fb = vec![0u8; W * H];
    assert!(render(&mut fb, g));
    fb
}

/// Repaints, a strip of each width at a time, through `frames`, against a full render of each.
fn walk(what: &str, frames: &[Glass]) {
    for widest in [1, 16, W] {
        let mut fb = vec![0xA5u8; W * H];
        let mut scene = Scene::of(&frames[0]);
        assert!(render(&mut fb, &frames[0]));
        for pair in frames.windows(2) {
            let before = scene.clone();
            scene = Scene::of(&pair[1]);
            let before = (pair[0].switch() == pair[1].switch()).then_some(&before);
            for columns in strips(&scene.changed_columns(before), widest) {
                assert!(repaint(&mut fb, &scene, before, columns, pair[1].switch()));
            }
            assert!(fb == pixels(&pair[1]), "{what}: {:?} -> {:?}, strips of {widest}", pair[0], pair[1]);
        }
    }
}

#[test]
fn repainting_through_a_session_is_the_full_render() {
    for faces in FAMILIES {
        let row: Vec<_> = session().into_iter().map(|s| face(faces, PhoneStatus::Connected, s).0).collect();
        walk(&format!("{} face", faces.name), &row);
        let page: Vec<_> = session().into_iter().map(|s| sensor(faces, s).0).collect();
        walk(&format!("{} page", faces.name), &page);
    }
}

/// Repainting through the phone's states, each look of its rune, is the full render; and a
/// colour alone changing redraws the symbol.
#[test]
fn repainting_through_the_phones_states_is_the_full_render() {
    let s = Millis::secs;
    let phones = [
        PhoneStatus::Discoverable { interval_ms: Some(995) },
        PhoneStatus::Securing,
        PhoneStatus::Pairing { ask: None, left: s(30) },
        PhoneStatus::Connected,
        PhoneStatus::Unsecured { since: s(12) },
        PhoneStatus::Fault { cause: wrist_ble::policy::chip::FaultCause::StartFailed, retry_at: wrist_ble::Instant(0) },
        PhoneStatus::Off,
        PhoneStatus::Connected,
    ];
    for faces in FAMILIES {
        let frames: Vec<_> = phones.iter().map(|&p| face(faces, p, Some(PeerState::Live { value: 72, age: Millis(0), current: true })).0).collect();
        walk(&format!("{} phone", faces.name), &frames);
        let rune = wrist_display::glass::symbols::symbol(wrist_display::glass::symbols::Shape::Rune, wrist_display::glass::symbols::Mark::Hollow);
        let tinted = |tint| {
            let mut line = wrist_display::glass::text::Line::new();
            line.tinted(tint, |l| l.push_verbatim(rune.encode_utf8(&mut [0; 4]))).unwrap();
            let mut glass = Glass::new();
            glass.put(faces.words, 56, &line).unwrap();
            glass
        };
        let frames: Vec<_> = Tint::ALL.into_iter().chain([Tint::Ink]).map(tinted).collect();
        for pair in frames.windows(2) {
            assert!(pair[1].changed_columns(Some(&pair[0])).iter().any(|&c| c), "{}: a colour alone", faces.name);
        }
        walk(&format!("{} tints", faces.name), &frames);
    }
}

/// A reading no longer current shows its age, always on the same line, whatever else the page
/// says about it; what is under the value stays where it was.
#[test]
fn a_stale_reading_shows_its_age_on_one_line() {
    let s = Millis::secs;
    for faces in FAMILIES {
        let at = |g: &Glass, t: &str| g.lines().find(|l| l.text() == t).map(|l| l.baseline);
        let mut ages = Vec::new();
        for (state, under) in [
            (PeerState::Unstable { value: Some(90), age: s(7), current: false }, "signal unstable"),
            (PeerState::Live { value: 90, age: s(7), current: false }, "bpm"),
            (PeerState::Quiet { value: Some(90), age: s(7) }, "bpm"),
        ] {
            let (glass, _) = sensor(faces, Some(state));
            let texts: Vec<_> = glass.lines().map(Placed::text).collect();
            ages.push(at(&glass, "7 s ago").unwrap_or_else(|| panic!("{}: {texts:?}", faces.name)));
            let current = match state {
                PeerState::Unstable { .. } => PeerState::Unstable { value: Some(90), age: Millis(0), current: true },
                _ => PeerState::Live { value: 90, age: Millis(0), current: true },
            };
            let (now, _) = sensor(faces, Some(current));
            assert!(at(&glass, under).is_some(), "{}: {texts:?}", faces.name);
            assert_eq!(at(&glass, under), at(&now, under), "{}: {under} stays where it was", faces.name);
        }
        assert!(ages.windows(2).all(|p| p[0] == p[1]), "{}: the age moved: {ages:?}", faces.name);
    }
}

/// Only a new number can wait for the face's minute: a value coming, going or turning grey, and
/// any glyph, still redraw it at once.
#[test]
fn a_row_without_numbers_differs_only_by_more_than_a_number() {
    let row = |phone, state| Row::of(&core(phone, Some(state))).without_numbers();
    let live = |value, current| PeerState::Live { value, age: Millis(500), current };
    let connected = PhoneStatus::Connected;
    assert_eq!(row(connected, live(72, true)), row(connected, live(188, true)));
    assert_eq!(row(connected, live(72, false)), row(connected, live(9, false)));
    assert_eq!(row(connected, live(72, true)), row(connected, PeerState::Unstable { value: Some(99), age: Millis(0), current: true }));
    assert_ne!(row(connected, live(72, true)), row(connected, live(72, false)));
    assert_ne!(row(connected, live(72, true)), row(connected, PeerState::Idle));
    assert_ne!(row(connected, live(72, true)), row(connected, PeerState::Reconnecting { since: Millis(0), attempts: 1 }));
    assert_ne!(row(connected, live(72, true)), row(PhoneStatus::Securing, live(72, true)));
    assert_eq!(Row::of(&core(connected, Some(live(72, true)))).without_numbers().peers[0].unwrap().value, Some((0, true)));
    for state in session() {
        let r = Row::of(&core(connected, state));
        assert_eq!(r.without_numbers().without_numbers(), r.without_numbers());
        assert_eq!(r.without_numbers().phone, r.phone);
    }
}

/// A new number on a live strap redraws only the row's columns, not the face.
#[test]
fn a_new_number_marks_only_the_rows_columns() {
    for faces in FAMILIES {
        let live = |value| face(faces, PhoneStatus::Connected, Some(PeerState::Live { value, age: Millis(0), current: true })).0;
        let (before, after) = (live(72), live(148));
        let changed = after.changed_columns(Some(&before));
        let inks: Vec<_> = [&before, &after].iter().flat_map(|g| g.lines().next().unwrap().glyphs().map(|g| g.ink)).collect();
        let in_row = |x: i32| inks.iter().any(|ink| (ink.0..ink.1).contains(&x));
        assert!(changed.iter().any(|&c| c), "{}", faces.name);
        for (x, &c) in changed.iter().enumerate() {
            assert!(!c || in_row(i32::try_from(x).unwrap()), "{} column {x} outside the row", faces.name);
        }
    }
}

/// The face's row carries the strap's symbol and its reading.
#[test]
fn the_row_shows_the_symbol_and_the_reading() {
    let live = PeerState::Live { value: 72, age: Millis(500), current: true };
    for faces in FAMILIES {
        let (glass, _) = face(faces, PhoneStatus::Connected, Some(live));
        let row = glass.lines().next().map(Placed::text).unwrap_or_default();
        assert!(row.ends_with(" 72") && row.chars().count() == 7, "{}: {row:?}", faces.name);
    }
}

/// A state too wide for one line goes on two, every word kept.
#[test]
fn a_long_state_is_wrapped_not_lost() {
    for faces in FAMILIES {
        let (glass, _) = sensor(faces, Some(PeerState::Stopped(StopReason::KeptDropping)));
        let words: Vec<_> = glass.lines().map(Placed::text).collect();
        assert!(words.join(" ").contains("kept dropping: stopped"), "{}: {words:?}", faces.name);
    }
}

/// The unit under a reading is grey exactly when the reading is.
#[test]
fn the_unit_is_grey_with_its_reading() {
    for faces in FAMILIES {
        for (current, age) in [(true, 500), (false, 4_000)] {
            let (glass, _) = sensor(faces, Some(PeerState::Live { value: 72, age: Millis(age), current }));
            let unit = glass.lines().find(|l| l.text() == "bpm").expect("the unit");
            assert!(unit.glyphs().all(|g| (g.tint == Tint::Dim) != current), "{}: current {current}", faces.name);
        }
    }
}

/// A strap gone quiet with the sensor page left up: the reading's age is shown, and redrawn, only
/// until the reading is hidden, however long the page stays up.
#[test]
fn a_quiet_straps_age_is_redrawn_for_under_half_a_minute() {
    use wrist_ble::policy::goals::Power;
    use wrist_ble::policy::peripheral::{Ctx, Event, Peripheral, Stage};
    use wrist_ble::policy::profile::{Contact, Reading, HEART_RATE};
    use wrist_ble::policy::status::{peer_state, HIDE_AFTER};
    use wrist_ble::{AddrKind, BdAddr, ConnHandle, Instant, PeerAddr};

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
