//! The core on the fake chip: the phone's side, end to end.

use std::panic::{catch_unwind, AssertUnwindSafe};

use wrist_ble::{Millis, Op};
use wrist_ble::policy::engine::Input;
use wrist_ble::policy::goals::{Goals, Power};
use wrist_ble::policy::phone::{Security, ASK_TO_PAIR_AFTER};
use wrist_ble_sim::fake::Note;
use wrist_ble_sim::peers::{Keys, Os, Phone};
use wrist_ble_sim::sim::{on, Sim};
use wrist_bluenrg2::shadow::menu::MENU;

#[test]
fn the_watch_advertises_and_a_bonded_phone_connects() {
    let mut s = Sim::started(1, on(Power::Battery));
    assert!(s.line().contains("phone=discoverable(1022ms)"), "{}", s.line());
    s.fake.phone_arrives(Phone::new(Os::Linux, 1));
    s.run_for(Millis::secs(5));
    assert!(s.line().contains("phone=connected"), "{}\n{}", s.line(), s.report());
    s.fake.phone_leaves(0);
    s.run_for(Millis::secs(1));
    assert!(s.line().contains("phone=discoverable(1022ms)"), "{}", s.line());
    s.power(Power::Cable);
    s.run_for(Millis::secs(1));
    assert!(s.line().contains("phone=discoverable(100ms)"), "{}", s.line());
    assert_eq!(s.core.phone_want(wrist_ble::ConnHandle::new(0x0801)), Some(MENU.phone[0].params), "the cable's ask of the phone");
    s.run_for(Millis::mins(2));
}


#[test]
fn a_transfer_keeps_the_cables_timing_for_the_phone_whatever_the_power_source() {
    let mut s = Sim::started(1, on(Power::Cable));
    s.timing(Power::Cable, true);
    s.power(Power::Battery);
    assert_eq!(s.core.phone_want(wrist_ble::ConnHandle::new(0x0801)), Some(MENU.phone[0].params), "unplugged during a transfer");
    s.timing(Power::Battery, false);
    s.power(Power::Cable);
    s.power(Power::Battery);
    assert_eq!(s.core.phone_want(wrist_ble::ConnHandle::new(0x0801)), Some(MENU.phone[1].params), "unplugged after a transfer");
}

#[test]
fn on_cable_power_the_watch_advertises_fast() {
    let s = Sim::started(1, on(Power::Cable));
    assert!(s.line().contains("phone=discoverable(100ms)"), "{}", s.line());
    assert_eq!(s.core.phone_want(wrist_ble::ConnHandle::new(0x0801)), Some(MENU.phone[0].params), "the cable's ask of the phone");
}

#[test]
fn an_input_reaches_the_core() {
    let mut s = Sim::started(1, on(Power::Battery));
    s.input(Input::Goals(Goals::OFF));
    s.run_for(Millis::secs(1));
    assert!(s.line().contains("phone=off"), "{}", s.line());
}

/// Runs in steps of 10 ms until the phone's link is up, failing if a minute of steps does not
/// bring it up.
fn linked(s: &mut Sim) {
    for _ in 0..6_000 {
        if s.fake.phone_link().is_some() {
            return;
        }
        s.run_for(Millis(10));
    }
    panic!("the phone never connected\n{}", s.report());
}

#[test]
fn a_bonded_phone_slow_to_encrypt_is_asked_once_and_never_paired_again() {
    let mut s = Sim::started(1, on(Power::Battery));
    s.fake.phone_arrives(Phone { encrypts_unasked: false, ..Phone::new(Os::Linux, 1) });
    linked(&mut s);
    let Some(&l) = s.core.state.phones.first() else { panic!("the core has no phone link") };
    let asks = |s: &Sim| s.fake.notes.iter().filter(|(_, n)| matches!(n, Note::Submitted { op: Op::RequestSecurity(_), .. })).count();
    s.run_until(l.since + ASK_TO_PAIR_AFTER - Millis(1));
    assert_eq!((asks(&s), s.core.state.phones.first().map(|l| l.security)), (0, Some(Security::Unsecured)), "{}", s.report());
    s.run_for(Millis::secs(1));
    assert!(matches!(s.core.state.phones.first(), Some(l) if l.security == Security::Secure), "{}", s.report());
    s.run_for(Millis::mins(2));
    assert_eq!(asks(&s), 1, "{}", s.report());
    assert_eq!(s.core.state.phones.first().map(|k| k.link), Some(l.link), "{}", s.report());
    let tally = &s.core.tally;
    assert_eq!((tally.failures.total(), tally.pairings_ok), (0, 1), "{}", s.report());
}

/// At one instant the radio's events go in before the core's own timer, so a timer never acts on
/// a state the radio has already moved on from.
#[test]
fn at_one_instant_the_radio_goes_before_the_core_timer() {
    let mut s = Sim::started(1, on(Power::Battery));
    s.fake.phone_arrives(Phone { keys: Keys::None, ..Phone::new(Os::Linux, 1) });
    linked(&mut s);
    let Some(&l) = s.core.state.phones.first() else { panic!("the core has no phone link") };
    let ask = l.since + ASK_TO_PAIR_AFTER;
    s.run_until(ask - Millis(1));
    s.fake.sync(ask);
    s.fake.unknown(0x0C99);
    s.run_until(ask);
    let report = s.report();
    let lines: Vec<&str> = report.lines().collect();
    let radio = lines.iter().position(|l| l.starts_with(&format!("{:>9} Radio(Unknown", ask.0)));
    let tick = lines.iter().position(|l| l.starts_with(&format!("{:>9} Tick", ask.0)));
    assert!(matches!((radio, tick), (Some(r), Some(t)) if r < t), "{report}");
}

#[test]
#[should_panic(expected = "the core spins")]
fn a_core_stepped_without_end_at_one_instant_fails_the_run() {
    let mut s = Sim::started(1, on(Power::Battery));
    for _ in 0..10_000 {
        s.input(Input::Tick);
    }
}

#[test]
fn a_failing_run_names_the_check_and_shows_the_recent_trace() {
    let mut s = Sim::started(1, on(Power::Battery));
    s.fake.submit(Op::Advertise(None)).unwrap();
    let e = catch_unwind(AssertUnwindSafe(|| s.run_for(Millis::secs(5)))).unwrap_err();
    let e = e.downcast_ref::<String>().unwrap();
    assert!(e.starts_with("seed 1: reachable: a gap"), "{e}");
    assert!(e.lines().any(|l| l.starts_with("        0 Goals(") && l.ends_with("-> Start(StartId(1)) ")), "{e}");
    assert!(e.lines().any(|l| l.contains("Started(StartId(1), Ok(") && l.contains("-> Advertise(Some(")), "{e}");
}

#[test]
fn the_trace_keeps_the_recent_steps_and_lets_the_oldest_go() {
    let mut s = Sim::started(1, on(Power::Battery));
    let first = s.report().lines().next().unwrap().to_owned();
    for _ in 0..1_000 {
        s.run_for(Millis(1));
        s.input(Input::Tick);
    }
    let report = s.report();
    let last = format!("{:>9} Tick -> ", s.now.0);
    assert_eq!(report.lines().last(), Some(last.as_str()), "{report}");
    assert!(report.lines().count() > 1, "{report}");
    assert!(!report.contains(&first), "{report}");
}

/// A snapshot carries no advertising interval, and needs none while a new interval is a stop then a
/// start (`a_new_advertising_interval_is_a_stop_then_a_start`).
#[test]
fn a_new_interval_whose_events_are_lost_leaves_the_core_at_the_chips() {
    // The stop's outcome lost, then the start's too.
    for lost in 1..=2 {
        for (from, to) in [(Power::Battery, Power::Cable), (Power::Cable, Power::Battery)] {
            let mut s = Sim::started(1, on(from));
            s.fake.lose_events(lost);
            s.power(to);
            s.run_for(Millis::mins(1));
            assert_eq!(s.core.state.radio.advertising, s.fake.advertising(), "{lost} lost, {from:?} to {to:?}\n{}", s.report());
            assert_eq!(s.core.counters.divergences, 0, "{lost} lost, {from:?} to {to:?}\n{}", s.report());
            assert_eq!(s.core.counters.resets, 0, "{lost} lost, {from:?} to {to:?}\n{}", s.report());
        }
    }
}

/// A stop the chip took has stopped it, whether or not its outcome reaches the core.
#[test]
fn a_stop_whose_outcome_is_lost_with_no_snapshot_shows_no_advertising() {
    for (from, to) in [(Power::Battery, Power::Cable), (Power::Cable, Power::Battery)] {
        let mut s = Sim::started(1, on(from));
        s.snapshots_fail = true;
        s.fake.lose_events(1);
        s.power(to);
        s.run_for(Millis::mins(1));
        let case = format!("{from:?} to {to:?}");
        assert_ne!(s.core.counters.timed_out, 0, "{case}: nothing was lost\n{}", s.report());
        assert_eq!(s.core.state.radio.advertising, s.fake.advertising(), "{case}\n{}", s.report());
    }
}

/// With no snapshot to settle a start's lost outcome, the chip may be advertising where the core
/// has no record of it: the core stops before it starts again.
#[test]
fn a_start_whose_outcome_is_lost_with_no_snapshot_leaves_the_core_at_the_chips() {
    for (from, to) in [(Power::Battery, Power::Cable), (Power::Cable, Power::Battery)] {
        let mut s = Sim::started(1, on(from));
        s.snapshots_fail = true;
        s.power(to);
        // The stop done, the start taken; its outcome is the next event.
        s.run_for(Millis(1));
        assert!(matches!(s.core.pending().map(|p| p.op), Some(Op::Advertise(Some(_)))), "{}", s.report());
        s.fake.lose_events(1);
        s.run_for(Millis::mins(1));
        let case = format!("{from:?} to {to:?}");
        assert_ne!(s.core.counters.timed_out, 0, "{case}: nothing was lost\n{}", s.report());
        assert_eq!(s.core.state.radio.advertising, s.fake.advertising(), "{case}\n{}", s.report());
        assert_eq!(s.core.counters.refused, 0, "{case}\n{}", s.report());
        assert_eq!(s.core.counters.resets, 0, "{case}\n{}", s.report());
    }
}

/// Reads of the bonds that fail keep the watch closed, advertising nothing, and the firmware
/// reads again as the core's backoff runs out, until one succeeds.
#[test]
fn failed_reads_of_the_bonds_close_the_watch_until_a_read_succeeds() {
    let mut s = Sim::new(1);
    s.bond_reads_fail = 3;
    s.goals(on(Power::Battery));
    s.run_for(Millis::secs(6));
    assert_eq!((s.fake.advertising(), s.bond_reads_fail), (None, 0), "{}", s.report());
    assert!(s.line().ends_with(" pairing=locked"), "{}", s.line());
    s.run_for(Millis::secs(2));
    assert_eq!(s.fake.advertising().and_then(|a| a.admits), Some(wrist_ble::Admits::Anyone), "{}", s.report());
    assert!(s.line().ends_with(" pairing=open"), "{}", s.line());
    s.run_for(Millis::mins(2));
}
