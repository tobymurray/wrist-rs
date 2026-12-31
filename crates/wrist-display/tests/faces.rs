//! Every face at every time and date, and the alarm over it.

use wrist_display::glass::face::{compose_choosing, compose_face, compose_ringing};
use wrist_display::glass::icons::Icon;
use wrist_display::glass::pages::{Status, BUILT_IN, EN_GB};
use wrist_display::glass::scene::Scene;
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::stress::{compose_stress, Stress};
use wrist_display::glass::text::Glass;
use wrist_display::l10n::{Clock, Date};
use wrist_logic::record::LOW_PCT;
use wrist_logic::tuning::{Change, Scope, Setting, Tuning, Worn};

mod rules;

use rules::{check, check_whole, ink, looks, repaints, SIDES};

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

fn kept(worn: Worn, (glass, short): (Glass, u8), what: &str, look: Look) {
    assert_eq!(short, 0, "{what} is cut");
    if worn == Worn::Rail { check(what, &glass, look) } else { check_whole(what, &glass) }
}

#[test]
fn every_face_keeps_the_layout() {
    for l in BUILT_IN {
        looks(l, &mut |name, look| {
            for worn in Worn::ALL {
                for s in states() {
                    kept(worn, compose_face(worn, &s, look), &format!("{worn:?}, {s:?}, {name}"), look);
                }
                kept(worn, compose_choosing(worn, &status(), look), &format!("{worn:?} chosen, {name}"), look);
            }
        });
        for (worn, large) in Worn::ALL.into_iter().flat_map(|w| [(w, false), (w, true)]) {
            let look = Look { large, ..Look::new(Side::Right, l) };
            // With everything they can say, and a notice over them.
            for s in times().flat_map(|s| [s, Status { soc_pct: Some(12), missed: true, ..s }]) {
                kept(worn, compose_face(worn, &s, look), &format!("{worn:?}, large {large}, {s:?}"), look);
            }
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
    let read = |s: Status| words(&compose_face(Worn::Rail, &s, look).0).join(" ");
    assert_eq!(read(status()), "Sat 26 16 27");
    assert_eq!(read(Status { soc_pct: Some(9), ..status() }), "9 Sat 26 16 27");
    assert_eq!(read(Status { soc_pct: Some(LOW_PCT), ..status() }), format!("{LOW_PCT} Sat 26 16 27"));
    assert_eq!(read(Status { missed: true, see_bluetooth: true, ..status() }), "Sat 26 16 27 missed");
    assert_eq!(read(Status { see_bluetooth: true, ..status() }), "Sat 26 16 27 Bluetooth");
    assert_eq!(read(Status { clock: None, date: None, see_bluetooth: true, ..status() }), "-- -- Bluetooth", "the dashes say the clock is not set");
    assert_eq!(read(EMPTY), "-- -- -- set time");
    let read = |worn, s: Status| words(&compose_face(worn, &s, look).0).join(" ");
    for (worn, time) in [(Worn::Horizon, "16:27 "), (Worn::Swiss, "")] {
        assert_eq!(read(worn, status()), format!("{time}Sat 26"));
        assert!(read(worn, Status { soc_pct: Some(9), ..status() }).contains("9 %"));
        // Low in a recording, the charge has the date's place and the recording's mark its own.
        let both = Status { soc_pct: Some(9), recording: true, ..status() };
        assert_eq!(read(worn, both), format!("{time}9 %"));
        assert!(compose_face(worn, &both, look).0.lines().any(|l| l.text().starts_with(Icon::Go.char())), "{worn:?}");
        assert!(read(worn, Status { missed: true, ..status() }).ends_with("missed"));
        assert!(read(worn, EMPTY).ends_with("set time"));
        let marked = |recording, alarm| compose_face(worn, &Status { recording, alarm, ..status() }, look).0;
        assert_eq!(marked(true, true), marked(true, false), "that it records before an alarm");
        assert!(marked(true, false) != marked(false, true) && marked(true, false) != marked(false, false));
    }
    assert_eq!(words(&compose_ringing(status().clock, look).0), ["alarm", "16:27", "any button stops"]);
}

/// The console's stress of the pages has a face with nothing left out.
#[test]
fn the_stressed_face_is_whole() {
    assert_eq!(words(&compose_stress(Stress::Pages, 0).0), ["Tue", "27", "12", "34"]);
}

/// Nothing on the face moves with the seconds, which would redraw it.
#[test]
fn a_second_later_the_face_is_the_same() {
    let look = Look::new(Side::Right, &EN_GB);
    let later = Status { clock: Some(Clock { h: 16, m: 27, s: 59 }), ..status() };
    for worn in Worn::ALL {
        assert_eq!(compose_face(worn, &status(), look).0, compose_face(worn, &later, look).0);
    }
}

#[test]
fn repainting_a_face_leaves_what_a_whole_render_draws() {
    let white = Scheme::ALL[0].white();
    let mut frames = Vec::new();
    for look in [Look { scheme: *Scheme::ALL[0], side: SIDES[0], locale: &EN_GB, under: false, large: false }, Look { scheme: white, side: SIDES[1], locale: &EN_GB, under: false, large: true }] {
        for worn in Worn::ALL {
            frames.extend(states().iter().step_by(11).map(|s| compose_face(worn, s, look).0));
            // Minute after minute, where only the hands or the sun move.
            frames.extend(times().skip(355).take(12).chain(times().step_by(97)).map(|s| compose_face(worn, &s, look).0));
        }
        frames.push(compose_ringing(status().clock, look).0);
    }
    repaints(&frames);
}

/// The battery is the only thing drawn as fills on the strip.
#[test]
fn a_low_battery_is_seen_whether_or_not_a_workout_is_recorded() {
    let drawn = |soc_pct, recording| {
        let (glass, _) = compose_face(Worn::Rail, &Status { soc_pct: Some(soc_pct), recording, ..status() }, Look::new(Side::Right, &EN_GB));
        glass.fills().iter().flatten().count() > 1
    };
    assert_eq!([(9, false), (9, true), (84, false), (84, true)].map(|(pct, recording)| drawn(pct, recording)), [true, true, true, false]);
}

/// A minute redraws little more of the glass than the hands cross.
#[test]
fn a_minute_later_only_what_moved_is_redrawn() {
    let look = Look::new(Side::Right, &EN_GB);
    let columns = |from, to| {
        let of = |m| Scene::of(&compose_face(Worn::Swiss, &Status { clock: at(6, m), ..status() }, look).0);
        of(to).changed_columns(Some(&of(from))).iter().filter(|&&c| c).count()
    };
    assert_eq!(columns(1, 1), 0);
    assert!((1..60).contains(&columns(1, 2)), "{}", columns(1, 2));
}

#[test]
fn the_settings_say_how_it_looks() {
    let look = |setting, value| {
        let mut tuning = Tuning::default();
        tuning.apply(Change::Set(Scope::Every, setting, value));
        let look = Look::of(&tuning, Side::Left, &EN_GB);
        assert!(look.side == Side::Left && !look.under);
        (look.scheme, look.large)
    };
    let [coral, distinct] = Scheme::ALL.map(|s| *s);
    assert_eq!(look(Setting::Text, 0), (coral, false));
    assert_eq!(look(Setting::Text, 1), (coral, true));
    assert_eq!(look(Setting::Colours, 1), (distinct, false));
    assert_eq!(look(Setting::Ground, 1), (coral.white(), false));
}
