use wrist_logic::pages::Kind;
use wrist_logic::workout::{Refusal, RowerState};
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

#[test]
fn indoor_rowing_is_named_before_start_and_through_lap_and_stop_controls() {
    for state in [READY, Recording::Running { elapsed_s: 35, laps: 1, confirm: false, route: None }, Recording::Running { elapsed_s: 35, laps: 1, confirm: true, route: None }] {
        let w = Workout::of(&Sensor::NONE, state).titled(Kind::Rowing).with_rower(Some(RowerState::Unselected));
        assert_eq!(texts(&w)[0], "INDOOR ROWING");
        for faces in [&ATKINSON, &POPPINS] {
            let (_, short) = compose_workout(&w, &EN_GB, faces);
            assert_eq!(short, 0);
        }
    }
    assert_eq!(texts(&Workout::of(&Sensor::NONE, Recording::Warning { left: 0 }).titled(Kind::Rowing).with_rower(Some(RowerState::Unselected))), ["INDOOR ROWING", "Little room", "stops when full", "select: start"]);
}

#[test]
fn rowing_ready_shows_the_pm5_instead_of_a_missing_heart_rate_strap() {
    let looking = Sensor { state: Some(Msg::SensorFinding), symbol: Some(HEART), ..Sensor::NONE };
    let w = Workout::of(&looking, READY).titled(Kind::Rowing).with_rower(Some(RowerState::Connected));
    assert_eq!(texts(&w), ["INDOOR ROWING", "PM5 connected", "6 h 7 min left", "Select starts"]);
    let missing = w.titled(Kind::Rowing).with_rower(Some(RowerState::Unselected));
    assert_eq!(texts(&missing)[1], "connect rower");
    assert!(texts(&missing).iter().any(|s| s == "Select: connect"));
    for faces in [&ATKINSON, &POPPINS] {
        let (_, short) = compose_workout(&w, &EN_GB, faces);
        assert_eq!(short, 0);
    }
}

#[test]
fn rowing_connection_progress_and_retry_are_visible_in_both_fonts() {
    for faces in [&ATKINSON, &POPPINS] {
        for (state, label, hint) in [
            (RowerState::Unselected, "connect rower", "Select: connect"),
            (RowerState::Connecting, "Connecting PM5", "please wait"),
            (RowerState::Connected, "PM5 connected", "Select starts"),
            (RowerState::Failed, "PM5 unavailable", "Select: retry"),
        ] {
            let w = Workout::of(&Sensor::NONE, READY).titled(Kind::Rowing).with_rower(Some(state));
            let (glass, short) = compose_workout(&w, &EN_GB, faces);
            assert_eq!(short, 0, "{}: {state:?}", faces.name);
            let text = glass.lines().map(Placed::text).collect::<Vec<_>>().join(" ");
            assert!(text.contains(label) && text.contains(hint), "{text}");
            assert_eq!(text.contains("Back: keep going"), state == RowerState::Connecting);
            for confirm in [false, true] {
                let running = Workout { recording: Recording::Running { elapsed_s: 15, laps: 1, confirm, route: None }, ..w };
                let (_, short) = compose_workout(&running, &EN_GB, faces);
                assert_eq!(short, 0, "{}: running {state:?}, confirm {confirm}", faces.name);
            }
            let rows: Vec<_> = glass.lines().map(Placed::ink_rows).collect();
            assert!(rows.windows(2).all(|r| r[0].end <= r[1].start), "{}: {state:?} {rows:?}", faces.name);
        }
    }
}

#[test]
fn running_rowing_shows_connection_loss_even_with_a_held_heart_rate() {
    for faces in [&ATKINSON, &POPPINS] {
        for bpm in [None, Some(150)] {
            for (state, label) in [
                (RowerState::Unselected, "connect rower"),
                (RowerState::Connecting, "Connecting PM5"),
                (RowerState::Failed, "PM5 unavailable"),
                (RowerState::Connected, if bpm.is_some() { "150 bpm" } else { "PM5 connected" }),
            ] {
                let mut w = Workout::of(&Sensor::NONE, Recording::Running { elapsed_s: 35, laps: 1, confirm: false, route: None })
                    .titled(Kind::Rowing).with_rower(Some(state));
                w.bpm = bpm;
                let (glass, short) = compose_workout(&w, &EN_GB, faces);
                assert_eq!(short, 0, "{}: {state:?}, {bpm:?}", faces.name);
                let lines: Vec<_> = glass.lines().collect();
                assert_eq!(lines.iter().map(|l| l.text()).collect::<Vec<_>>(),
                    ["INDOOR ROWING", "0:00:35", label, "1 lap", "hold to stop"]);
                let expected_font = if state == RowerState::Connected && bpm.is_some() { faces.words } else { faces.id };
                assert_eq!(lines[2].font.face.px, expected_font.face.px, "{}: {state:?}, {bpm:?}", faces.name);
                let rows: Vec<_> = lines.iter().map(|l| l.ink_rows()).collect();
                assert!(rows.windows(2).all(|r| r[0].end <= r[1].start), "{}: {state:?}, {bpm:?} {rows:?}", faces.name);
            }
        }
    }
}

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
    for (refused, why) in [(Refusal::Clock, "set the clock"), (Refusal::Log, "log failed"), (Refusal::Unarchived, "upload first"), (Refusal::Rower(RowerState::Unselected), "Select: connect"), (Refusal::Rower(RowerState::RadioOff), "Select: connect"), (Refusal::Rower(RowerState::Connecting), "please wait"), (Refusal::Rower(RowerState::Failed), "Select: retry")] {
        let w = Workout::of(&Sensor::NONE, Recording::Ready { room_s: Some(540), refused: Some(refused), route: None });
        let (glass, _) = compose_workout(&w, &EN_GB, FACES);
        let last = glass.lines().find(|l| l.text() == why).unwrap();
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

#[test]
fn cardio_readings_keep_the_body_font_with_or_without_a_heart_rate() {
    for faces in [&ATKINSON, &POPPINS] {
        for (sensor, label) in [(live(142, None), "142 bpm"), (Sensor::NONE, "no heart rate")] {
            let w = Workout::of(&sensor, Recording::Running { elapsed_s: 35, laps: 1, confirm: false, route: None });
            let (glass, short) = compose_workout(&w, &EN_GB, faces);
            assert_eq!(short, 0);
            let reading = glass.lines().find(|l| l.text() == label).unwrap();
            assert_eq!(reading.font.face.px, faces.words.face.px, "{}: {label}", faces.name);
        }
    }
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
