//! The face at every time and date, and the alarm over it.

use wrist_display::glass::face::{compose_face, compose_ringing};
use wrist_display::glass::pages::{Status, BUILT_IN, EN_GB, FACES};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::stress::{compose_stress, Stress};
use wrist_display::glass::text::Glass;
use wrist_display::l10n::{Clock, Date};
use wrist_logic::record::LOW_PCT;

mod rules;

use rules::{check, ink, looks, repaints, SIDES};

#[allow(clippy::unnecessary_wraps, reason = "the status takes one")]
const fn at(h: u8, m: u8) -> Option<Clock> {
    Some(Clock { h, m, s: 0 })
}

/// Saturday.
const fn status() -> Status {
    Status { clock: at(16, 27), date: Some(Date { year: 2026, month: 12, day: 26 }), soc_pct: Some(84), alarm: true, ..EMPTY }
}

const EMPTY: Status = Status {
    clock: None,
    date: None,
    soc_pct: None,
    alarm: false,
    missed: false,
    see_bluetooth: false,
    recording: false,
};

/// The face with each thing it may say, alone and together.
fn states() -> Vec<Status> {
    let mut all = Vec::new();
    for soc_pct in [None, Some(0), Some(9), Some(15), Some(16), Some(84), Some(100), Some(255)] {
        for bits in 0..16 {
            let on = |bit: u8| bits & 1 << bit != 0;
            all.push(Status { soc_pct, alarm: on(0), missed: on(1), see_bluetooth: on(2), recording: on(3), ..status() });
        }
    }
    all.push(EMPTY);
    all.push(Status { date: Some(Date { year: 2026, month: 13, day: 1 }), ..status() });
    all
}

/// Every minute, and with them every weekday, day and month.
fn times() -> impl Iterator<Item = Status> {
    (0..24 * 60).map(|n: u16| {
        let date = Some(Date { year: 2026, month: u8::try_from(n % 12 + 1).unwrap(), day: u8::try_from(n % 28 + 1).unwrap() });
        Status { clock: at(u8::try_from(n / 60).unwrap(), u8::try_from(n % 60).unwrap()), date, ..status() }
    })
}

#[test]
fn every_face_keeps_the_layout() {
    for l in BUILT_IN {
        looks(l, &mut |name, look| {
            for s in states() {
                let (glass, short) = compose_face(&s, look);
                assert_eq!(short, 0, "{s:?}, {name} is cut");
                check(&format!("{s:?}, {name}"), &glass, look);
            }
        });
        let look = Look::new(Side::Right, l);
        for s in times() {
            let (glass, short) = compose_face(&s, look);
            assert_eq!(short, 0, "{s:?} is cut");
            check(&format!("{s:?}"), &glass, look);
        }
    }
}

/// The alarm's lines are about the middle of the disc, clear of its edge and of each other.
#[test]
fn a_ringing_alarm_is_centred_at_every_time() {
    for l in BUILT_IN {
        for s in times().chain([EMPTY]) {
            let (glass, short) = compose_ringing(s.clock, Look::new(Side::Right, l));
            assert_eq!(short, 0, "{s:?}");
            let mut last = 0;
            for line in glass.lines() {
                let (columns, rows) = ink(line).unwrap();
                assert!((columns.start + columns.end - 240).abs() <= 1, "{:?}: {columns:?}", line.text());
                assert!(rows.start >= last + 6, "{:?} is at {rows:?}, after {last}", line.text());
                last = rows.end;
            }
        }
    }
}

fn words(g: &Glass) -> Vec<&str> {
    g.lines().map(wrist_display::glass::text::Placed::text).filter(|t| !t.starts_with(|c: char| c >= '\u{E000}')).collect()
}

#[test]
fn the_face_says_only_what_is_news() {
    let look = Look::new(Side::Right, &EN_GB);
    let read = |s: Status| words(&compose_face(&s, look).0).join(" ");
    assert_eq!(read(status()), "Sat 26 16 27");
    assert_eq!(read(Status { soc_pct: Some(9), ..status() }), "9 Sat 26 16 27");
    assert_eq!(read(Status { soc_pct: Some(LOW_PCT), ..status() }), format!("{LOW_PCT} Sat 26 16 27"));
    assert_eq!(read(Status { missed: true, see_bluetooth: true, ..status() }), "Sat 26 16 27 missed");
    assert_eq!(read(Status { see_bluetooth: true, ..status() }), "Sat 26 16 27 Bluetooth");
    assert_eq!(read(Status { clock: None, date: None, see_bluetooth: true, ..status() }), "-- -- Bluetooth", "the dashes say the clock is not set");
    assert_eq!(read(EMPTY), "-- -- -- set time");
    assert_eq!(words(&compose_ringing(status().clock, look).0), ["alarm", "16:27", "any button stops"]);
}

/// The console's stress of the pages has a face with nothing left out.
#[test]
fn the_stressed_face_is_whole() {
    assert_eq!(words(&compose_stress(Stress::Pages, 0, FACES).0), ["Tue", "27", "12", "34"]);
}

/// Nothing on the face moves with the seconds, which would redraw it.
#[test]
fn a_second_later_the_face_is_the_same() {
    let look = Look::new(Side::Right, &EN_GB);
    let later = Status { clock: Some(Clock { h: 16, m: 27, s: 59 }), ..status() };
    assert_eq!(compose_face(&status(), look).0, compose_face(&later, look).0);
}

#[test]
fn repainting_a_face_leaves_what_a_whole_render_draws() {
    let white = Scheme::ALL[0].white();
    let mut frames = Vec::new();
    for look in [Look { scheme: Scheme::ALL[0], side: SIDES[0], locale: &EN_GB, under: false }, Look { scheme: &white, side: SIDES[1], locale: &EN_GB, under: false }] {
        frames.extend(states().iter().step_by(5).map(|s| compose_face(s, look).0));
        frames.push(compose_ringing(status().clock, look).0);
        frames.extend(times().step_by(97).map(|s| compose_face(&s, look).0));
    }
    repaints(&frames);
}

/// The battery is the only thing drawn as fills on the strip.
#[test]
fn a_low_battery_is_seen_whether_or_not_a_workout_is_recorded() {
    let drawn = |soc_pct, recording| {
        let (glass, _) = compose_face(&Status { soc_pct: Some(soc_pct), recording, ..status() }, Look::new(Side::Right, &EN_GB));
        glass.fills().iter().flatten().count() > 1
    };
    assert_eq!([(9, false), (9, true), (84, false), (84, true)].map(|(pct, recording)| drawn(pct, recording)), [true, true, true, false]);
}
