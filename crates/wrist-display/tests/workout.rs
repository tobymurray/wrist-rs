use core::num::NonZeroU8;

use wrist_logic::gnss::State as Gnss;
use wrist_logic::pages::Kind;
use wrist_logic::workout::{Ended, Loss, Refusal, RowerState};
use wrist_display::glass::pages::{compose, compose_workout, NextRoute, Recording, Status, Workout, ATKINSON, EN_GB, FACES, POPPINS};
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
    assert_eq!(texts(&Workout::of(&Sensor::NONE, Recording::Warning { left: 0 }).titled(Kind::Rowing).with_rower(Some(RowerState::Unselected))), ["INDOOR ROWING", "Log full", "oldest not uploaded", "will be lost", "select: start"]);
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
    for (refused, why) in [(Refusal::Clock, "set the clock"), (Refusal::Log, "log failed"), (Refusal::Rower(RowerState::Unselected), "Select: connect"), (Refusal::Rower(RowerState::RadioOff), "Select: connect"), (Refusal::Rower(RowerState::Connecting), "please wait"), (Refusal::Rower(RowerState::Failed), "Select: retry")] {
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

/// An elapsed time fits whole, in both typefaces, with or without the strap's symbol and the
/// receiver, whatever its hours and with every digit in each place of its minutes and seconds.
#[test]
fn every_elapsed_time_fits() {
    let times = (0..=100).flat_map(|h| (0..3600).step_by(61).map(move |s| h * 3600 + s)).chain([u32::MAX]);
    for faces in [&POPPINS, &ATKINSON] {
        for sensor in [Sensor::NONE, live(255, None)] {
            for route in [None, Some(Gnss::Fixed { sats: NonZeroU8::new(u8::MAX) }), Some(Gnss::Searching { s: 99 * 3600 + 59 * 60 + 59 })] {
                for elapsed_s in times.clone() {
                    let w = Workout::of(&sensor, Recording::Running { elapsed_s, laps: 9_999, confirm: false, route });
                    let (_, short) = compose_workout(&w, &EN_GB, faces);
                    assert_eq!(short, 0, "{} {elapsed_s} {route:?}", faces.name);
                }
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

/// While a route records, the receiver's pin follows the mark: hollow until a fix, solid with
/// one, amber once it is lost or the receiver does not answer.
#[test]
fn the_face_pins_the_receiver_beside_the_mark() {
    let status = Status { soc_pct: Some(80), recording: true, ..Status::default() };
    let (plain, _) = compose(&status, &EN_GB, FACES);
    for (route, mark, tint) in [
        (Gnss::Starting, Mark::Hollow, Tint::Ink),
        (Gnss::Searching { s: 83 }, Mark::Hollow, Tint::Ink),
        (Gnss::Fixed { sats: NonZeroU8::new(8) }, Mark::Solid, Tint::Ink),
        (Gnss::Fixed { sats: None }, Mark::Solid, Tint::Ink),
        (Gnss::Lost { s: 12 }, Mark::Hollow, Tint::Amber),
        (Gnss::Silent, Mark::Hollow, Tint::Amber),
    ] {
        let (glass, short) = compose(&Status { route: Some(route), ..status }, &EN_GB, FACES);
        assert_eq!(short, 0);
        let mut lines = glass.lines();
        let line = lines.next().unwrap();
        assert_eq!(line.text(), format!("{RECORDING} {}", symbol(Shape::Gps, mark)), "{route:?}");
        let tints: Vec<Tint> = line.glyphs().map(|g| g.tint).collect();
        assert_eq!(tints.last(), Some(&tint), "{route:?}");
        assert_eq!(tints.first(), Some(&Tint::Ink), "{route:?}");
        assert!(lines.eq(plain.lines().skip(1)), "the rest of the face as it was");
    }
    let (unmarked, _) = compose(&Status { recording: false, route: Some(Gnss::Starting), ..status }, &EN_GB, FACES);
    assert!(unmarked.lines().all(|l| !l.text().contains(symbol(Shape::Gps, Mark::Hollow))), "no pin without a recording");
}

/// The receiver's pin beside the strap's; before a start, whether the next records a route, and
/// during one, the receiver's state in words under the time, amber until it has a fix.
#[test]
fn the_route_and_its_receiver_are_visible_on_the_workout_page() {
    let ready = |route| texts(&Workout::of(&live(72, None), Recording::Ready { room_s: Some(60), refused: None, route }));
    assert_eq!(ready(Some(NextRoute::Off))[2..], ["72 bpm", "0 h 1 min left", "GPS off, hold Select", "for on", "Select starts"]);
    assert_eq!(ready(Some(NextRoute::On(None)))[2..], ["72 bpm", "0 h 1 min left", "GPS on, hold Select", "for off", "Select starts"]);
    for (state, mark) in [(Gnss::Searching { s: 83 }, Mark::Hollow), (Gnss::Fixed { sats: None }, Mark::Solid)] {
        let looking = ready(Some(NextRoute::On(Some(state))));
        assert_eq!(looking[0], format!("{} {}", symbol(Shape::Heart, Mark::Solid), symbol(Shape::Gps, mark)));
        assert_eq!(looking[1..], ready(Some(NextRoute::On(None)))[1..], "the pin alone says it");
    }
    let none = ready(None);
    assert!(!none.iter().any(|t| t.contains("GPS")), "{none:?}");

    let heart = symbol(Shape::Heart, Mark::Solid).to_string();
    for (route, words, mark, pin) in [
        (Gnss::Starting, "GPS starting", Mark::Hollow, Tint::Ink),
        (Gnss::Searching { s: 83 }, "GPS searching 1:23", Mark::Hollow, Tint::Ink),
        (Gnss::Searching { s: 3_599 }, "GPS searching 59:59", Mark::Hollow, Tint::Ink),
        (Gnss::Searching { s: 3_600 }, "GPS search 1:00:00", Mark::Hollow, Tint::Ink),
        (Gnss::Searching { s: 36_005 }, "GPS search 10:00:05", Mark::Hollow, Tint::Ink),
        (Gnss::Fixed { sats: NonZeroU8::new(8) }, "GPS fix, 8 satellites", Mark::Solid, Tint::Ink),
        (Gnss::Fixed { sats: NonZeroU8::new(1) }, "GPS fix, 1 satellite", Mark::Solid, Tint::Ink),
        (Gnss::Fixed { sats: None }, "GPS fix", Mark::Solid, Tint::Ink),
        (Gnss::Lost { s: 12 }, "GPS lost 0:12", Mark::Hollow, Tint::Amber),
        (Gnss::Lost { s: 3_599 }, "GPS lost 59:59", Mark::Hollow, Tint::Amber),
        (Gnss::Lost { s: 3_600 }, "GPS lost 1:00:00", Mark::Hollow, Tint::Amber),
        (Gnss::Lost { s: 360_659 }, "GPS lost 100:10:59", Mark::Hollow, Tint::Amber),
        (Gnss::Silent, "GPS not answering", Mark::Hollow, Tint::Amber),
    ] {
        let w = Workout::of(&live(72, None), Recording::Running { elapsed_s: 3_725, laps: 2, confirm: false, route: Some(route) });
        let symbols = format!("{heart} {}", symbol(Shape::Gps, mark));
        assert_eq!(texts(&w), [symbols.as_str(), "WORKOUT", "1:02:05", words, "72 bpm", "2 laps", "hold to stop"], "{route:?}");
        for faces in [&ATKINSON, &POPPINS] {
            let (glass, short) = compose_workout(&w, &EN_GB, faces);
            assert_eq!(short, 0, "{} {route:?}", faces.name);
            let lines: Vec<&Placed> = glass.lines().collect();
            assert_eq!(lines[0].glyphs().last().map(|g| g.tint), Some(pin), "{route:?}");
            let amber = !matches!(route, Gnss::Fixed { .. });
            assert!(lines[3].glyphs().all(|g| (g.tint == Tint::Amber) == amber), "{route:?}");
            assert!(lines.iter().skip(1).filter(|l| l.text() != words).all(|l| l.glyphs().all(|g| g.tint == Tint::Ink)), "{route:?}");
        }
    }
    let stopping = Workout::of(&Sensor::NONE, Recording::Running { elapsed_s: 5, laps: 0, confirm: true, route: Some(Gnss::Silent) });
    assert_eq!(texts(&stopping)[1..], ["WORKOUT", "Stop?", "select: stop", "back: keep going"], "the stop's question alone");
}

/// A finished workout not archived is said, in amber, where the room for the next was.
#[test]
fn a_workout_not_archived_is_said_before_the_next_and_not_during_it() {
    for (route, gps) in [(None, None), (Some(NextRoute::On(None)), Some("GPS on"))] {
        for room_s in [Some(540), None] {
            let w = Workout::of(&Sensor::NONE, Recording::Ready { room_s, refused: None, route }).with_unarchived(true);
            let shown = texts(&w);
            assert_eq!(shown[..3], ["WORKOUT", "none chosen", "archive failed"]);
            assert_eq!(shown.last().unwrap(), "Select starts");
            assert_eq!(gps.is_some(), shown.iter().any(|l| l.contains("GPS on")));
            let (glass, short) = compose_workout(&w, &EN_GB, FACES);
            assert_eq!(short, 0);
            let line = glass.lines().find(|l| l.text() == "archive failed").unwrap();
            assert!(line.glyphs().all(|g| g.tint == Tint::Amber));
        }
    }
    let running = Workout::of(&Sensor::NONE, Recording::Running { elapsed_s: 5, laps: 0, confirm: false, route: None });
    assert_eq!(texts(&running.with_unarchived(true)), texts(&running));
}

#[test]
fn a_recording_about_to_fill_the_log_says_when() {
    for faces in [&ATKINSON, &POPPINS] {
        for route in [None, Some(Gnss::Fixed { sats: NonZeroU8::new(8) })] {
            for m in 0..=30 {
                let w = Workout::of(&live(72, None), Recording::Running { elapsed_s: 30_600, laps: 2, confirm: false, route });
                let (plain, _) = compose_workout(&w, &EN_GB, faces);
                let (glass, short) = compose_workout(&w.with_full_in(Some(m)), &EN_GB, faces);
                assert_eq!(short, 0, "{} {m}", faces.name);
                let lines: Vec<&Placed> = glass.lines().collect();
                let [rest @ .., full, laps] = lines.as_slice() else { panic!("{lines:?}") };
                assert_eq!((full.text(), laps.text()), (format!("log full in {m} min").as_str(), "2 laps"));
                assert!(full.glyphs().all(|g| g.tint == Tint::Amber));
                assert!(plain.lines().take(rest.len()).eq(rest.iter().copied()));
            }
        }
    }
}

#[test]
fn a_recording_that_lost_some_says_so_until_it_ends() {
    for (loss, full_in, words) in [
        (Loss::Now, None, "not being saved"),
        (Loss::Now, Some(12), "not being saved"),
        (Loss::Earlier, None, "part not saved"),
        (Loss::Earlier, Some(12), "log full in 12 min"),
    ] {
        for route in [None, Some(Gnss::Fixed { sats: NonZeroU8::new(8) })] {
            let w = Workout::of(&live(72, None), Recording::Running { elapsed_s: 30_600, laps: 2, confirm: false, route });
            let (glass, _) = compose_workout(&w.with_full_in(full_in).with_loss(Some(loss)), &EN_GB, &ATKINSON);
            let lines: Vec<&Placed> = glass.lines().collect();
            let [.., lost, laps] = lines.as_slice() else { panic!("{lines:?}") };
            assert_eq!((lost.text(), laps.text()), (words, "2 laps"));
            assert!(lost.glyphs().all(|g| g.tint == Tint::Amber));
        }
    }
}

#[test]
fn a_recording_that_ended_by_itself_says_why() {
    for (why, words, kept) in [
        (Ended::Full, "Log full", "workout saved"),
        (Ended::Lost, "Save failed", "incomplete"),
        (Ended::Cut, "Restarted", "saved part kept"),
    ] {
        for (kind, rower) in [(Kind::Cardio, None), (Kind::Rowing, Some(RowerState::Unselected))] {
            let w = Workout::of(&Sensor::NONE, Recording::Ended(why)).titled(kind).with_rower(rower);
            assert_eq!(texts(&w), ["WORKOUT", words, "recording ended,", kept, "select: ok"]);
        }
    }
}
