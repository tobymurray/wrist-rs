use wrist_logic::power::{
    gauge_unsettled, hibernating, tte_seconds, BatteryRun, BatteryRuns, OffBattery, Span, Stretch, RUNS_KEPT,
    STRETCH_SETTLE_MS,
};

#[test]
fn a_run_averages_the_readings_it_had() {
    let mut run = BatteryRun::new(1_000);
    assert_eq!(run.mean_ua(), None);
    assert_eq!(run.mean().to_string(), "-- (no reading on battery)");
    run.reading(61_000, Some(-150), Some(921), Some(3_600_000), Some(true));
    run.reading(121_000, None, None, None, None);
    run.reading(181_000, Some(-90), Some(919), Some(3_500_000), Some(false));
    assert_eq!(run.mean_ua(), Some(-120));
    assert_eq!(run.samples(), 2);
    assert_eq!(run.mean().to_string(), "-120 uA over 2 readings");
    assert_eq!(run.seconds(), 180);
    assert_eq!((run.first_soc_x10, run.last_soc_x10), (Some(921), Some(919)));
    assert_eq!(run.last_tte_s, Some(3_500_000));
    assert_eq!((run.hibernating, run.hib_known), (1, 2));
}

#[test]
fn a_reading_out_of_order_does_not_shorten_the_run() {
    let mut run = BatteryRun::new(0);
    run.reading(10_000, Some(-1), None, None, None);
    run.reading(5_000, Some(-1), None, None, None);
    assert_eq!(run.seconds(), 10);
}

#[test]
fn a_run_lasts_to_its_end_not_its_last_reading() {
    let mut run = BatteryRun::new(0);
    run.reading(10_000, Some(-1), None, None, None);
    run.end(69_999);
    assert_eq!(run.seconds(), 69);
    run.end(30_000);
    assert_eq!(run.seconds(), 69);
}

#[test]
fn time_to_empty_is_5_625_s_a_count_and_unknown_at_ffff() {
    assert_eq!(tte_seconds(0), Some(0));
    assert_eq!(tte_seconds(8), Some(45));
    assert_eq!(tte_seconds(0xFFFE), Some(368_628));
    assert_eq!(tte_seconds(0xFFFF), None);
}

#[test]
fn hib_is_status2_bit_1() {
    assert!(hibernating(0b10));
    assert!(!hibernating(0b01));
    assert!(hibernating(0xFFFF));
}

#[test]
fn only_an_awake_gauge_ending_the_charge_at_5_ma_is_settled() {
    assert!(!gauge_unsettled(0, 0x0020));
    // Stock: hibernating, 13.9 mA.
    assert!(gauge_unsettled(0x870C, 0x0059));
    // An older image's slow hibernate.
    assert!(gauge_unsettled(0x870F, 0x0020));
    // EnHib clear but HibScalar left.
    assert!(gauge_unsettled(0x0007, 0x0020));
    assert!(gauge_unsettled(0, 0x0059));
}

#[test]
fn a_mark_ends_the_stretch_on_battery_and_starts_another() {
    let mut runs = BatteryRuns::NEW;
    assert_eq!(runs.mark(1_000, None), Err(OffBattery), "nothing to mark on the cable");
    assert_eq!((runs.current(1_000), runs.finished()), (None, &[][..]));
    runs.reading(1_000, Some(-5), None, None, None);
    assert_eq!(runs.input(true, 10_000), None);
    runs.reading(10_000, Some(-9_000), Some(995), None, None);
    runs.reading(70_000, Some(-100), Some(990), None, None);
    let marked = runs.mark(100_000, Some(Stretch::Gps)).unwrap();
    runs.reading(130_000, Some(-900), Some(980), None, None);
    runs.reading(160_000, Some(-300), Some(980), None, None);
    assert_eq!(runs.input(true, 170_000), None);
    let now = runs.current(200_000).unwrap();
    assert_eq!((now.seconds(), now.mean_ua(), now.first_soc_x10), (100, Some(-300), Some(980)));
    let ended = runs.input(false, 220_000);
    assert_eq!(runs.current(230_000), None);
    let [gps, idle] = runs.finished() else { panic!("{:?}", runs.finished()) };
    assert_eq!((marked, ended), (Some(*idle), Some(*gps)));
    assert_eq!((gps.seconds(), gps.mean_ua(), gps.last_ms(), gps.label()), (120, Some(-300), 220_000, Some(Stretch::Gps)));
    assert_eq!((idle.seconds(), idle.mean_ua(), idle.last_ms(), idle.label()), (90, Some(-100), 100_000, None));
}

#[test]
fn only_the_newest_finished_stretches_are_kept() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 0);
    for at in 1..=8u64 {
        runs.reading(at * 100_000 - 2, Some(-1), None, None, None);
        runs.reading(at * 100_000 - 1, Some(-1), None, None, None);
        runs.mark(at * 100_000, None).unwrap();
    }
    let ends: Vec<u64> = runs.finished().iter().map(BatteryRun::last_ms).collect();
    assert_eq!(ends.len(), RUNS_KEPT);
    assert_eq!(ends, [800_000, 700_000, 600_000, 500_000, 400_000, 300_000]);
}

#[test]
fn a_stretch_without_a_reading_takes_no_slot() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 0);
    runs.reading(60_000, Some(-5_000), None, None, None);
    assert!(runs.input(false, 70_000).is_some());
    runs.input(true, 80_000);
    assert_eq!(runs.mark(90_000, None), Ok(None));
    assert_eq!(runs.input(false, 95_000), None);
    let ends: Vec<u64> = runs.finished().iter().map(BatteryRun::last_ms).collect();
    assert_eq!(ends, [70_000]);
}

#[test]
fn readings_in_the_minute_after_the_cable_comes_out_are_left_out() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 10_000);
    assert!(runs.mark(12_000, None).is_ok(), "a mark does not stand in for the wait");
    assert!(runs.reading(15_000, Some(-12_000), Some(995), Some(60), Some(true)).is_none());
    assert!(runs.reading(10_000 + STRETCH_SETTLE_MS - 1, Some(-2_000), Some(995), None, None).is_none(), "nor does a reading");
    let now = runs.current(60_000).unwrap();
    assert_eq!((now.mean_ua(), now.first_soc_x10, now.last_tte_s, now.hib_known), (None, None, None, 0));
    assert_eq!(runs.reading(75_000, Some(-700), Some(990), None, None), Some(10_000 + STRETCH_SETTLE_MS));
    runs.reading(135_000, Some(-900), Some(989), None, None);
    let now = runs.current(135_000).unwrap();
    assert_eq!((now.seconds(), now.mean_ua(), now.samples(), now.first_soc_x10), (123, Some(-800), 2, Some(990)));
    runs.input(true, 140_000);
    runs.reading(141_000, Some(-600), None, None, None);
    assert_eq!(runs.current(141_000).unwrap().samples(), 3, "only a change to battery starts it again");
    runs.input(false, 200_000);
    assert!(runs.reading(205_000, Some(90_000), None, None, None).is_none(), "none counts off battery");
    runs.input(true, 210_000);
    runs.reading(215_000, Some(-15_000), None, None, None);
    runs.reading(275_000, Some(-500), None, None, None);
    assert_eq!(runs.current(275_000).unwrap().mean_ua(), Some(-500));
}

#[test]
fn the_first_reading_counts_when_it_is_a_minute_after_the_cable() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 1_000);
    assert_eq!(runs.reading(1_000 + STRETCH_SETTLE_MS, Some(-700), Some(990), None, None), Some(1_000 + STRETCH_SETTLE_MS));
    assert_eq!(runs.current(61_000).unwrap().mean_ua(), Some(-700));
}

#[test]
fn a_mark_after_the_settling_leaves_its_first_current_out_of_its_mean() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 0);
    runs.reading(STRETCH_SETTLE_MS, Some(-50_000), None, None, None);
    assert!(runs.mark(STRETCH_SETTLE_MS, None).is_ok());
    runs.reading(61_000, None, Some(990), None, None);
    runs.reading(90_000, Some(-30_000), None, None, None);
    runs.reading(150_000, Some(-1_000), None, None, None);
    runs.reading(210_000, Some(-2_000), None, None, None);
    let now = runs.current(210_000).unwrap();
    assert_eq!((now.mean_ua(), now.samples(), now.first_soc_x10), (Some(-1_500), 2, Some(990)));
    runs.input(false, 220_000);
    let [marked, before] = runs.finished() else { panic!("{:?}", runs.finished()) };
    assert_eq!((marked.mean_ua(), before.mean_ua()), (Some(-1_500), Some(-50_000)));
}

#[test]
fn a_span_shows_its_two_largest_units_down_to_minutes() {
    let shown = |s| Span(s).to_string();
    assert_eq!(shown(59), "0 min");
    assert_eq!(shown(3_599), "59 min");
    assert_eq!(shown(3_600), "1 h 0 min");
    assert_eq!(shown(86_399), "23 h 59 min");
    assert_eq!(shown(86_400 + 3 * 3_600 + 59 * 60), "1 d 3 h");
    assert_eq!(shown(10 * 86_400 + 23 * 3_600), "10 d 23 h");
}

#[test]
fn a_summary_says_every_fact_of_the_stretch() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 0);
    runs.reading(30_000, Some(-9), None, None, None);
    runs.mark(60_000, Some(Stretch::Gps)).unwrap();
    runs.reading(120_000, Some(-50_000), Some(912), Some(7_200), Some(false));
    runs.reading(180_000, Some(-12_345), Some(905), Some(90_000), Some(true));
    runs.reading(240_000, Some(-12_000), Some(901), Some(100_000), Some(true));
    let gps = runs.input(false, 3_960_000).unwrap();
    assert_eq!(
        gps.summary().to_string(),
        "1 h 5 min (gps workout), mean -12172 uA over 2 readings, charge 91.2 % to 90.1 %, \
         the gauge's time to empty 1 d 3 h, the gauge hibernating at 2 of 3 readings",
    );
    let mut bare = BatteryRun::new(0);
    bare.reading(61_000, Some(4), None, None, None);
    assert_eq!(
        bare.summary().to_string(),
        "1 min, mean 4 uA over 1 readings, the gauge's time to empty unknown, the gauge hibernating at 0 of 0 readings",
    );
}
