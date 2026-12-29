use proptest::prelude::*;
use wrist_logic::cadence::{Cadence, Choice, Now, LOOK_MS};
use wrist_logic::pages::{Page, Target};

use Cadence::{EverySecond, WithTheMinute};

/// On battery on the face, the wearer last looking at `looked_at_ms`.
const fn face(ms: u64, looked_at_ms: Option<u64>) -> Now {
    Now { ms, page: Page::Face, on_battery: true, workout: false, looked_at_ms }
}

#[test]
fn on_battery_the_face_takes_a_reading_with_its_minute() {
    assert_eq!(face(0, None).cadence(), WithTheMinute);
    assert_eq!(face(3_600_000, Some(0)).cadence(), WithTheMinute);
}

#[test]
fn a_look_redraws_every_second_for_look_ms() {
    let at = 50_000;
    assert_eq!(LOOK_MS, 10_000);
    assert_eq!(face(at, Some(at)).cadence(), EverySecond);
    assert_eq!(face(at + LOOK_MS - 1, Some(at)).cadence(), EverySecond);
    assert_eq!(face(at + LOOK_MS, Some(at)).cadence(), WithTheMinute);
}

#[test]
fn the_cable_a_workout_and_the_sensor_page_redraw_every_second() {
    let quiet = face(0, None);
    assert_eq!(Now { on_battery: false, ..quiet }.cadence(), EverySecond);
    assert_eq!(Now { workout: true, ..quiet }.cadence(), EverySecond);
    assert_eq!(Now { page: Page::Sensor, ..quiet }.cadence(), EverySecond);
}

#[test]
fn pages_without_the_reading_follow_the_minute_on_battery() {
    for page in [Page::Alarms, Page::AlarmEditor, Page::Battery, Page::Bluetooth, Page::Utilities, Page::Settings, Page::System, Page::About, Page::Picker(Target::HeartRate), Page::Picker(Target::Rower), Page::SportPicker] {
        assert_eq!(Now { page, ..face(0, None) }.cadence(), WithTheMinute, "{page:?}");
    }
}

#[test]
fn the_console_can_choose_either_power_sources_cadence() {
    let battery = face(0, None);
    let cable = Now { on_battery: false, ..battery };
    assert_eq!(Choice::Auto.cadence(&battery), WithTheMinute);
    assert_eq!(Choice::Auto.cadence(&cable), EverySecond);
    assert_eq!(Choice::Cable.cadence(&battery), EverySecond);
    assert_eq!(Choice::Battery.cadence(&cable), WithTheMinute);
    // The battery's policy, looks and all.
    assert_eq!(Choice::Battery.cadence(&Now { looked_at_ms: Some(0), ..cable }), EverySecond);
    assert_eq!(Choice::Battery.cadence(&Now { page: Page::Sensor, ..cable }), EverySecond);
}

#[test]
fn the_consoles_words_and_codes_read_back() {
    assert_eq!(Choice::default(), Choice::Auto);
    let names: Vec<_> = Choice::ALL.iter().map(|c| c.name()).collect();
    assert_eq!(names, ["auto", "cable", "battery"]);
    let codes: Vec<_> = Choice::ALL.iter().map(|c| c.code()).collect();
    assert_eq!(codes, [0, 1, 2]);
    for c in Choice::ALL {
        assert_eq!(Choice::parse(c.name()), Some(c));
        assert_eq!(Choice::from_code(c.code()), c);
    }
    assert_eq!(Choice::parse("Cable"), None);
    assert_eq!(Choice::parse(""), None);
    assert_eq!(Choice::from_code(3), Choice::Auto);
    assert_eq!(Choice::from_code(u8::MAX), Choice::Auto);
}

fn page() -> impl Strategy<Value = Page> {
    prop::sample::select(vec![Page::Face, Page::Alarms, Page::AlarmEditor, Page::Battery, Page::Bluetooth, Page::Sensor, Page::Utilities, Page::Settings, Page::System, Page::About, Page::Picker(Target::HeartRate), Page::Picker(Target::Rower), Page::SportPicker, Page::Workout])
}

fn now() -> impl Strategy<Value = Now> {
    // A look is never after the moment it is asked about.
    (any::<u64>(), 0..=2 * LOOK_MS, page(), any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
        |(ms, ago, page, on_battery, workout, looked)| Now {
            ms,
            page,
            on_battery,
            workout,
            looked_at_ms: looked.then_some(ms.saturating_sub(ago)),
        },
    )
}

proptest! {
    /// The minute's cadence only on battery, out of a workout, off the sensor page and with no
    /// look within `LOOK_MS`.
    #[test]
    fn the_minute_only_while_nobody_is_looking(n in now()) {
        let looking = n.looked_at_ms.is_some_and(|at| n.ms - at < LOOK_MS);
        let reading_wanted = !n.on_battery || n.workout || n.page == Page::Sensor || looking;
        prop_assert_eq!(n.cadence() == WithTheMinute, !reading_wanted);
    }

    /// On battery on the face, each press buys at most `LOOK_MS` of redraws every second.
    #[test]
    fn presses_bound_the_seconds_redrawn(mut presses in prop::collection::vec(0u64..600, 0..20)) {
        presses.sort_unstable();
        let mut last = None;
        let mut seconds = 0u64;
        let mut next = presses.iter().peekable();
        for s in 0..600u64 {
            while next.next_if(|&&p| p <= s).is_some() {
                last = Some(s * 1_000);
            }
            if face(s * 1_000, last).cadence() == EverySecond {
                seconds += 1;
                prop_assert!(last.is_some());
            }
        }
        prop_assert!(seconds <= presses.len() as u64 * LOOK_MS / 1_000);
    }
}
