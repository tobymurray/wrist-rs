//! The known failures of the Bluetooth subsystem, each replayed with the timings and peers that
//! showed it.

use wrist_ble::{Change, Instant, Millis, Op, ParamRange, ResetCause, SchedKind, Duration};
use wrist_ble::policy::engine::{Input, Tell};
use wrist_ble::policy::phone::Ask;
use wrist_ble::policy::goals::{Goals, Power, Want};
use wrist_ble::policy::peripheral::GIVE_UP;
use wrist_ble::policy::profile::{Profile, SecurityNeed, CONCEPT2, HEART_RATE};
use wrist_ble::policy::status::{PeerState, PhoneStatus};
use wrist_ble_sim::fake::Note;
use wrist_ble_sim::peers::{Answers, Keys, Os, Phone, Sensor};
use wrist_ble_sim::sim::{on, Sim};
use wrist_bluenrg2::shadow::menu::MENU;

static HR: &Profile = &HEART_RATE;

static HR_ENCRYPTED: Profile = Profile { security: SecurityNeed::Encrypted, ..HEART_RATE };

fn with_strap(power: Power, profile: &'static Profile) -> Goals {
    Goals { peripherals: [Some(Want { profile, peer: Sensor::strap(1).addr, priority: 0 }), None, None], ..on(power) }
}

fn submitted(s: &Sim, pick: impl Fn(&Op) -> bool) -> Vec<Instant> {
    s.fake.notes.iter().filter_map(|&(at, n)| match n {
        Note::Submitted { op, .. } if pick(&op) => Some(at),
        _ => None,
    }).collect()
}

fn strap_state(s: &Sim) -> PeerState {
    s.status().peers[0].expect("a strap is wanted").state
}

fn live(s: &Sim) -> bool {
    matches!(strap_state(s), PeerState::Live { .. } | PeerState::Unstable { .. })
}

// --- The phone's side ---

#[test]
fn a_lost_bond_is_told_once() {
    for seed in 0..10 {
        let mut s = Sim::started(seed, on(Power::Battery));
        s.fake.phone_arrives(Phone { keys: Keys::PhoneLost, ..Phone::new(Os::Android, 1) });
        s.run_for(Millis::mins(3));
        let told: Vec<_> = s.tells.iter().filter(|(_, t)| matches!(t, Tell::BondLost(_))).collect();
        assert_eq!(told.len(), 1, "seed {seed}");
        assert_eq!(submitted(&s, |op| matches!(op, Op::AllowRebond(_))).len(), 1);
    }
}

/// A bonded Mac's link ended with a MIC failure when the interval was asked for at connect, beside
/// the Service Changed indication; asked once encrypted, never.
#[test]
fn macos_service_changed() {
    for seed in 0..30 {
        let mut s = Sim::started(seed, on(Power::Battery));
        for _ in 0..5 {
            s.fake.phone_arrives(Phone::new(Os::Mac, 1));
            s.run_for(Millis::secs(4));
            assert_eq!(s.status().phone, PhoneStatus::Connected, "seed {seed}");
            s.fake.phone_leaves(0);
            s.run_for(Millis::secs(2));
        }
        assert_eq!(s.core.counters.mic_failures, 0);
        assert_eq!(submitted(&s, |op| matches!(op, Op::UpdateParams(..))).len(), 5, "seed {seed}");
    }
}

fn subscribed_then(seed: u64, between: impl Fn(&mut Sim)) -> Sim {
    let mut s = Sim::started(seed, on(Power::Cable));
    s.fake.phone_arrives(Phone::new(Os::Android, 1));
    s.run_for(Millis::secs(5));
    assert!(s.console_attached(), "seed {seed}");
    between(&mut s);
    s.run_for(Millis::secs(15));
    assert_eq!(s.status().phone, PhoneStatus::Connected, "seed {seed}");
    s
}

fn hang_up_and_return(s: &mut Sim, phone: Phone) {
    s.fake.phone_leaves(0);
    s.run_for(Millis::secs(2));
    assert!(!s.console_attached());
    s.fake.phone_arrives(phone);
}

#[test]
fn a_bonded_phone_reconnecting_without_subscribing_gets_the_console_its_bond_holds() {
    for seed in 0..10 {
        let back = |s: &mut Sim| hang_up_and_return(s, Phone::new(Os::Android, 1));
        assert!(subscribed_then(seed, back).console_attached(), "seed {seed}");
    }
}

#[test]
fn a_bonded_phone_gets_the_console_its_bond_holds_after_a_chip_restart() {
    for seed in 0..10 {
        let reset = |s: &mut Sim| s.fake.reset(ResetCause::Watchdog);
        let reboot = |s: &mut Sim| s.fake.reboot(ResetCause::PowerOn);
        assert!(subscribed_then(seed, reset).console_attached(), "seed {seed}");
        assert!(subscribed_then(seed, reboot).console_attached(), "seed {seed}");
    }
}

#[test]
fn a_bond_holding_notifications_off_gives_no_console() {
    for seed in 0..10 {
        let unsubscribed = |s: &mut Sim| {
            s.fake.phone_unsubscribes(0);
            s.run_for(Millis::secs(1));
            assert!(!s.console_attached());
            hang_up_and_return(s, Phone { console: false, ..Phone::new(Os::Android, 1) });
        };
        assert!(!subscribed_then(seed, unsubscribed).console_attached(), "seed {seed}");
        let mut s = Sim::started(seed, on(Power::Cable));
        s.fake.phone_arrives(Phone { console: false, ..Phone::new(Os::Android, 1) });
        s.run_for(Millis::secs(5));
        s.fake.phone_leaves(0);
        s.run_for(Millis::secs(2));
        s.fake.phone_arrives(Phone { console: false, ..Phone::new(Os::Android, 1) });
        s.run_for(Millis::secs(5));
        assert_eq!(s.status().phone, PhoneStatus::Connected, "seed {seed}");
        assert!(!s.console_attached(), "seed {seed}");
    }
}

#[test]
fn another_central_or_a_new_bond_does_not_inherit_a_subscription() {
    for seed in 0..10 {
        let other = |s: &mut Sim| hang_up_and_return(s, Phone { console: false, ..Phone::new(Os::Android, 2) });
        assert!(!subscribed_then(seed, other).console_attached(), "seed {seed}");
        // Both sides forgot the bond, and the phone pairs again.
        let s = subscribed_then(seed, |s| {
            hang_up_and_return(s, Phone { keys: Keys::None, console: false, ..Phone::new(Os::Android, 1) });
            s.run_for(Millis::secs(8));
            let Some(Ask::Compare(value)) = s.status().phone.ask() else { panic!("no comparison asked: {:?} {}\n{}", s.status().phone, s.line(), s.report()) };
            s.input(Input::Answer(value, true));
        });
        assert!(!s.console_attached(), "seed {seed}");
    }
}

#[test]
fn back_to_cable_after_battery() {
    let mut s = Sim::started(3, on(Power::Cable));
    let ms = |s: &Sim| s.fake.advertising().map(|a| a.interval.min().as_u16());
    assert_eq!(ms(&s), Some(160));
    for (i, power) in [Power::Battery, Power::Cable, Power::Battery, Power::Cable].into_iter().enumerate() {
        if i == 1 {
            s.fake.phone_arrives(Phone::new(Os::Linux, 1));
            s.run_for(Millis::secs(5));
        }
        s.power(power);
        if i == 1 {
            s.run_for(Millis::secs(30));
            s.fake.phone_leaves(0);
        }
        s.run_for(Millis::secs(15));
        assert_eq!(ms(&s), Some(if power == Power::Cable { 160 } else { 1636 }), "after flip {i}");
    }
}

#[test]
fn update_complete_with_error_on_the_phone_link() {
    let mut s = Sim::started(4, on(Power::Battery));
    s.fake.phone_arrives(Phone { asks: Answers::Refuses, ..Phone::new(Os::Linux, 1) });
    s.run_for(Millis::mins(5));
    assert_eq!(s.core.counters.update_failures, 1);
    assert_eq!(submitted(&s, |op| matches!(op, Op::UpdateParams(..))).len(), 1);
    assert_eq!(s.status().phone, PhoneStatus::Connected);
    s.fake.phone_leaves(0);
    s.run_for(Millis::secs(1));
    assert!(s.fake.advertising().is_some());
}

/// A phone that never answers the ask: the chip's timeout ends it, the core's deadline never does,
/// and the link is asked nothing more.
#[test]
fn a_phone_that_never_answers_the_ask() {
    let mut s = Sim::started(4, on(Power::Battery));
    s.fake.phone_arrives(Phone { asks: Answers::Ignores, ..Phone::new(Os::Linux, 1) });
    s.run_for(Millis::mins(10));
    assert_eq!(submitted(&s, |op| matches!(op, Op::UpdateParams(..))).len(), 1, "the chip refuses any other ask there");
    assert_eq!((s.core.counters.timed_out, s.core.counters.update_failures, s.core.counters.refused), (1, 0, 0));
    assert!(s.core.pending().is_none());
    assert_eq!(s.status().phone, PhoneStatus::Connected);
}

/// The same with the chip's timeout lost: the ask expires, the chip refuses the next, and the link
/// is asked nothing more.
#[test]
fn a_phone_that_never_answers_the_ask_its_timeout_lost() {
    let mut s = Sim::started(4, on(Power::Battery));
    s.fake.lose_timeouts();
    s.fake.phone_arrives(Phone { asks: Answers::Ignores, ..Phone::new(Os::Linux, 1) });
    s.run_for(Millis::mins(10));
    assert_eq!(submitted(&s, |op| matches!(op, Op::UpdateParams(..))).len(), 2, "the expired ask, then the one refused");
    assert_eq!((s.core.counters.timed_out, s.core.counters.refused, s.core.counters.resets), (1, 1, 0));
    assert_eq!(s.status().phone, PhoneStatus::Connected);
}

/// A configuration refused though the model admits it is tried again ever more rarely, and the
/// next option takes its place.
#[test]
fn unpredicted_refusal_is_quarantined() {
    let mut s = Sim::new(5);
    s.fake.diverge(Box::new(|_, c| matches!(c, Change::Advertise(Some(p)) if p.interval.min().as_u16() == 1636).then_some(SchedKind::LengthFailed)));
    s.goals(on(Power::Battery));
    s.run_for(Millis::mins(10));
    assert_eq!(s.fake.advertising().map(|a| a.interval.min().as_u16()), Some(1592));
    assert!(s.line().contains("phone=discoverable(995ms)"), "{}", s.line());
    // At the start, then 1, 3 and 7 minutes on, each time stopping the option in its place.
    assert_eq!(s.core.counters.divergences, 4);
    assert!(s.tells.iter().any(|(_, t)| *t == Tell::Divergence { kind: wrist_ble::OpKind::Advertise, native: 0x86 }));
    assert_eq!(submitted(&s, |op| matches!(op, Op::Advertise(_))).len(), 2 + 3 * 3);
}

#[test]
fn everything_refused_ends_in_a_fault_started_once_an_hour() {
    let mut s = Sim::new(6);
    s.fake.diverge(Box::new(|_, c| matches!(c, Change::Advertise(Some(_))).then_some(SchedKind::LengthFailed)));
    s.goals(on(Power::Battery));
    s.run_for(Millis::mins(5));
    assert!(s.line().contains("phone=fault(baseline-refused)"), "{}", s.line());
    assert!(!s.fake.ready());
    let attempts = submitted(&s, |op| matches!(op, Op::Advertise(_))).len();
    let choices = MENU.advertising.iter().filter(|c| c.when.matches(Power::Battery, false, false)).count();
    assert_eq!(attempts, choices * (wrist_ble::policy::chip::RESETS_PER_HOUR + 1));
    let resets = s.core.counters.resets;
    for hour in 1..=3 {
        s.run_for(Millis::mins(60));
        assert!(s.line().contains("phone=fault(baseline-refused)"), "{}", s.line());
        assert_eq!(submitted(&s, |op| matches!(op, Op::Advertise(_))).len(), attempts + choices * hour);
        assert_eq!(s.core.counters.resets, resets);
    }
}

#[test]
fn a_chip_that_keeps_resetting_ends_in_a_fault() {
    let mut s = Sim::started(7, on(Power::Battery));
    for _ in 0..=wrist_ble::policy::chip::RESETS_PER_HOUR {
        s.fake.reset(ResetCause::Watchdog);
        s.run_for(Millis::mins(5));
    }
    assert!(s.line().contains("phone=fault(kept-resetting)"), "{}", s.line());
}

/// Linux check 8 (install 252): the chip restarted under an encrypted phone link, into its
/// updater, and the watch stayed silent. Whatever the reason, the core starts it again, advertises,
/// and the phone comes back encrypted; one restart, so no fault.
#[test]
fn a_chip_restart_under_a_live_link_is_recovered() {
    for cause in [ResetCause::PowerOn, ResetCause::Watchdog, ResetCause::Brownout, ResetCause::Updater] {
        for seed in 0..8 {
            let mut s = Sim::started(seed, on(Power::Battery));
            s.fake.phone_arrives(Phone::new(Os::Android, 1));
            s.run_for(Millis::secs(30));
            assert!(s.fake.phone_link().is_some_and(|(_, encrypted)| encrypted), "{cause:?} seed {seed}: {}", s.line());
            s.fake.reboot(cause);
            s.run_for(Millis::secs(2));
            assert!(!s.line().contains("fault"), "{cause:?} seed {seed}: {}", s.line());
            s.run_for(Millis::secs(30));
            assert!(s.fake.phone_link().is_some_and(|(_, encrypted)| encrypted), "{cause:?} seed {seed}: {}", s.line());
            assert_eq!(s.status().phone, PhoneStatus::Connected, "{cause:?} seed {seed}");
            assert_eq!(s.core.counters.resets, 1, "{cause:?} seed {seed}");
        }
    }
}

/// The ready event after a reset was lost: the chip is started again at once, not left silent
/// until the start's deadline.
#[test]
fn ready_lost_after_a_reset() {
    for seed in 0..20 {
        let mut s = Sim::started(seed, on(Power::Battery));
        s.fake.reset(ResetCause::Crash);
        s.run_for(Millis(0));
        s.fake.lose_events(1);
        s.run_for(Millis::secs(2));
        assert!(s.fake.advertising().is_some(), "seed {seed}: {}", s.line());
        s.run_for(Millis::mins(1));
    }
}

// --- With a strap: the central role ---

#[test]
fn l2cap_answer_rejected_on_air() {
    let range = ParamRange { interval_min: Duration::from_u16(144), interval_max: Duration::from_u16(176), latency: 0, timeout: Duration::from_u16(600) };
    let mut s = Sim::new(11);
    s.fake.sensor_on(Sensor { asks: Some((Millis::secs(2), range)), ..Sensor::strap(1) });
    s.goals(with_strap(Power::Battery, HR));
    s.run_for(Millis::secs(30));
    assert!(live(&s), "{}", s.line());
    assert_eq!(s.core.counters.refused_peer_requests, 1);
    assert_eq!(submitted(&s, |op| matches!(op, Op::AnswerParamRequest(_, None))).len(), 1);
}

#[test]
fn phone_leaves_beside_live_strap() {
    for power in [Power::Cable, Power::Battery] {
        let mut s = Sim::new(12);
        s.fake.sensor_on(Sensor::strap(1));
        s.goals(with_strap(power, HR));
        s.fake.phone_arrives(Phone::new(Os::Linux, 1));
        s.run_for(Millis::secs(30));
        assert!(live(&s), "{}", s.line());
        s.fake.phone_leaves(0);
        s.run_for(Millis::secs(30));
        assert!(s.fake.advertising().is_some());
        assert!(live(&s) || matches!(strap_state(&s), PeerState::Stopped(_)), "{}", s.line());
    }
}

#[test]
fn strap_on_battery_discovery() {
    for seed in 0..10 {
        let mut s = Sim::new(seed);
        s.fake.sensor_on(Sensor::strap(1));
        s.goals(with_strap(Power::Battery, HR));
        s.run_for(Millis::secs(5));
        assert!(live(&s), "seed {seed}: {}", s.line());
        assert_eq!(s.core.counters.timed_out, 0);
    }
}

#[test]
fn hangup_loop_gives_up() {
    let mut s = Sim::new(14);
    s.fake.sensor_on(Sensor { hangs_up_after: Some(Millis(500)), ..Sensor::strap(1) });
    s.goals(with_strap(Power::Battery, HR));
    s.run_for(Millis::mins(4));
    assert!(!matches!(strap_state(&s), PeerState::Stopped(_)), "{}", s.line());
    s.run_for(Millis::mins(2));
    assert_eq!(strap_state(&s), PeerState::Stopped(wrist_ble::policy::peripheral::StopReason::KeptDropping));
}

/// Beside a phone that left, a strap that drops once live stays within the commands of a minute.
#[test]
fn a_strap_that_keeps_dropping_leaves_no_room_for_turns() {
    for (power, hangs_up_after) in [Power::Cable, Power::Battery].into_iter().flat_map(|p| [3, 6, 10].map(|s| (p, Millis::secs(s)))) {
        let mut s = Sim::started(1, on(power));
        s.fake.phone_arrives(Phone::new(Os::Linux, 1));
        s.run_for(Millis::secs(20));
        s.fake.phone_leaves(0);
        s.run_for(Millis::secs(90));
        assert!(s.core.takes_turns(s.now));
        s.fake.sensor_on(Sensor { hangs_up_after: Some(hangs_up_after), ..Sensor::strap(1) });
        s.goals(with_strap(power, HR));
        s.run_for(Millis::mins(5));
        assert!(s.core.counters.resets == 0, "{:?}", s.core.counters);
    }
}

#[test]
fn service_appears_late() {
    let mut s = Sim::new(15);
    s.fake.sensor_on(Sensor { service_after: Millis::secs(25), ..Sensor::strap(1) });
    s.goals(with_strap(Power::Cable, HR));
    s.run_for(Millis::secs(5));
    assert!(matches!(strap_state(&s), PeerState::Rechecking { .. }), "{}", s.line());
    s.run_for(Millis::secs(40));
    assert!(live(&s), "{}", s.line());
}

#[test]
fn power_flip_with_live_strap() {
    let mut s = Sim::new(17);
    s.fake.sensor_on(Sensor::strap(1));
    s.goals(with_strap(Power::Battery, HR));
    s.run_for(Millis::secs(30));
    for i in 0..10 {
        s.power(if i % 2 == 0 { Power::Cable } else { Power::Battery });
        s.run_for(Millis::secs(20));
        assert!(live(&s), "{}", s.line());
    }
    assert_eq!(s.core.counters.refused, 0);
}

#[test]
fn advertise_while_initiating() {
    let mut s = Sim::new(18);
    s.goals(with_strap(Power::Battery, HR));
    s.run_for(Millis::mins(3));
    assert_ne!(submitted(&s, |op| matches!(op, Op::Connect(..))).len(), 0);
    assert_eq!(s.core.counters.refused, 0);
}

#[test]
fn flapping_strap_75pct() {
    let mut s = Sim::new(19);
    s.fake.sensor_on(Sensor { delivers_percent: 75, hangs_up_after: Some(Millis::secs(40)), ..Sensor::strap(1) });
    s.goals(with_strap(Power::Battery, HR));
    let mut unstable = false;
    for _ in 0..60 {
        s.run_for(Millis::secs(10));
        assert!(!matches!(strap_state(&s), PeerState::Stopped(_)), "{}", s.line());
        unstable |= matches!(strap_state(&s), PeerState::Unstable { .. });
    }
    assert!(unstable);
}

#[test]
fn first_connect_3e() {
    for seed in 0..20 {
        let mut s = Sim::new(seed);
        s.fake.sensor_on(Sensor { not_established_permille: 500, ..Sensor::strap(1) });
        s.goals(with_strap(Power::Battery, HR));
        s.run_for(Millis::secs(8));
        assert!(live(&s), "seed {seed}: {}", s.line());
    }
}

#[test]
fn reset_with_strap_chosen() {
    let mut s = Sim::new(21);
    s.fake.sensor_on(Sensor::strap(1));
    s.goals(with_strap(Power::Battery, HR));
    s.run_for(Millis::secs(30));
    s.fake.reset(ResetCause::Crash);
    s.run_for(Millis(100));
    assert!(matches!(strap_state(&s), PeerState::Reconnecting { .. } | PeerState::Finding { .. }), "{}", s.line());
    s.run_for(Millis::secs(30));
    assert!(live(&s), "{}", s.line());
}

#[test]
fn central_start_in_phone_settle() {
    for seed in 0..20 {
        let mut s = Sim::new(seed);
        s.fake.sensor_on(Sensor::strap(1));
        s.fake.phone_arrives(Phone::new(Os::Android, 1));
        s.goals(with_strap(Power::Cable, HR));
        s.run_for(Millis::secs(30));
        assert_eq!(s.core.counters.instant_passed, 0);
        assert!(live(&s), "seed {seed}: {}", s.line());
    }
}

#[test]
fn mic_on_sensor_encrypt() {
    let range = ParamRange { interval_min: Duration::from_u16(400), interval_max: Duration::from_u16(400), latency: 0, timeout: Duration::from_u16(600) };
    let mut s = Sim::new(23);
    s.fake.sensor_on(Sensor { asks: Some((Millis(100), range)), ..Sensor::strap(1) });
    s.goals(with_strap(Power::Battery, &HR_ENCRYPTED));
    s.run_for(Millis::secs(30));
    assert_eq!(s.core.counters.mic_failures, 0);
    assert!(live(&s), "{}", s.line());
}

#[test]
fn fresh_link_length_failed() {
    let mut s = Sim::new(24);
    s.fake.diverge(Box::new(|a, c| (a.centrals() > 0 && matches!(c, Change::Advertise(Some(_)))).then_some(SchedKind::LengthFailed)));
    s.fake.sensor_on(Sensor::strap(1));
    s.fake.phone_arrives(Phone::new(Os::Linux, 1));
    s.goals(with_strap(Power::Cable, HR));
    s.run_for(Millis::secs(30));
    assert!(live(&s), "{}", s.line());
    s.fake.phone_leaves(0);
    s.run_for(Millis::mins(5));
    // Directed advertising is refused once, then each option beside a central link, then the
    // strap gives way.
    let beside = 1 + MENU.advertising.iter().filter(|c| c.when.matches(Power::Cable, true, false)).count();
    assert!(s.core.counters.divergences <= u32::try_from(beside).unwrap(), "{:?}", s.core.counters);
    assert!(s.fake.advertising().is_some() || matches!(strap_state(&s), PeerState::Stopped(_)), "{}", s.line());
}

#[test]
fn update_complete_with_error() {
    let mut s = Sim::new(25);
    s.fake.sensor_on(Sensor { refuses_updates: true, ..Sensor::strap(1) });
    s.goals(with_strap(Power::Battery, HR));
    s.run_for(Millis::mins(2));
    assert!(s.core.counters.update_failures >= 1);
    assert!(s.fake.advertising().is_some(), "{}", s.line());
}

/// A phone's own pace, not the core retrying.
#[test]
fn bonded_reconnects_back_to_back() {
    for power in [Power::Battery, Power::Cable] {
        let mut s = Sim::started(1, on(power));
        let mac = Phone { console: false, ..Phone::new(Os::Mac, 1) };
        for _ in 0..30 {
            let i = s.fake.phone_arrives(mac);
            while s.fake.phone_link().is_none() {
                s.run_for(Millis(10));
            }
            s.run_for(Millis(700));
            s.fake.phone_leaves(i);
            while s.fake.phone_link().is_some() {
                s.run_for(Millis(10));
            }
        }
        let asks = submitted(&s, |_| true);
        assert!(asks.len() > 60 && asks[asks.len() - 1].since(asks[0]) < Millis::mins(1), "{power:?}: {asks:?}");
        assert!(!s.tells.iter().any(|(_, t)| matches!(t, Tell::Alarm(_))), "{power:?}: {:?}", s.tells);
    }
}

/// A re-time the chip refuses, though the model admits it, leaves the strap live at the interval
/// it connected at, rather than given up as busy.
#[test]
fn retime_refused_keeps_the_strap() {
    let mut s = Sim::new(26);
    s.fake.diverge(Box::new(|_, c| matches!(c, Change::Retime { .. }).then_some(SchedKind::NewIntervalFailed)));
    s.fake.sensor_on(Sensor::strap(1));
    s.goals(with_strap(Power::Battery, HR));
    s.run_for(Millis::secs(45));
    assert!(live(&s), "{}", s.line());
    // Refused beside advertising, then once more with advertising stopped, then kept as it is.
    assert_eq!(s.core.counters.divergences, 2, "{:?}\n{}", s.core.counters, s.report());
    assert!(s.fake.advertising().is_some(), "{}", s.line());
}

/// Two straps that hang up as soon as they link spend their connections; a third, healthy one is
/// still tried and goes live, never stopped as not found.
#[test]
fn straps_that_keep_hanging_up_leave_a_healthy_one_its_turn() {
    for power in [Power::Cable, Power::Battery] {
        for seed in 0..6 {
            let mut s = Sim::new(seed);
            let strap = |n: u8| Sensor::strap(n);
            s.fake.sensor_on(Sensor { hangs_up_after: Some(Millis(1)), ..strap(1) });
            s.fake.sensor_on(Sensor { hangs_up_after: Some(Millis(1)), ..strap(2) });
            s.fake.sensor_on(strap(3));
            let want = |n: u8, priority: u8| Some(Want { profile: HR, peer: strap(n).addr, priority });
            s.goals(Goals { peripherals: [want(1, 1), want(2, 2), want(3, 3)], ..on(power) });
            s.run_for(Millis::mins(2));
            let third = s.status().peers[2].expect("wanted").state;
            assert!(matches!(third, PeerState::Live { .. } | PeerState::Unstable { .. }), "{power:?} seed {seed}: {}", s.line());
        }
    }
}

/// A strap and a rower whose links end as soon as they are set up: the bounded effort, checked at
/// every step, holds with one failing and with both.
#[test]
fn sensors_that_keep_hanging_up_stay_within_the_bounded_effort() {
    let failing = |s: Sensor| Sensor { hangs_up_after: Some(Millis(2_500)), ..s };
    let strap = failing(Sensor::strap(1));
    let rower = failing(rower(2));
    let wants = [Some(Want { profile: HR, peer: strap.addr, priority: 0 }), Some(Want { profile: &CONCEPT2, peer: rower.addr, priority: 1 })];
    for power in [Power::Cable, Power::Battery] {
        for (phone, both, seed) in (0..24).map(|n| (n % 2 == 0, n % 4 < 2, n)) {
            let mut s = Sim::new(seed);
            s.fake.sensor_on(strap);
            s.fake.sensor_on(rower);
            if phone {
                s.fake.phone_arrives(Phone::new(Os::Android, 1));
            }
            s.goals(Goals { peripherals: [wants[0], wants[1].filter(|_| both), None], ..on(power) });
            s.run_for(GIVE_UP + Millis::mins(1));
            for w in wants.iter().take(1 + usize::from(both)).flatten() {
                let sought = submitted(&s, |op| matches!(op, Op::Connect(p, _) if *p == w.peer)).len();
                assert!(sought >= 6, "{power:?} seed {seed}: {sought} for {:?}", w.peer);
            }
        }
    }
}

/// The chip holds two centrals (HARDWARE.md). The second is linked beside the first, the console
/// stays the first's until it leaves and is then the second's, and the watch advertises again
/// only once both have gone.
#[test]
fn a_second_phone_connects_while_the_first_is_up() {
    for seed in 0..10 {
        let mut s = Sim::started(seed, on(Power::Cable));
        s.fake.phone_arrives(Phone::new(Os::Android, 1));
        s.run_for(Millis::secs(5));
        assert!(s.console_attached(), "seed {seed}");
        let second = s.fake.phone_joins(Phone::new(Os::Linux, 2));
        s.run_for(Millis::secs(10));
        assert_eq!(s.status().links, [Some(PhoneStatus::Connected); 2], "seed {seed}\n{}", s.report());
        assert!(s.line().starts_with("[ble] status phone=connected+connected "), "seed {seed}: {}", s.line());
        assert!(s.console_attached(), "seed {seed}");
        let (first, joined) = (s.fake.link_of(0).expect("the first"), s.fake.link_of(second).expect("the second"));
        s.fake.phone_leaves(0);
        s.run_for(Millis::secs(30));
        assert_eq!(s.status().phone, PhoneStatus::Connected, "seed {seed}");
        assert_eq!((s.core.state.phones.slot(first), s.core.state.phones.first().map(|l| l.link)), (None, Some(joined)), "seed {seed}");
        assert!(s.fake.advertising().is_none(), "seed {seed}: advertising beside a link no slot was freed for");
        assert!(s.console_attached(), "seed {seed}: the second's own subscription");
        s.fake.phone_leaves(second);
        s.run_for(Millis::secs(5));
        assert!(matches!(s.status().phone, PhoneStatus::Discoverable { .. }), "seed {seed}: {}", s.line());
        assert!(s.fake.advertising().is_some(), "seed {seed}");
    }
}

fn rower(n: u8) -> Sensor {
    Sensor { service: CONCEPT2.service, characteristic: CONCEPT2.subscribe[0], ..Sensor::strap(n) }
}

/// A strap at the edge of range, beside a chosen rower that is switched off: the attempts at the
/// rower link nothing, so take no connection from the strap.
#[test]
fn an_absent_rower_leaves_a_strap_its_connections() {
    let not_live = |seed, wants| {
        let mut s = Sim::new(seed);
        s.fake.sensor_on(Sensor { hangs_up_after: Some(Millis::secs(15)), ..Sensor::strap(1) });
        s.goals(Goals { workout: true, peripherals: wants, ..on(Power::Cable) });
        (0..600).filter(|_| {
            s.run_for(Millis::secs(1));
            !live(&s)
        }).count()
    };
    let strap = Some(Want { profile: HR, peer: Sensor::strap(1).addr, priority: 0 });
    let absent = Some(Want { profile: &CONCEPT2, peer: rower(2).addr, priority: 1 });
    for seed in 0..5 {
        let (alone, beside) = (not_live(seed, [strap, None, None]), not_live(seed, [strap, absent, None]));
        assert!(beside < alone * 3 / 2, "seed {seed}: {beside} s not live beside it, {alone} s alone");
    }
}

/// A rower's address given for the strap by mistake, then chosen as the rower.
#[test]
fn a_rower_first_given_as_the_strap_is_reached_as_the_rower() {
    let pm5 = rower(2);
    let as_rower = Some(Want { profile: &CONCEPT2, peer: pm5.addr, priority: 1 });
    for wait in [5, 60] {
        let mut s = Sim::started(1, on(Power::Cable));
        s.fake.sensor_on(pm5);
        let mut g = on(Power::Cable);
        g.peripherals[0] = Some(Want { profile: HR, peer: pm5.addr, priority: 0 });
        s.goals(g);
        s.run_for(Millis::secs(wait));
        g.peripherals[1] = as_rower;
        s.goals(g);
        s.run_for(Millis::mins(2));
        let peers = s.status().peers;
        assert!(peers[1].is_some_and(|p| p.state == PeerState::Idle), "after {wait} s: {peers:?}");
        assert!(peers[0].is_some_and(|p| p.state == PeerState::Incompatible), "after {wait} s: {peers:?}");
    }
}
