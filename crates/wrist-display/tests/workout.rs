//! Every screen of a workout, for whatever it may have to say.

use std::num::NonZeroU8;

use wrist_display::glass::art::Art;
use wrist_display::glass::icons::Icon;
use wrist_display::glass::pages::{BUILT_IN, EN_GB};
use wrist_display::glass::workout::{compose_ended, compose_ready, compose_told, compose_under_way, Ready, UnderWay};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::text::Glass;
use wrist_logic::app::{shown as screens_of, MENU_WAITS_MS};
use wrist_logic::gnss::State as Gnss;
use wrist_logic::pages::Kind;
use wrist_logic::record::LOW_PCT;
use wrist_logic::screens::Chosen;
use wrist_logic::workout::{Activity, Ended, EndedBy, Far, Laps, Loss, Offer, Refusal, RowerState, route::{Route, Sketch}, CLOCK, HEART, LAP, LAPS, ROUTE, RUN, WHOLE};

mod rules;
#[path = "shown/workout.rs"]
mod shown;

use rules::{check, looks, pinned, repaints, SIDES};
use shown::{on, park, run, NOW, RUNNING};

const RECEIVER: [Gnss; 5] = [Gnss::Starting, Gnss::Searching { s: 83 }, Gnss::Fixed { sats: NonZeroU8::new(9) }, Gnss::Lost { s: 12 }, Gnss::Silent];

/// `r` on every screen it has, and with each row of its menu marked.
fn screens(r: &UnderWay) -> Vec<UnderWay> {
    let rows = r.visit.menu(&r.activity, NOW).count();
    let first = screens_of(&r.activity).next().unwrap();
    let menus = (0..rows).map(|row| (first, Some(row)));
    screens_of(&r.activity).map(|id| (id, None)).chain(menus).map(|(screen, row)| UnderWay { visit: on(r.activity, screen, row), ..*r }).collect()
}

/// Runs from the first second to a day, near and far, with and without each thing there may be.
fn runs() -> Vec<UnderWay> {
    let mut all = Vec::new();
    for (s, m) in [(0, 0), (59, 99), (60, 100), (605, 888), (1_431, 4_278), (3_599, 9_999), (3_600, 10_000), (12_345, 42_195), (36_000, 88_888), (86_399, 188_888)] {
        for (heart, route, paused) in [(true, true, false), (true, true, true), (false, true, false), (true, false, false), (false, false, false), (false, false, true)] {
            for (pace, bpm, took_s) in [(Some(335), Some(152), [1; 3]), (Some(1_200), Some(88), [s; 3]), (None, None, [331; 3])] {
                let laps = Laps { marked: s / 300, began_s: 0, took_s, began_m: 0 };
                let activity = Activity { heart, far: route, route, paused, laps: laps.marked > 0, ..RUNNING };
                let far = Far { s, m: route.then_some(m) };
                let r = UnderWay { activity, far, pace, laps, bpm, gps: route.then_some(RECEIVER[(s % 5) as usize]), charge: bpm.map(|_| 100), clock: bpm.and(run().clock), route: if bpm.is_some() { park() } else { Sketch::EMPTY }, ..run() };
                all.extend(screens(&r));
            }
        }
    }
    all.extend(Kind::ALL.into_iter().filter(|&k| k != Kind::Running).flat_map(others));
    all
}

const ROWERS: [RowerState; 5] = [RowerState::Unselected, RowerState::RadioOff, RowerState::Connecting, RowerState::Connected, RowerState::Failed];

/// A sport that is not a run: a row's machine in each state, the others with and without a strap.
fn others(kind: Kind) -> Vec<UnderWay> {
    let rowers: Vec<_> = if kind.records_rower() { ROWERS.map(Some).to_vec() } else { vec![None] };
    let mut all = Vec::new();
    for (s, m) in [(0, 0), (1_431, 4_278), (3_599, 9_999), (36_000, 88_888), (86_399, 188_888)] {
        for (heart, far, paused) in [(true, true, false), (true, false, false), (false, false, false), (true, true, true)] {
            for (&rower, bpm) in rowers.iter().flat_map(|r| [(r, None), (r, Some(208))]) {
                let activity = Activity { kind, heart, far, paused, laps: true, route: far && rower.is_none(), chosen: Chosen::NONE };
                let gps = (far && rower.is_none()).then_some(RECEIVER[2]);
                all.extend(screens(&UnderWay { activity, far: Far { s, m: far.then_some(m) }, pace: bpm.map(|_| 118), bpm, rower, gps, ..run() }));
            }
        }
    }
    all
}

/// A run, a paused one and squash on every screen, their log nearly full or not saving them.
fn unsaved() -> Vec<UnderWay> {
    let squash = UnderWay { activity: Activity { kind: Kind::Squash, far: false, route: false, ..RUNNING }, far: Far { m: None, ..run().far }, gps: None, ..run() };
    let paused = UnderWay { activity: Activity { paused: true, ..RUNNING }, ..run() };
    let bare = UnderWay { route: Sketch::EMPTY, ..run() };
    let mut all = Vec::new();
    for r in [run(), paused, squash, bare] {
        for (full_in, loss) in [(Some(30), None), (Some(1), Some(Loss::Earlier)), (None, Some(Loss::Now)), (None, Some(Loss::Earlier))] {
            all.extend(screens(&UnderWay { full_in, loss, ..r }));
        }
    }
    all
}

const REFUSALS: [Refusal; 2] = [Refusal::Clock, Refusal::Log];

fn readies() -> Vec<Ready> {
    let offers: Vec<_> = [Offer::Start].into_iter()
        .chain([0, 1, 4].map(Offer::Anyway))
        .chain(REFUSALS.into_iter().flat_map(|why| [Offer::Again(why), Offer::Not(why)]))
        .chain(ROWERS.map(|state| Offer::Not(Refusal::Rower(state))))
        .collect();
    let mut all = Vec::new();
    for gps in RECEIVER.map(Some).into_iter().chain([None]) {
        for &offer in &offers {
            for (strap, bpm) in [(false, None), (true, None), (true, Some(208))] {
                for on_set_up in [false, true] {
                    all.extend([Kind::Running, Kind::Rowing].map(|kind| Ready { kind, offer, gps, strap, bpm, unarchived: kind == Kind::Rowing, on_set_up }));
                }
            }
        }
    }
    all
}

#[test]
fn every_screen_of_a_run_keeps_the_layout() {
    for l in BUILT_IN {
        looks(l, &mut |look_name, look| {
            let whole = |what: String, (glass, short): (Glass, u8)| {
                assert_eq!(short, 0, "{what}, {look_name} is cut");
                check(&format!("{what}, {look_name}"), &glass, look);
            };
            for r in runs() {
                whole(format!("{r:?}"), compose_under_way(&r, look));
                whole(format!("{:?}", r.far), compose_ended(&Ended { kind: r.activity.kind, far: r.far, laps: r.laps.marked }, look));
            }
            for r in unsaved() {
                whole(format!("{r:?}"), compose_under_way(&r, look));
            }
            for by in [EndedBy::Full, EndedBy::Lost, EndedBy::Cut] {
                whole(format!("{by:?}"), compose_told(by, look));
            }
            for r in readies() {
                whole(format!("{r:?}"), compose_ready(&r, look));
            }
        });
    }
}

/// What a runner reads is large, but for the strip's count and a last lap of an hour.
#[test]
fn what_changes_on_the_move_is_large_enough() {
    let look = Look::new(Side::Right, &EN_GB);
    for r in runs().iter().filter(|r| r.visit.up(&r.activity, NOW).unwrap().row.is_none() && r.laps.last_s().is_none_or(|s| s < 3_600)) {
        let (glass, _) = compose_under_way(r, look);
        for l in glass.lines().filter(|l| l.text().contains(|c: char| c.is_ascii_digit()) && l.font.face.px < 24 && l.text() != "per 500 m") {
            assert_eq!(l.text(), r.visit.up(&r.activity, NOW).unwrap().place.unwrap().1.to_string(), "{r:?}");
        }
    }
}

/// Large text says all that normal text does, and none of it smaller.
#[test]
fn large_text_is_never_smaller() {
    for side in SIDES {
        let look = Look::new(side, &EN_GB);
        let mut larger = 0;
        for r in runs().iter().chain(&others(Kind::Rowing)).chain(&others(Kind::Squash)) {
            let (normal, large) = (compose_under_way(r, look).0, compose_under_way(r, Look { large: true, ..look }).0);
            assert_eq!(large.lines().count(), normal.lines().count(), "{r:?}");
            for (l, before) in large.lines().zip(normal.lines()) {
                assert_eq!(l.text(), before.text(), "{r:?}");
                assert!(l.font.face.px >= before.font.face.px, "{:?} of {r:?}", l.text());
                larger += usize::from(l.font.face.px > before.font.face.px);
            }
        }
        assert!(larger > 1_000, "{larger}");
    }
}

/// The start page too, whichever row is marked.
#[test]
fn a_start_page_says_the_same_in_large_text() {
    for r in readies() {
        let of = |large| words(&compose_ready(&r, Look { large, ..Look::new(Side::Right, &EN_GB) }).0);
        assert_eq!(of(true), of(false), "{r:?}");
    }
}

/// The charge is over the time of day, whatever the receiver has to say under it.
#[test]
fn the_clocks_screen_says_the_charge() {
    let clock = UnderWay { visit: on(RUNNING, CLOCK, None), charge: Some(84), ..run() };
    for (r, says) in [(UnderWay { gps: None, ..clock }, "84 %"), (UnderWay { charge: Some(5), ..clock }, "5 %"), (UnderWay { charge: Some(LOW_PCT), ..clock }, "15 %")] {
        for large in [false, true] {
            let (glass, _) = compose_under_way(&r, Look { large, ..Look::new(Side::Right, &EN_GB) });
            assert!(glass.lines().any(|l| l.text() == says), "{large} {r:?}");
        }
    }
}

fn read(r: &UnderWay) -> Vec<String> {
    words(&compose_under_way(r, Look::new(Side::Right, &EN_GB)).0)
}

fn words(glass: &Glass) -> Vec<String> {
    glass.lines().map(|l| l.text().to_owned()).filter(|t| !t.starts_with(|c: char| c >= '\u{E000}') && !(1..=7).any(|n| *t == n.to_string())).collect()
}

#[test]
fn each_screen_reads_as_it_should() {
    let on = |screen| read(&UnderWay { visit: shown::on(RUNNING, screen, None), ..run() });
    assert_eq!(on(RUN), ["4.27 km", "5:35", "min/km", "23:51"]);
    assert_eq!(on(LAP), ["lap 5", "1:38", "this lap", "last 5:31"]);
    assert_eq!(on(LAPS), ["4 laps", "4  5:31", "3  5:28", "2  5:40"]);
    assert_eq!(on(ROUTE), ["4.27 km"]);
    assert_eq!(read(&UnderWay { visit: shown::on(RUNNING, ROUTE, None), route: Sketch::EMPTY, ..run() }), ["GPS ready"]);
    assert_eq!(on(HEART), ["zone 4", "152", "bpm"]);
    assert_eq!(on(WHOLE), ["avg 5:34", "4.27", "km", "23:51"]);
    assert_eq!(on(CLOCK), ["81 %", "20:48", "time of day", "GPS ready"]);
}

/// What a workout came to is not taken for one still going on.
#[test]
fn an_ended_workout_says_it_is_done() {
    for large in [false, true] {
        let of = |kind, far, laps| words(&compose_ended(&Ended { kind, far, laps }, Look { large, ..Look::new(Side::Right, &EN_GB) }).0);
        assert_eq!(of(Kind::Running, run().far, 4), ["done", "avg 5:34", "4.27", "km", "23:51"]);
        assert_eq!(of(Kind::Squash, Far { s: 3_725, m: None }, 1), ["done", "1:02:05", "time", "1 lap"]);
    }
}

/// The start and the set-up are rows of a list, and what a start wants is said on either.
#[test]
fn a_start_page_is_a_list_of_two() {
    let ready = Ready { kind: Kind::Running, offer: Offer::Start, gps: Some(Gnss::Starting), strap: true, bpm: Some(72), unarchived: false, on_set_up: false };
    let of = |r| words(&compose_ready(&r, Look::new(Side::Right, &EN_GB)).0);
    assert_eq!(of(ready), ["running", "start", "finding GPS", "72 bpm", "set up"]);
    assert_eq!(of(Ready { unarchived: true, ..ready }), ["running", "start", "finding GPS", "archive failed", "set up"]);
    let marked = Ready { on_set_up: true, ..ready };
    assert_eq!(of(marked), ["running", "set up", "start"]);
    assert_eq!(of(Ready { offer: Offer::Not(Refusal::Clock), ..marked }), ["running", "set up", "not yet"]);
}

#[test]
fn a_run_without_its_receiver_is_led_by_its_time() {
    let bare = UnderWay { activity: Activity { heart: false, far: false, route: false, ..RUNNING }, far: Far { m: None, ..run().far }, ..run() };
    assert_eq!(read(&bare), ["4 laps", "23:51", "time", "no GPS"]);
    let strap = UnderWay { activity: Activity { heart: true, ..bare.activity }, ..bare };
    assert_eq!(read(&strap), ["4 laps", "23:51", "time", "152 bpm"]);
}

#[test]
fn a_paused_run_leads_with_its_stopped_time() {
    assert_eq!(read(&UnderWay { activity: Activity { paused: true, ..RUNNING }, ..run() }), ["paused", "23:51", "time", "4.27 km"]);
}

#[test]
fn a_row_is_led_by_its_split_and_another_sport_by_its_time() {
    let row = UnderWay { activity: Activity { kind: Kind::Rowing, route: false, ..RUNNING }, far: Far { s: 431, m: Some(1_850) }, pace: Some(236), gps: None, rower: Some(RowerState::Connected), ..run() };
    assert_eq!(read(&row), ["1850 m", "1:58", "per 500 m", "7:11"]);
    let squash = UnderWay { activity: Activity { kind: Kind::Squash, far: false, route: false, ..RUNNING }, far: Far { m: None, ..run().far }, gps: None, ..run() };
    assert_eq!(read(&squash), ["23:51", "152", "bpm"]);
    assert_eq!(read(&UnderWay { activity: Activity { heart: false, ..squash.activity }, ..squash })[1..3], ["23:51", "time"]);
}

#[test]
fn a_pause_is_said_on_every_screen() {
    for r in runs().into_iter().filter(|r| r.activity.paused) {
        for large in [false, true] {
            let look = Look { large, ..Look::new(Side::Right, &EN_GB) };
            assert_eq!(compose_under_way(&r, look).0.lines().filter(|l| l.text() == "paused").count(), 1, "{large} {r:?}");
        }
    }
}

/// Losing a recording is said on every screen but the menu, and before the log's end, which a pause
/// puts off.
#[test]
fn what_is_wrong_with_the_saving_is_said_on_every_screen() {
    for r in unsaved().into_iter().filter(|r| r.visit.up(&r.activity, NOW).unwrap().row.is_none()) {
        let says = match (r.loss, r.full_in) {
            (Some(Loss::Now), _) => "not saving".to_owned(),
            (_, Some(m)) if !r.activity.paused => format!("full in {m} min"),
            (Some(Loss::Earlier), _) => "part lost".to_owned(),
            (None, _) => "paused".to_owned(),
        };
        for large in [false, true] {
            let look = Look { large, ..Look::new(Side::Right, &EN_GB) };
            let glass = compose_under_way(&r, look).0;
            let count = |text: &str| glass.lines().filter(|l| l.text() == text).count();
            assert_eq!(count(&says), 1, "{large} {r:?}");
            assert_eq!(count(Icon::Pause.char().encode_utf8(&mut [0; 4])), usize::from(r.activity.paused), "{large} {r:?}");
        }
    }
}

/// Each zone not reached is an outline: a step and, on it, its inside.
#[test]
fn no_heart_rate_fills_no_zone() {
    for (bpm, reached) in [(None, 0), (Some(60), 1), (Some(190), 5)] {
        let (glass, _) = compose_under_way(&UnderWay { visit: on(RUNNING, HEART, None), bpm, ..run() }, Look::new(Side::Right, &EN_GB));
        assert_eq!(glass.fills().iter().flatten().filter(|f| f.rows.0 > 180).count(), 10 - reached, "{bpm:?}");
    }
}

#[test]
fn a_recording_the_wearer_did_not_stop_says_how_it_ended() {
    let says = |by| compose_told(by, Look::new(Side::Right, &EN_GB)).0.lines().skip(1).map(|l| l.text().to_owned()).collect::<Vec<_>>();
    assert_eq!(says(EndedBy::Full), ["log full", "recording ended", "workout saved"]);
    assert_eq!(says(EndedBy::Lost), ["save failed", "recording ended", "incomplete"]);
    assert_eq!(says(EndedBy::Cut), ["restarted", "recording ended", "saved part kept"]);
}

#[test]
fn repainting_a_run_leaves_what_a_whole_render_draws() {
    let mut frames = Vec::new();
    for (scheme, side) in [(*Scheme::ALL[0], SIDES[0]), (Scheme::ALL[0].white(), SIDES[1])] {
        let look = Look { scheme, side, locale: &EN_GB, under: false, large: false };
        frames.extend(runs().iter().step_by(7).map(|r| compose_under_way(r, look).0));
        frames.extend(readies().iter().step_by(9).map(|r| compose_ready(r, look).0));
    }
    repaints(&frames);
}

/// The route's picture stays off the strip, the words under it and the round edge, wherever it
/// goes.
#[test]
fn a_route_keeps_clear_of_what_is_around_it() {
    let corner = |east: i32, north: i32| {
        let mut route = Route::default();
        for (e, n) in [(0, 0), (east, 0), (east, north), (0, north)] {
            route.record((450_000_000 + n * 1_000, -750_000_000 + e * 1_400));
        }
        route.sketch()
    };
    for (side, sketch) in SIDES.into_iter().flat_map(|side| [(9, 9), (90, 9), (9, 90), (-90, 90), (90, -80)].map(|(e, n)| (side, corner(e, n)))) {
        let look = Look::new(side, &EN_GB);
        let (glass, _) = compose_under_way(&UnderWay { visit: on(RUNNING, ROUTE, None), route: sketch, ..run() }, look);
        let Some(Art::Trace(trace)) = glass.art() else { panic!("a route") };
        for (x, y) in trace.sketch.points().iter().map(|&(x, y)| (trace.at.0 + i32::from(x), trace.at.1 + i32::from(y))) {
            let strip = if side == Side::Right { 188 - x } else { x - 52 };
            assert!(strip >= 8, "{side:?} {x},{y} is on the strip");
            assert!(y + 7 < 184, "{side:?} {x},{y} is in the words");
            assert!((x - 120).pow(2) + (y - 120).pow(2) <= 124_i32.pow(2), "{side:?} {x},{y} is off the glass");
        }
    }
}

#[test]
fn the_menu_opens_over_the_screen_and_closes_by_itself() {
    let open = UnderWay { visit: on(RUNNING, HEART, Some(1)), ..run() };
    assert_eq!(read(&open), ["running", "pause", "23:51  4.27 km", "keep going", "finish"]);
    assert_eq!(read(&UnderWay { now_ms: NOW + MENU_WAITS_MS, ..open }), ["zone 4", "152", "bpm"]);
    let paused = Activity { paused: true, ..RUNNING };
    assert_eq!(read(&UnderWay { activity: paused, visit: on(paused, RUN, Some(0)), ..run() }), ["paused", "resume", "23:51  4.27 km", "finish"]);
}

/// Beside Select and Back is what they do now.
#[test]
fn the_strip_says_what_the_buttons_do() {
    let icons = |r: &UnderWay| -> Vec<char> { compose_under_way(r, Look::new(Side::Right, &EN_GB)).0.lines().filter_map(|l| l.text().chars().next()).filter(|c| *c >= '\u{E000}').collect() };
    assert_eq!(icons(&run()), [Icon::Menu.char(), Icon::Lap.char()]);
    assert_eq!(icons(&UnderWay { visit: on(RUNNING, RUN, Some(0)), ..run() }), [Icon::Accept.char(), Icon::Under.char()], "and Back closes the menu");
}

#[test]
fn the_usual_screens_are_as_last_looked_at() {
    pinned("workout", shown::shown());
}

/// The first screen says that what it measures by is not there, in place of a distance and a pace
/// that stand still.
#[test]
fn the_first_screen_says_the_receiver_or_the_machine_is_lost() {
    let gps = |gps| read(&UnderWay { gps: Some(gps), ..run() });
    assert_eq!(gps(Gnss::Lost { s: 12 }), ["GPS lost", "-:--", "min/km", "23:51"]);
    assert_eq!(gps(Gnss::Silent)[0], "GPS failed");
    assert_eq!(gps(Gnss::Searching { s: 9 })[0], "finding GPS");
    let cardio = UnderWay { activity: Activity { kind: Kind::Cardio, ..RUNNING }, ..run() };
    assert_eq!(read(&cardio), ["23:51", "152", "bpm"]);
    assert_eq!(read(&UnderWay { gps: Some(Gnss::Lost { s: 12 }), ..cardio }), ["23:51", "152", "bpm", "GPS lost"]);
    let row = UnderWay { activity: Activity { kind: Kind::Rowing, route: false, ..RUNNING }, rower: Some(RowerState::Failed), gps: None, ..run() };
    assert_eq!(read(&row)[..2], ["PM5 lost", "-:--"]);
}

/// The start page's strip has an icon beside Select where Select does something.
#[test]
fn the_start_page_shows_what_select_does() {
    for r in readies() {
        let (glass, _) = compose_ready(&r, Look::new(Side::Right, &EN_GB));
        let icons = [Icon::Go, Icon::Accept, Icon::Open].iter().filter(|i| glass.lines().any(|l| l.text().starts_with(i.char()))).count();
        assert_eq!(icons, usize::from(r.on_set_up || r.offer.select().is_some()), "{r:?}");
    }
}

/// A finished workout not archived is said before the next, in the heart rate's place, and leaves
/// the rest as it is.
#[test]
fn a_workout_not_archived_is_said_before_the_next() {
    for offer in [Offer::Start, Offer::Not(Refusal::Clock)] {
        let ready = Ready { kind: Kind::Running, offer, gps: None, strap: true, bpm: Some(72), unarchived: false, on_set_up: false };
        let says = |ready| compose_ready(&ready, Look::new(Side::Right, &EN_GB)).0.lines().map(|l| l.text().to_owned()).collect::<Vec<_>>();
        let heart = Icon::Heart.char().to_string();
        let mut usual: Vec<_> = says(ready).into_iter().filter(|l| *l != heart).collect();
        *usual.iter_mut().find(|l| *l == "72 bpm").unwrap() = "archive failed".to_owned();
        assert_eq!(says(Ready { unarchived: true, ..ready }), usual);
    }
}
