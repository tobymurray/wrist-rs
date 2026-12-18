use wrist_logic::pages::Kind;
use wrist_logic::workout::Refusal;
use wrist_display::glass::pages::{compose, compose_workout, Recording, Status, Workout, ATKINSON, EN_GB, FACES, POPPINS};
use wrist_display::glass::peers::{Reading, Sensor};
use wrist_display::glass::symbols::{symbol, Mark, Shape, Symbol, RECORDING};
use wrist_display::glass::text::{Placed, Tint};
use wrist_display::l10n::Msg;

fn texts(w: &Workout) -> Vec<String> {
    let (glass, short) = compose_workout(w, &EN_GB, FACES);
    assert_eq!(short, 0, "{w:?}: {:?}", glass.lines().map(Placed::text).collect::<Vec<_>>());
    glass.lines().map(|l: &Placed| l.text().to_owned()).collect()
}

const HEART: Symbol = Symbol { shape: Shape::Heart, mark: Mark::Solid, tint: Tint::Ink };

fn live(value: u16, stale_s: Option<u32>) -> Sensor {
    Sensor { reading: Some(Reading { value, stale_s }), state: None, symbol: Some(HEART), ..Sensor::NONE }
}

const READY: Recording = Recording::Ready { room_s: Some(6 * 3600 + 7 * 60 + 59), refused: None, route: None };

/// Before a workout: the strap's symbol over the title, its heart rate, the room left in whole
/// minutes and what Select does.
#[test]
fn ready_shows_the_strap_the_room_and_select() {
    let heart = symbol(Shape::Heart, Mark::Solid).to_string();
    assert_eq!(texts(&Workout::of(&live(72, None), READY)), [&heart, "WORKOUT", "72 bpm", "6 h 7 min left", "Select starts"]);
    assert_eq!(texts(&Workout::of(&Sensor::NONE, READY)), ["WORKOUT", "none chosen", "6 h 7 min left", "Select starts"]);
    assert_eq!(texts(&Workout::of(&Sensor::NONE, Recording::Ready { room_s: None, refused: None, route: None })), ["WORKOUT", "none chosen", "Select starts"]);
}

/// The sport pages share the workout layout and change its title.
#[test]
fn the_sport_pages_share_the_workout_layout() {
    for recording in [READY, Recording::Warning { left: 4 }, Recording::Running { elapsed_s: 3_725, laps: 2, confirm: false, route: None }, Recording::Running { elapsed_s: 5, laps: 0, confirm: true, route: None }] {
        let w = Workout::of(&live(72, None), recording);
        let cardio = texts(&w);
        for (title, heading) in [(Kind::Squash, "SQUASH"), (Kind::Volleyball, "VOLLEYBALL")] {
            let mut want = cardio.clone();
            want[1] = heading.into();
            let sport = w.titled(title);
            assert_eq!(texts(&sport), want, "{recording:?}");
            assert_eq!(texts(&sport.titled(Kind::Cardio)), cardio, "{recording:?}");
        }
    }
}

/// A reading no longer current is not a heart rate: the strap's state, or that there is none.
#[test]
fn a_stale_reading_is_no_heart_rate() {
    let w = Workout::of(&live(72, Some(3)), READY);
    assert_eq!(w.bpm, None);
    assert_eq!(texts(&w)[2], "no heart rate");
    let unstable = Sensor { state: Some(Msg::SensorUnstable), ..live(90, Some(7)) };
    assert_eq!(texts(&Workout::of(&unstable, READY))[2], "signal unstable");
}

/// A refused start says why in amber where Select's hint was.
#[test]
fn a_refused_start_says_why() {
    for (refused, why) in [(Refusal::Clock, "set the clock"), (Refusal::Log, "log failed")] {
        let w = Workout::of(&Sensor::NONE, Recording::Ready { room_s: Some(540), refused: Some(refused), route: None });
        let (glass, _) = compose_workout(&w, &EN_GB, FACES);
        let last = glass.lines().last().unwrap();
        assert_eq!(last.text(), why);
        assert!(last.glyphs().all(|g| g.tint == Tint::Amber), "{why}");
        assert_eq!(texts(&w)[2], "0 h 9 min left");
    }
}

/// During a workout: the time since its start, the heart rate or none (the symbol says why), the
/// laps and how to stop it.
#[test]
fn running_shows_the_time_the_heart_rate_and_the_laps() {
    let heart = symbol(Shape::Heart, Mark::Solid).to_string();
    let running = |elapsed_s, laps| Recording::Running { elapsed_s, laps, confirm: false, route: None };
    assert_eq!(texts(&Workout::of(&live(142, None), running(3_725, 2))), [&heart, "WORKOUT", "1:02:05", "142 bpm", "2 laps", "hold to stop"]);
    let finding = Sensor { state: Some(Msg::SensorFinding), ..Sensor::NONE };
    assert_eq!(texts(&Workout::of(&finding, running(59, 1))), ["WORKOUT", "0:00:59", "no heart rate", "1 lap", "hold to stop"]);
    assert_eq!(texts(&Workout::of(&Sensor::NONE, running(36_000, 0)))[1..3], ["10:00:00", "no heart rate"]);
}

/// An elapsed time fits whole, in both typefaces, with or without the strap's symbol, whatever
/// its hours and with every digit in each place of its minutes and seconds.
#[test]
fn every_elapsed_time_fits() {
    let times = (0..=100).flat_map(|h| (0..3600).step_by(61).map(move |s| h * 3600 + s)).chain([u32::MAX]);
    for faces in [&POPPINS, &ATKINSON] {
        for sensor in [Sensor::NONE, live(255, None)] {
            for elapsed_s in times.clone() {
                let w = Workout::of(&sensor, Recording::Running { elapsed_s, laps: 9_999, confirm: false, route: None });
                let (_, short) = compose_workout(&w, &EN_GB, faces);
                assert_eq!(short, 0, "{} {elapsed_s}", faces.name);
            }
        }
    }
}

/// A start's warning: about how many more fit, that the oldest will go, in amber, and that Select
/// starts; with none, that the oldest not uploaded will.
#[test]
fn a_start_with_little_room_warns() {
    let w = Workout::of(&live(72, None), Recording::Warning { left: 4 });
    let heart = symbol(Shape::Heart, Mark::Solid).to_string();
    assert_eq!(texts(&w), [&heart, "WORKOUT", "About 4 left", "upload or lose the", "oldest", "select: start"]);
    let (glass, _) = compose_workout(&w, &EN_GB, FACES);
    let tints: Vec<bool> = glass.lines().map(|l| l.glyphs().all(|g| g.tint == Tint::Amber)).collect();
    assert_eq!(tints, [false, false, false, true, true, false]);
    let none = Workout::of(&Sensor::NONE, Recording::Warning { left: 0 });
    assert_eq!(texts(&none), ["WORKOUT", "Log full", "oldest not uploaded", "will be lost", "select: start"]);
}

#[test]
fn a_held_select_asks_to_stop() {
    let w = Workout::of(&Sensor::NONE, Recording::Running { elapsed_s: 5, laps: 0, confirm: true, route: None });
    assert_eq!(texts(&w), ["WORKOUT", "Stop?", "select: stop", "back: keep going"]);
}

/// The face's only change while recording is the mark over everything else.
#[test]
fn the_face_marks_a_recording_and_changes_nothing_else() {
    let status = Status { soc_pct: Some(80), ..Status::default() };
    let (plain, _) = compose(&status, &EN_GB, FACES);
    let (marked, short) = compose(&Status { recording: true, ..status }, &EN_GB, FACES);
    assert_eq!(short, 0);
    let mut lines = marked.lines();
    let mark = lines.next().unwrap();
    assert_eq!(mark.text(), RECORDING.to_string());
    assert!(plain.lines().all(|l| mark.ink_rows().end <= l.ink_rows().start));
    assert!(lines.eq(plain.lines()), "the rest of the face as it was");
}

#[test]
fn the_route_and_its_fix_are_visible_on_the_workout_page() {
    use wrist_display::glass::pages::Route;

    let check = |recording, needle: &str| {
        let workout = Workout::of(&live(72, None), recording);
        for faces in [&ATKINSON, &POPPINS] {
            let (glass, short) = compose_workout(&workout, &EN_GB, faces);
            assert_eq!(short, 0, "{needle}: {:?}", glass.lines().map(Placed::text).collect::<Vec<_>>());
            assert!(glass.lines().any(|line| line.text().contains(needle)), "{needle}");
        }
    };
    let ready = |route| Recording::Ready { room_s: Some(60), refused: None, route };
    check(ready(Some(false)), "GPS off");
    check(ready(Some(true)), "GPS on");
    let running = |route| Recording::Running { elapsed_s: 10, laps: 0, confirm: false, route };
    check(running(Some(Route::Searching)), &symbol(Shape::Gps, Mark::Hollow).to_string());
    check(running(Some(Route::Fixed)), &symbol(Shape::Gps, Mark::Solid).to_string());
    let none = texts(&Workout::of(&live(72, None), ready(None)));
    assert!(!none.iter().any(|t| t.contains("GPS")), "{none:?}");
}
