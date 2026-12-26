use wrist_logic::power::{
    BatteryRun, BatteryRuns, Cancel, Profile, ProfileAct, ProfileState, Recorded, Stretch, PROFILE_MINUTES, RUNS_KEPT,
    STRETCH_SETTLE_MS,
};

const MIN: u64 = 60_000;
const BATTERY: Option<bool> = Some(true);
const CABLE: Option<bool> = Some(false);

const fn rec(id: u32, route: bool) -> Recorded {
    Recorded { id, route }
}

/// A profile through idle and into the workout stretch, its workout `id` started at `MIN`.
fn in_workout(id: u32) -> Profile {
    let mut p = Profile::new(1);
    p.step(0, BATTERY, None);
    p.step(MIN, BATTERY, None);
    p.started(Some(id));
    p
}

#[test]
fn a_profile_waits_for_the_battery_then_runs_each_stretch_in_turn() {
    use ProfileAct::{Face, Mark, Start, Stop};
    let mut p = Profile::new(10);
    assert_eq!(*p.step(0, CABLE, None), []);
    assert_eq!(*p.step(0, None, None), []);
    assert_eq!((p.state(), p.due_ms(), p.minutes()), (ProfileState::Armed, None, 10));
    assert_eq!(*p.step(5_000, BATTERY, None), [Face, Mark(Some(Stretch::Idle))]);
    assert_eq!(p.due_ms(), Some(5_000 + 10 * MIN));
    assert_eq!(*p.step(5_000 + 10 * MIN - 1, BATTERY, None), []);
    assert_eq!(*p.step(5_100 + 10 * MIN, BATTERY, None), [Face, Mark(Some(Stretch::Workout)), Start { gps: false }]);
    p.started(Some(7));
    assert_eq!(*p.step(5_100 + 10 * MIN, BATTERY, Some(rec(7, false))), []);
    // Timed from when the step ran, not when it was due.
    assert_eq!(*p.step(5_000 + 20 * MIN, BATTERY, Some(rec(7, false))), []);
    assert_eq!(
        *p.step(5_100 + 20 * MIN, BATTERY, Some(rec(7, false))),
        [Stop(7), Face, Mark(Some(Stretch::Gps)), Start { gps: true }]
    );
    p.started(Some(8));
    assert_eq!(
        p.state(),
        ProfileState::Running { stretch: Stretch::Gps, since_ms: 5_100 + 20 * MIN, workout: Some(8) }
    );
    assert!(p.active());
    assert_eq!(*p.step(5_100 + 30 * MIN, BATTERY, Some(rec(8, true))), [Stop(8), Mark(None)]);
    assert_eq!((p.state(), p.active(), p.due_ms()), (ProfileState::Done, false, None));
    assert_eq!(*p.step(5_100 + 40 * MIN, CABLE, None), []);
    assert_eq!(*p.stop(None), []);
}

#[test]
fn the_cable_going_back_in_cancels_a_profile_and_stops_its_workout() {
    let mut p = Profile::new(1);
    p.step(0, BATTERY, None);
    assert_eq!(*p.step(1_000, CABLE, None), [ProfileAct::Mark(None)]);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::Cable, during: Some(Stretch::Idle) });
    assert_eq!(*p.step(2_000, BATTERY, None), [], "a cancelled profile stays cancelled");

    let mut p = in_workout(3);
    assert_eq!(*p.step(MIN + 1, CABLE, Some(rec(3, false))), [ProfileAct::Stop(3), ProfileAct::Mark(None)]);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::Cable, during: Some(Stretch::Workout) });
}

#[test]
fn an_input_nobody_could_read_cancels_with_that_cause() {
    let mut p = in_workout(3);
    assert_eq!(*p.step(MIN + 1, None, Some(rec(3, false))), [ProfileAct::Stop(3), ProfileAct::Mark(None)]);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::InputLost, during: Some(Stretch::Workout) });
}

#[test]
fn a_profile_stopped_before_or_while_it_runs_ends_there() {
    let mut p = Profile::new(10);
    assert_eq!(*p.stop(None), []);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::Command, during: None });
    assert_eq!(*p.step(0, BATTERY, None), []);

    let mut p = Profile::new(10);
    p.step(0, BATTERY, None);
    p.step(10 * MIN, BATTERY, None);
    p.started(Some(1));
    p.step(20 * MIN, BATTERY, Some(rec(1, false)));
    p.started(Some(2));
    assert_eq!(*p.stop(Some(rec(2, true))), [ProfileAct::Stop(2), ProfileAct::Mark(None)]);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::Command, during: Some(Stretch::Gps) });
}

#[test]
fn a_workout_already_recording_when_the_cable_comes_out_is_left_alone() {
    let mut p = Profile::new(10);
    assert_eq!(*p.step(0, CABLE, Some(rec(4, true))), [], "armed on the cable, it waits");
    assert_eq!(*p.step(1_000, BATTERY, Some(rec(4, true))), []);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::Recording, during: None });
}

#[test]
fn a_workout_started_during_idle_ends_the_stretch_but_keeps_recording() {
    let mut p = Profile::new(10);
    p.step(0, BATTERY, None);
    assert_eq!(*p.step(MIN, BATTERY, Some(rec(4, false))), [ProfileAct::Mark(None)]);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::Recording, during: Some(Stretch::Idle) });
}

#[test]
fn a_refused_start_cancels_the_stretch_it_was_for() {
    let mut p = Profile::new(1);
    p.step(0, BATTERY, None);
    p.step(MIN, BATTERY, None);
    p.started(None);
    assert_eq!(*p.step(MIN, BATTERY, None), [ProfileAct::Mark(None)]);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::NotStarted, during: Some(Stretch::Workout) });

    // Refused because another was recording: that one is not the profile's to stop.
    let mut p = in_workout(1);
    p.step(2 * MIN, BATTERY, Some(rec(1, false)));
    p.started(None);
    assert_eq!(*p.step(2 * MIN, BATTERY, Some(rec(9, true))), [ProfileAct::Mark(None)]);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::NotStarted, during: Some(Stretch::Gps) });
}

#[test]
fn a_workout_ended_by_another_hand_cancels_its_stretch() {
    let mut p = in_workout(3);
    assert_eq!(*p.step(MIN + 1_000, BATTERY, None), [ProfileAct::Mark(None)]);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::Ended, during: Some(Stretch::Workout) });

    // Another started after it ended is left recording.
    let mut p = in_workout(3);
    assert_eq!(*p.step(MIN + 1_000, BATTERY, Some(rec(4, false))), [ProfileAct::Mark(None)]);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::Ended, during: Some(Stretch::Workout) });
}

#[test]
fn a_workout_whose_route_is_not_the_labels_is_stopped() {
    let mut p = in_workout(3);
    assert_eq!(*p.step(MIN + 1_000, BATTERY, Some(rec(3, true))), [ProfileAct::Stop(3), ProfileAct::Mark(None)]);
    assert_eq!(p.state(), ProfileState::Cancelled { cause: Cancel::Route, during: Some(Stretch::Workout) });
}

#[test]
fn a_whole_profile_and_a_spare_are_kept_labelled() {
    let mut p = Profile::new(10);
    let mut runs = BatteryRuns::NEW;
    let mut now = 0;
    let mut recording = None;
    runs.input(true, now);
    for id in 1..=4 {
        for act in p.step(now + 1_000, BATTERY, recording).iter() {
            match *act {
                ProfileAct::Mark(label) => assert!(runs.mark(now + 1_000, label).is_ok()),
                ProfileAct::Start { gps } => {
                    recording = Some(Recorded { id, route: gps });
                    p.started(Some(id));
                }
                ProfileAct::Stop(_) => recording = None,
                ProfileAct::Face => {}
            }
        }
        runs.reading(now + STRETCH_SETTLE_MS + 2_000, Some(-10), None, None, None);
        runs.reading(now + STRETCH_SETTLE_MS + 3_000, Some(-10), None, None, None);
        now = p.due_ms().unwrap_or(now + 1_000);
    }
    assert_eq!(p.state(), ProfileState::Done);
    runs.input(false, now + 5_000);
    let labels: Vec<_> = runs.finished().iter().map(BatteryRun::label).collect();
    assert_eq!(labels, [None, Some(Stretch::Gps), Some(Stretch::Workout), Some(Stretch::Idle)]);
    assert!(labels.len() < RUNS_KEPT);
}

#[test]
fn the_shortest_profile_keeps_a_labelled_stretch_read_once_a_minute() {
    let mut p = Profile::new(*PROFILE_MINUTES.start());
    let mut runs = BatteryRuns::NEW;
    let mut recording = None;
    // Out mid-minute; the gauge is read as each wall minute turns, the profile stepped after it.
    let mut now = 10_000;
    runs.input(true, now);
    let mut next_minute = MIN;
    let mut set_back = false;
    let mut id = 0;
    let mut steps = 0;
    while p.active() {
        steps += 1;
        assert!(steps < 1_000, "the profile never finished");
        for act in p.step(now, BATTERY, recording).iter() {
            match *act {
                ProfileAct::Mark(label) => assert!(runs.mark(now, label).is_ok()),
                ProfileAct::Start { gps } => {
                    id += 1;
                    recording = Some(rec(id, gps));
                    p.started(Some(id));
                }
                ProfileAct::Stop(_) => recording = None,
                ProfileAct::Face => {}
            }
        }
        // The clock set back 50 s within one wall minute, so the next minute's reading comes 50 s late.
        if !set_back && next_minute > 100_000 {
            next_minute += 50_000;
            set_back = true;
        }
        let due = p.due_ms().unwrap_or(u64::MAX);
        if next_minute < due {
            now = next_minute;
            runs.reading(now, Some(-10), None, None, None);
            next_minute += MIN;
        } else {
            now = due;
        }
    }
    assert_eq!(p.state(), ProfileState::Done);
    runs.input(false, now);
    let labels: Vec<_> = runs.finished().iter().map(BatteryRun::label).collect();
    assert_eq!(labels, [Some(Stretch::Gps), Some(Stretch::Workout), Some(Stretch::Idle)]);
}
