//! The status on the console: when it changes by time alone, and which changes print a line.

mod common;

use common::*;
use wrist_ble::policy::phone;
use wrist_ble::policy::plan::{Conflict, Verdict};
use wrist_ble::policy::status::{next_change, status, PeerStatus, PhoneStatus, Status, StatusLog, LOG_GAP};
use wrist_ble::policy::State;
use wrist_ble::{Millis, PairingStep};

/// Every millisecond in `0..to` at which the shape changes is the change `next_change` named a
/// millisecond before, and it names none that doesn't come.
fn changes_only_when_named(state: &State, to: u64) -> usize {
    let mut seen = 0;
    for ms in 1..to {
        let (before, now) = (t(ms - 1), t(ms));
        let changed = status(state, before).shape() != status(state, now).shape();
        let named = next_change(state, before);
        assert!(named.is_none_or(|at| at > before), "named the past at {ms}");
        if changed {
            seen += 1;
            assert_eq!(named, Some(now), "a change at {ms} ms not named");
        } else if named == Some(now) {
            panic!("named a change at {ms} ms that didn't come");
        }
    }
    seen
}

#[test]
fn a_link_left_unencrypted_turns_unsecured_when_named() {
    let mut state = ready(t(0));
    phone_up(&mut state, t(1_000));
    assert_eq!(changes_only_when_named(&state, 12_000), 1);
    assert_eq!(next_change(&state, t(2_000)), Some(t(1_000) + phone::ASK_TO_PAIR_AFTER + Millis(1)));
}

#[test]
fn a_planned_gap_turns_unreachable_when_named() {
    let mut state = ready(t(0));
    state.phone_verdict = Verdict::Busy(Conflict::Scan);
    assert_eq!(changes_only_when_named(&state, 10_000), 1);
}

#[test]
fn nothing_is_named_while_nothing_changes_by_time() {
    let mut state = ready(t(0));
    state.radio.advertising = Some(ADV_995);
    assert_eq!(next_change(&state, t(10_000)), None);
    assert_eq!(changes_only_when_named(&state, 10_000), 0);
}

#[test]
fn a_peripheral_is_looked_at_each_log_gap() {
    let ctx = ctx(&HR);
    let state = with_peer(ready(t(0)), &HR, live(&ctx, t(0)));
    assert_eq!(next_change(&state, t(5_000)), Some(t(5_000) + LOG_GAP));
}

#[test]
fn the_shape_keeps_what_changes_and_drops_ages() {
    let mut state = ready(t(0));
    phone_up(&mut state, t(0));
    assert_eq!(status(&state, t(6_000)).shape(), status(&state, t(60_000)).shape());
    assert_ne!(status(&state, t(4_000)).shape(), status(&state, t(6_000)).shape());
    state.phones = state.phones.step(t(1_000), phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(123_456)))).0;
    assert_eq!(status(&state, t(2_000)).shape(), status(&state, t(20_000)).shape());
    let mut other = state;
    other.phones = ready(t(0)).phones;
    phone_up(&mut other, t(0));
    other.phones = other.phones.step(t(1_000), phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(654_321)))).0;
    assert_ne!(status(&state, t(2_000)).shape(), status(&other, t(2_000)).shape());
}

fn securing() -> Status {
    let mut state = ready(t(0));
    phone_up(&mut state, t(0));
    status(&state, t(0))
}

fn advertising() -> Status {
    let mut state = ready(t(0));
    state.radio.advertising = Some(ADV_995);
    status(&state, t(0))
}

#[test]
fn the_log_prints_the_first_status_then_only_changes() {
    let mut log = StatusLog::NEW;
    assert!(log.due(t(0), &advertising()));
    assert!(!log.due(t(5_000), &advertising()));
    assert!(log.due(t(6_000), &securing()));
    assert_eq!(log.next(), None);
}

#[test]
fn a_change_within_the_gap_is_held_until_it_ends() {
    let mut log = StatusLog::NEW;
    assert!(log.due(t(0), &advertising()));
    assert!(!log.due(t(400), &securing()));
    assert_eq!(log.next(), Some(t(0) + LOG_GAP));
    assert!(log.due(t(1_000), &securing()));
    assert_eq!(log.next(), None);
}

/// A flicker that is back where it was by the end of the gap prints nothing.
#[test]
fn a_change_undone_within_the_gap_prints_nothing() {
    let mut log = StatusLog::NEW;
    assert!(log.due(t(0), &advertising()));
    assert!(!log.due(t(300), &securing()));
    assert!(!log.due(t(600), &advertising()));
    assert_eq!(log.next(), None);
    assert!(!log.due(t(1_000), &advertising()));
}

/// The status as the radio goes is printed even within the gap, and holds nothing back.
#[test]
fn the_last_status_is_printed_whatever_the_gap() {
    let mut log = StatusLog::NEW;
    assert!(log.due(t(0), &advertising()));
    assert!(log.last(t(200), &securing()));
    assert_eq!(log.next(), None);
    assert!(!log.last(t(300), &securing()));
}

#[test]
fn an_encrypted_link_changes_by_no_time() {
    let mut state = ready(t(0));
    phone_up(&mut state, t(0));
    state.phones = state.phones.step(t(800), phone::Event::Encryption(phone(), true)).0;
    assert_eq!(next_change(&state, t(1_000)), None);
    assert_eq!(status(&state, t(1_000)).phone, PhoneStatus::Connected);
}

#[test]
fn the_shape_drops_a_peripherals_ages_and_the_drift() {
    let ctx = ctx(&HR);
    let machine = live(&ctx, t(0)).step(&ctx, t(100), bpm(72));
    let mut state = with_peer(ready(t(0)), &HR, machine);
    let (early, late) = (status(&state, t(500)), status(&state, t(900)));
    assert_ne!(early.peers, late.peers);
    assert_eq!(early.shape(), late.shape());
    state.drift_since = Some(t(0));
    let (early, late) = (status(&state, t(500)), status(&state, t(900)));
    assert_ne!(early.drift, late.drift);
    assert_eq!(early.shape(), late.shape());
}

/// Only a live peripheral's readings age; a search moves on its own deadlines.
#[test]
fn a_peripheral_that_cannot_change_by_time_wakes_nothing() {
    use wrist_ble::policy::peripheral::{Event, Peripheral};
    let ctx = ctx(&HR);
    for machine in [Peripheral::default(), Peripheral::default().step(&ctx, t(0), Event::Want)] {
        let state = with_peer(ready(t(0)), &HR, machine);
        assert_eq!(next_change(&state, t(5_000)), None);
        assert_eq!(status(&state, t(5_000)).shape(), status(&state, t(600_000)).shape());
    }
}

fn human(p: &PeerStatus) -> String {
    let mut line = String::new();
    p.write_human(&mut line).unwrap();
    line
}

/// One line for a person per peripheral state, each naming the peripheral, a stop naming the way on.
#[test]
fn each_peripheral_state_has_a_line_for_a_person() {
    use wrist_ble::policy::peripheral::StopReason;
    use wrist_ble::policy::profile::Kind;
    use wrist_ble::policy::status::PeerState;
    let s = |state| PeerStatus { kind: Kind::HeartRate, unit: "bpm", state };
    let cases = [
        (PeerState::Off, "[ble] hr: off"),
        (PeerState::Finding { slow: false, since: Millis(12_400) }, "[ble] hr: looking for it (12 s); wear it or turn it on"),
        (PeerState::Connecting, "[ble] hr: connecting"),
        (PeerState::Live { value: 72, age: Millis(800), current: true }, "[ble] hr: live, 72 bpm"),
        (PeerState::Reconnecting { since: Millis(12_000), attempts: 2 }, "[ble] hr: lost, reconnecting (attempt 2, 12 s)"),
        (PeerState::Rechecking { left: Some(Millis(7_100)) }, "[ble] hr: its service is missing; looking again in 8 s"),
        (PeerState::Stopped(StopReason::NotFound), "[ble] hr: not found: stopped; `hr retry` looks again"),
        (PeerState::Stopped(StopReason::RadioBusy(Conflict::Scan)), "[ble] hr: can't connect while the radio is busy (scan); it tries again after"),
    ];
    for (state, line) in cases {
        assert_eq!(human(&s(state)), line);
    }
    let stops = [StopReason::NotFound, StopReason::KeptDropping, StopReason::PairingFailed, StopReason::Incompatible, StopReason::RadioBusy(Conflict::Phone)];
    for r in stops {
        let line = human(&s(PeerState::Stopped(r)));
        assert!(line.starts_with("[ble] hr: ") && line.contains("stop") || line.contains("tries again"), "{line}");
    }
}

/// A peripheral's line is printed for each change of its shape, held to the log's gap, each
/// peripheral on its own, and none for a slot let go.
#[test]
fn a_peripherals_line_prints_on_each_change_of_its_shape() {
    use wrist_ble::policy::status::PeerLog;
    let ctx = ctx(&HR);
    let mut log = PeerLog::NEW;
    let state = with_peer(ready(t(0)), &HR, live(&ctx, t(0)));
    let first = status(&state, t(0));
    assert_eq!(log.due(t(0), &first), [true, false, false]);
    // Its age and reading move; its shape does not.
    assert_eq!(log.due(t(500), &status(&state, t(500))), [false; 3]);
    assert_eq!(log.next(), None);
    let mut quiet = status(&state, t(600));
    let p = quiet.peers[0].as_mut().unwrap();
    p.state = wrist_ble::policy::status::PeerState::Off;
    assert_eq!(log.due(t(600), &quiet), [false; 3], "held within the gap");
    assert_eq!(log.next(), Some(t(0) + LOG_GAP));
    assert_eq!(log.due(t(0) + LOG_GAP, &quiet), [true, false, false]);
    let gone = Status { peers: [None; 3], ..quiet };
    assert_eq!(log.due(t(5_000), &gone), [false; 3]);
    assert_eq!(log.due(t(5_001), &quiet), [true, false, false], "a slot chosen again prints at once");
}

/// A reading going stale and fresh again changes no line for a person.
#[test]
fn a_reading_turning_current_again_prints_no_line_for_a_person() {
    use wrist_ble::policy::status::{PeerLog, PeerState};
    let ctx = ctx(&HR);
    let mut log = PeerLog::NEW;
    let mut s = status(&with_peer(ready(t(0)), &HR, live(&ctx, t(0))), t(0));
    let p = s.peers[0].as_mut().unwrap();
    p.state = PeerState::Live { value: 72, age: Millis(100), current: true };
    assert_eq!(log.due(t(0), &s), [true, false, false]);
    s.peers[0].as_mut().unwrap().state = PeerState::Live { value: 72, age: Millis(2_500), current: false };
    assert_eq!(log.due(t(5_000), &s), [false; 3]);
}
