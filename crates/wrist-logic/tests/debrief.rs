use wrist_ble::policy::chip::FaultCause;
use wrist_ble::policy::peripheral::StopReason;
use wrist_ble::policy::profile::Kind;
use wrist_ble::policy::status::{status, PeerState, PeerStatus, RadioStatus};
use wrist_ble::policy::State;
use wrist_ble::{Instant, Millis};
use wrist_logic::debrief::{Debrief, Receiver, Second, Strap};
use wrist_logic::gnss::Band;
use wrist_logic::power::{BatteryRun, BatteryRuns, Charge, Stretch, STRETCH_SETTLE_MS};
use wrist_nmea::{checksum, parse, Startup, Taken};

const ON_AT: u64 = 2_000;
const FIXED_AT: u64 = 126_000;

fn receiver(taken: Taken, sats: u8, hdop_x10: Option<u16>, bad: u32) -> Receiver {
    Receiver { on_since_ms: ON_AT, first_fix_ms: matches!(taken, Taken::New(_)).then_some(FIXED_AT), band: Band::L1, taken, sats, hdop_x10, sentences_ok: 100, sentences_bad: bad }
}

fn second(now_ms: u64, receiver: Option<Receiver>, strap: Strap, heart_rate: bool) -> Second {
    Second { now_ms, receiver, strap, heart_rate }
}

#[test]
fn a_gps_workout_counts_its_fixes_from_the_receivers_power_on() {
    let mut d = Debrief::new(BatteryRun::new(1_000), Charge { soc_x10: Some(997), mv: Some(4_150) });
    let fix = Taken::New((1, 2));
    let seconds = [
        second(2_000, None, Strap::Off, false),
        second(3_000, Some(receiver(Taken::Nothing, 0, None, 0)), Strap::Searching, false),
        second(126_000, Some(receiver(fix, 6, Some(14), 1)), Strap::Connected, true),
        second(127_000, Some(receiver(Taken::Again, 6, Some(14), 1)), Strap::Connected, false),
        second(128_000, Some(receiver(fix, 10, Some(8), 2)), Strap::Connected, true),
        second(129_000, Some(receiver(fix, 8, None, 3)), Strap::Connected, true),
    ];
    for s in &seconds {
        d.second(s);
    }
    d.reading(Some(-9_000), Charge { soc_x10: Some(990), mv: None }, Some(0));
    d.reading(None, Charge::UNKNOWN, Some(0));
    d.reading(Some(-11_000), Charge { soc_x10: None, mv: Some(4_100) }, Some(0));
    assert_eq!(d.seconds(), 128);
    assert_eq!(d.mean_ua(), Some(-10_000));
    assert_eq!(
        d.end,
        Charge { soc_x10: Some(990), mv: Some(4_100) },
        "each kept from the last reading that had it"
    );
    assert!(d.had_receiver());
    assert_eq!(
        d.battery().to_string(),
        "128 s; battery 99.7 % 4150 mV to 99.0 % 4100 mV, mean -10000 uA over 2 readings"
    );
    assert_eq!(
        d.receiver().to_string(),
        "receiver on 127 s with L1, first fix after 124 s; seconds with a fix 3, the same fix again 1, none 1; \
         sats used 6 to 10, mean 8.0; HDOP mean 1.1, max 1.4; sentences ok 100 bad 3"
    );
    assert_eq!(
        d.strap().to_string(),
        "strap connected 4 s, 1 of them with no heart rate; searching 1 s"
    );
}

#[test]
fn a_fix_from_before_the_start_counts_from_when_it_came() {
    let mut d = Debrief::new(BatteryRun::new(240_000), Charge::UNKNOWN);
    let early = Receiver { first_fix_ms: Some(ON_AT + 10_400), ..receiver(Taken::New((1, 2)), 6, None, 0) };
    d.second(&second(241_000, Some(early), Strap::Off, false));
    assert!(d.receiver().to_string().starts_with("receiver on 239 s with L1, first fix after 10 s; seconds with a fix 1,"), "{}", d.receiver());
}

#[test]
fn a_workout_without_the_receiver_or_a_reading_says_so() {
    let mut d = Debrief::new(BatteryRun::new(0), Charge::UNKNOWN);
    d.second(&second(1_000, None, Strap::Off, false));
    assert!(!d.had_receiver());
    assert_eq!(d.mean_ua(), None);
    assert_eq!(
        d.battery().to_string(),
        "1 s; battery -- % -- mV to -- % -- mV, mean -- (no reading on battery)"
    );
    assert_eq!(
        d.receiver().to_string(),
        "receiver on 0 s, first fix never; seconds with a fix 0, the same fix again 0, none 0; sentences ok 0 bad 0"
    );
    assert_eq!(
        d.strap().to_string(),
        "strap connected 0 s, 0 of them with no heart rate; searching 0 s"
    );
    d.reading(Some(0), Charge::UNKNOWN, Some(0));
    assert!(d.battery().to_string().ends_with(", mean 0 uA over 1 readings"));
}

#[test]
fn a_reading_on_the_cable_moves_the_charge_but_not_the_mean() {
    let mut d = Debrief::new(BatteryRun::new(0), Charge { soc_x10: Some(500), mv: Some(3_800) });
    d.reading(Some(-40_000), Charge::UNKNOWN, Some(0));
    d.reading(Some(100_000), Charge { soc_x10: Some(520), mv: Some(4_100) }, None);
    assert_eq!(d.mean_ua(), Some(-40_000));
    assert_eq!(d.end, Charge { soc_x10: Some(520), mv: Some(4_100) });
}

#[test]
fn only_a_recorded_second_moves_the_end() {
    let mut d = Debrief::new(BatteryRun::new(1_000), Charge::UNKNOWN);
    d.second(&second(3_000, None, Strap::Off, false));
    d.reading(Some(-20_000), Charge::UNKNOWN, Some(0));
    assert_eq!(d.seconds(), 2);
}

/// One gauge reading, as the app hands it to the stretches and then to the debrief.
fn read(runs: &mut BatteryRuns, d: &mut Debrief, now_ms: u64, ua: i32) {
    let settled = runs.reading(now_ms, Some(ua), None, None, None);
    d.reading(Some(ua), Charge::UNKNOWN, settled);
}

fn means(runs: &BatteryRuns, d: &Debrief, now_ms: u64) -> (Option<i32>, Option<i32>) {
    (d.mean_ua(), runs.current(now_ms).and_then(|run| run.mean_ua()))
}

#[test]
fn a_workout_started_past_the_settling_leaves_out_the_first_current_its_stretch_does() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 0);
    let mut d = Debrief::new(BatteryRun::new(0), Charge::UNKNOWN);
    read(&mut runs, &mut d, STRETCH_SETTLE_MS, -50_000);
    let start = STRETCH_SETTLE_MS + 60_000;
    assert!(runs.mark(start, Some(Stretch::Workout)).is_ok());
    d = Debrief::new(runs.run_from(start), Charge::UNKNOWN);
    read(&mut runs, &mut d, start, -50_000);
    read(&mut runs, &mut d, start + 60_000, -10_000);
    read(&mut runs, &mut d, start + 120_000, -20_000);
    assert_eq!(means(&runs, &d, start + 120_000), (Some(-15_000), Some(-15_000)));
}

#[test]
fn a_workout_started_before_the_settling_counts_the_first_settled_current() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 0);
    assert!(runs.mark(10_000, Some(Stretch::Workout)).is_ok());
    let mut d = Debrief::new(runs.run_from(10_000), Charge::UNKNOWN);
    read(&mut runs, &mut d, 30_000, -90_000);
    read(&mut runs, &mut d, STRETCH_SETTLE_MS, -4_000);
    read(&mut runs, &mut d, STRETCH_SETTLE_MS + 60_000, -6_000);
    assert_eq!(means(&runs, &d, STRETCH_SETTLE_MS + 60_000), (Some(-5_000), Some(-5_000)));
}

#[test]
fn a_workout_started_on_the_cable_counts_the_first_settled_current_once_it_comes_out() {
    let mut runs = BatteryRuns::NEW;
    let mut d = Debrief::new(runs.run_from(0), Charge::UNKNOWN);
    runs.input(true, 10_000);
    read(&mut runs, &mut d, 30_000, -90_000);
    read(&mut runs, &mut d, 10_000 + STRETCH_SETTLE_MS, -8_000);
    read(&mut runs, &mut d, 70_000 + STRETCH_SETTLE_MS, -12_000);
    assert_eq!(means(&runs, &d, 70_000 + STRETCH_SETTLE_MS), (Some(-10_000), Some(-10_000)));
}

#[test]
fn a_workout_started_as_its_stretch_settles_leaves_out_its_first_current() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 0);
    let start = STRETCH_SETTLE_MS;
    let mut d = Debrief::new(runs.run_from(start), Charge::UNKNOWN);
    read(&mut runs, &mut d, start, -50_000);
    read(&mut runs, &mut d, start + 60_000, -10_000);
    assert_eq!(d.mean_ua(), Some(-10_000));
}

#[test]
fn a_workout_whose_stretch_ends_before_its_first_reading_counts_the_next_settled_current() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 0);
    assert!(runs.reading(STRETCH_SETTLE_MS, Some(-50_000), None, None, None).is_some());
    let start = 120_000;
    let mut d = Debrief::new(runs.run_from(start), Charge::UNKNOWN);
    runs.input(false, 130_000);
    read(&mut runs, &mut d, 180_000, 90_000);
    runs.input(true, 200_000);
    read(&mut runs, &mut d, 230_000, -70_000);
    read(&mut runs, &mut d, 200_000 + STRETCH_SETTLE_MS, -8_000);
    assert_eq!(means(&runs, &d, 200_000 + STRETCH_SETTLE_MS), (Some(-8_000), Some(-8_000)));
}

#[test]
fn a_workout_whose_stretch_ends_between_readings_counts_the_next_settled_current() {
    let mut runs = BatteryRuns::NEW;
    runs.input(true, 0);
    assert!(runs.reading(STRETCH_SETTLE_MS, Some(-50_000), None, None, None).is_some());
    let start = 62_000;
    let mut d = Debrief::new(runs.run_from(start), Charge::UNKNOWN);
    runs.input(false, 63_000);
    runs.input(true, 64_000);
    read(&mut runs, &mut d, 64_000 + STRETCH_SETTLE_MS, -8_000);
    assert_eq!(means(&runs, &d, 64_000 + STRETCH_SETTLE_MS), (Some(-8_000), Some(-8_000)));
}

#[test]
fn the_strap_is_searching_connected_or_off() {
    let age = Millis(0);
    let cases = [
        (None, Strap::Off),
        (Some(PeerState::Off), Strap::Off),
        (Some(PeerState::Stopped(StopReason::NotFound)), Strap::Off),
        (Some(PeerState::Incompatible), Strap::Off),
        (Some(PeerState::Rechecking { left: None }), Strap::Off),
        (Some(PeerState::Finding { slow: false, since: age }), Strap::Searching),
        (Some(PeerState::Connecting), Strap::Searching),
        (Some(PeerState::Reconnecting { since: age, attempts: 1 }), Strap::Searching),
        (Some(PeerState::Live { value: 60, age, current: true }), Strap::Connected),
        (Some(PeerState::Unstable { value: None, age, current: false }), Strap::Connected),
        (Some(PeerState::Idle), Strap::Connected),
        (Some(PeerState::NoContact), Strap::Connected),
        (Some(PeerState::Quiet { value: None, age }), Strap::Connected),
    ];
    for (state, want) in cases {
        let peer = state.map(|state| PeerStatus { kind: Kind::HeartRate, unit: "bpm", state });
        let mut status = status(&State::OFF, Instant(0));
        status.peers[1] = peer;
        for (radio, want) in [
            (RadioStatus::Ok, want),
            (RadioStatus::Starting, want),
            (RadioStatus::Off, Strap::Off),
            (RadioStatus::Fault(FaultCause::KeptResetting), Strap::Off),
        ] {
            status.radio = radio;
            assert_eq!(Strap::of(&status), want, "{state:?}, {radio:?}");
        }
    }
}

#[test]
fn the_receiver_line_names_each_band_it_tracked() {
    let mut d = Debrief::new(BatteryRun::new(0), Charge::UNKNOWN);
    let dual = Receiver { band: Band::Dual, ..receiver(Taken::Nothing, 0, None, 0) };
    d.second(&second(ON_AT + 1_000, Some(dual), Strap::Off, false));
    assert!(d.had_receiver() && d.receiver().to_string().starts_with("receiver on 1 s with L1+L5, first fix never;"));
    d.second(&second(ON_AT + 2_000, Some(receiver(Taken::Nothing, 0, None, 0)), Strap::Off, false));
    d.second(&second(ON_AT + 3_000, Some(dual), Strap::Off, false));
    assert!(d.receiver().to_string().starts_with("receiver on 3 s with L1+L5 and L1, first fix never;"));
}

/// An L1 workout's receiver line, the receiver acknowledging each command of the setup up to the
/// band's, then answering that with `answer` or never, one second each.
fn l1_workout(answer: Option<&str>) -> String {
    let mut d = Debrief::new(BatteryRun::new(0), Charge::UNKNOWN);
    let mut startup = Startup::new(Band::L1.setup(), 0);
    let mut now = 0;
    for answer in ["PAIR001,002,0", "PAIR001,382,0", "PAIR001,003,0"].map(Some).into_iter().chain([answer]) {
        match answer {
            Some(body) => drop(startup.note(&parse(format!("${body}*{:02X}\r\n", checksum(body.as_bytes())).as_bytes()).unwrap())),
            None => now = startup.until_ms().unwrap(),
        }
        let _ = (0..8).map_while(|_| startup.next(now)).count();
        now += 1;
        let r = Receiver { band: Band::tracked(&startup), ..receiver(Taken::Nothing, 0, None, 0) };
        d.second(&second(now, Some(r), Strap::Off, false));
    }
    let line = d.receiver().to_string();
    line
}

#[test]
fn an_l1_workout_whose_band_command_is_refused_or_unanswered_says_it_tracked_l1_and_l5() {
    assert!(l1_workout(Some("PAIR001,104,0")).contains(" with L1+L5 and L1,"));
    for answer in [Some("PAIR001,104,3"), None] {
        assert!(l1_workout(answer).contains(" with L1+L5, first fix never;"), "{answer:?}");
    }
}
