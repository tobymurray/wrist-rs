//! The console's counts of what went wrong: kept as the core judges it, and the line.

mod common;

use common::*;
use wrist_ble::policy::chip::{Action, StartId};
use wrist_ble::Lost;
use wrist_ble::policy::engine::{Core, Input};
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power};
use wrist_ble::policy::phone;
use wrist_ble::policy::plan::{Conflict, Verdict};
use wrist_ble::policy::tally::{Counts, Restart, Tally, COMMAND_WINDOW, EARLY_END, PEAK_KEPT};
use wrist_ble::policy::State;
use wrist_ble::{
    AddrKind, BdAddr, Duration, Failure, FailureKind, LeConnRole, LinkParams, Op, OpId, Outcome, PairingEvent, PairingStep, PeerAddr,
    LinkStatus, RadioEvent, ResetCause, Reason, Snapshot, MAX_LINKS,
};
use wrist_bluenrg2::shadow::menu::MENU;
use wrist_bluenrg2::{Scheduler, CAPABILITIES};

fn quiet() -> State {
    let mut s = ready(t(0));
    s.radio.advertising = Some(ADV_995);
    s
}

fn with_phone(secure: bool) -> State {
    let mut s = quiet();
    phone_up(&mut s, t(0));
    if secure {
        s.phones = s.phones.step(t(0), phone::Event::Encryption(phone(), true)).0;
    }
    s
}

fn line(tally: &Tally, now: u64) -> String {
    let mut w = String::new();
    tally.write_line(&mut w, t(now)).unwrap();
    w
}

fn down(reason: u8) -> Input {
    Input::Radio(RadioEvent::LinkDown { link: phone(), reason: Reason(reason) })
}

#[test]
fn nothing_counted_says_so() {
    assert_eq!(
        line(&Tally::NEW, 0),
        "[ble] counts: failures none; phone hang-ups none; pairings and bonded reconnects ok 0, pairings failed none; encryption failed none; \
         hung up within 10 s of encrypting none; \
         chip restarts none; alarms none; operations in a minute, phone links' own left out, at most 0; unreachable now 0 s, worst 0 s; plan drift now 0 s, worst 0 s"
    );
}

/// Interval requests the peer never answered are counted by peer: the phone's, a strap's, and
/// none for a link the core does not hold.
#[test]
fn interval_requests_never_answered_are_counted_by_peer() {
    let strap = wrist_ble::ConnHandle::new(0x0802);
    let mut state = with_phone(true);
    let params = wrist_ble::ConnParams::new(40, 40, 0, 400, 4).unwrap();
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    state.centrals.links[0] = Some(wrist_ble::policy::CentralLink { link: strap, peer, slot: 0, params, granted: None, asks: wrist_ble::policy::Asks::OPEN });
    let mut tally = Tally::NEW;
    tally.step(t(0), &Input::Tick, &state, None);
    assert!(!line(&tally, 0).contains("never answered"));
    for link in [phone(), strap, strap, wrist_ble::ConnHandle::new(0x0803)] {
        tally.step(t(100), &Input::Radio(RadioEvent::ParamsUnanswered { link }), &state, None);
    }
    assert_eq!(tally.unanswered, [1, 2]);
    assert!(line(&tally, 200).contains("; interval requests never answered: phone 1, straps 2; "), "{}", line(&tally, 200));
}

#[test]
fn failures_are_counted_by_kind_and_code() {
    let mut tally = Tally::NEW;
    tally.failure(Failure { kind: FailureKind::Busy, native: 0x0C });
    tally.failure(Failure { kind: FailureKind::Busy, native: 0x0C });
    tally.failure(Failure { kind: FailureKind::Schedule(wrist_ble::SchedKind::NoSlot), native: 0x85 });
    assert!(line(&tally, 0).starts_with("[ble] counts: failures busy/0C x2 schedule-no-slot/85 x1; "));
}

#[test]
fn counts_past_their_rows_go_to_other() {
    let mut c = Counts::<u8, 2>::NEW;
    for k in [1, 2, 1, 3, 4] {
        c.add(k);
    }
    assert_eq!(c.rows, [Some((1, 2)), Some((2, 1))]);
    assert_eq!((c.other, c.total()), (2, 5));
    let mut tally = Tally::NEW;
    for native in 0..9 {
        tally.failure(Failure { kind: FailureKind::Busy, native });
    }
    assert!(line(&tally, 0).contains(" busy/07 x1 other x1; phone hang-ups none; "));
}

/// The core's phone link, however it came: a link a resync adopted is counted like any other.
#[test]
fn the_phones_hang_ups_follow_the_cores_link() {
    let mut tally = Tally::NEW;
    tally.step(t(0), &Input::Tick, &with_phone(false), None);
    tally.step(t(100), &down(0x13), &quiet(), None);
    tally.step(t(200), &down(0x13), &quiet(), None);
    tally.step(t(300), &Input::Radio(RadioEvent::LinkDown { link: sensor(), reason: Reason(0x08) }), &quiet(), None);
    assert_eq!(tally.hang_ups.rows[0], Some((0x13, 1)));
    assert_eq!(tally.hang_ups.total(), 1);
}

#[test]
fn a_hang_up_soon_after_encrypting_is_early() {
    let mut tally = Tally::NEW;
    let edge = u64::from(EARLY_END.0);
    for (start, after, reason) in [(0, edge, 0x08), (100_000, edge + 1, 0x16)] {
        tally.step(t(start), &Input::Tick, &with_phone(false), None);
        tally.step(t(start + 100), &Input::Tick, &with_phone(true), None);
        tally.step(t(start + 100 + after), &down(reason), &quiet(), None);
    }
    tally.step(t(200_000), &Input::Tick, &with_phone(false), None);
    tally.step(t(200_100), &down(0x3E), &quiet(), None);
    assert_eq!(tally.early_ends.rows[..2], [Some((0x08, 1)), None]);
    assert_eq!(tally.hang_ups.total(), 3);
}

#[test]
fn five_early_end_reasons_each_keep_a_row() {
    let mut tally = Tally::NEW;
    for (i, reason) in [0x13, 0x08, 0x16, 0x3D, 0x3E].into_iter().enumerate() {
        let at = i as u64 * 100_000;
        tally.step(t(at), &Input::Tick, &with_phone(false), None);
        tally.step(t(at + 100), &Input::Tick, &with_phone(true), None);
        tally.step(t(at + 200), &down(reason), &quiet(), None);
    }
    assert_eq!(tally.early_ends.other, 0);
    assert!(line(&tally, 500_000).contains("; hung up within 10 s of encrypting 13 x1 08 x1 16 x1 3D x1 3E x1; "));
}

#[test]
fn encryption_failures_by_status_are_tallied() {
    let mut tally = Tally::NEW;
    let failed = |link, status| Input::Radio(RadioEvent::Encryption { link, on: Err(Reason(status)) });
    tally.step(t(0), &Input::Tick, &with_phone(false), None);
    for (at, status) in [(1, 0x06), (2, 0x06), (3, 0x3D)] {
        tally.step(t(at), &failed(phone(), status), &with_phone(false), None);
    }
    tally.step(t(4), &failed(sensor(), 0x06), &with_phone(false), None);
    let reason = Input::Radio(RadioEvent::Pairing(PairingEvent { link: phone(), step: PairingStep::Failed(Some(Reason(0x0B))) }));
    tally.step(t(5), &reason, &with_phone(false), None);
    let line = line(&tally, 6);
    assert!(line.contains("pairings failed failed/0B x1 (last failed/0B from 06:05:04:03:02:01); encryption failed 06 x2 3D x1; "), "{line}");
}

#[test]
fn a_new_link_on_the_same_handle_is_not_the_old_ones_encryption() {
    let mut tally = Tally::NEW;
    tally.step(t(0), &Input::Tick, &with_phone(true), None);
    tally.step(t(100), &Input::Tick, &quiet(), None);
    tally.step(t(200), &Input::Tick, &with_phone(false), None);
    tally.step(t(300), &down(0x08), &quiet(), None);
    assert_eq!(tally.early_ends.total(), 0);
}

#[test]
fn a_pairing_that_timed_out_is_named_so() {
    let mut tally = Tally::NEW;
    let up = Input::Radio(RadioEvent::LinkUp { link: phone(), role: LeConnRole::Peripheral, peer: peer(), params: None });
    tally.step(t(0), &up, &with_phone(false), None);
    let failed = Input::Radio(RadioEvent::Pairing(PairingEvent { link: phone(), step: PairingStep::TimedOut }));
    tally.step(t(1), &failed, &with_phone(false), None);
    assert!(line(&tally, 1).contains("pairings failed timeout x1 (last timeout from 06:05:04:03:02:01); "), "{}", line(&tally, 1));
}

#[test]
fn pairings_on_the_phones_link_are_counted_with_the_last_failure() {
    let mut tally = Tally::NEW;
    let pair = |step| Input::Radio(RadioEvent::Pairing(PairingEvent { link: phone(), step }));
    tally.step(t(0), &pair(PairingStep::Complete), &quiet(), None);
    let up = Input::Radio(RadioEvent::LinkUp { link: phone(), role: LeConnRole::Peripheral, peer: peer(), params: None });
    tally.step(t(0), &up, &with_phone(false), None);
    for (i, step) in [PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(1)), PairingStep::Complete, PairingStep::Failed(None), PairingStep::LocalKeyMissing, PairingStep::PeerKeyMissing]
        .into_iter()
        .enumerate()
    {
        tally.step(t(i as u64 + 1), &pair(step), &with_phone(false), None);
    }
    assert_eq!(tally.pairings_ok, 1);
    assert!(line(&tally, 10).contains(
        "; pairings and bonded reconnects ok 1, pairings failed failed x1 local-key-missing x1 peer-key-missing x1 (last peer-key-missing from 06:05:04:03:02:01); "
    ));
}

#[test]
fn restarts_are_named() {
    let mut tally = Tally::NEW;
    tally.restart(Restart::Reset(ResetCause::Watchdog));
    tally.restart(Restart::StartFailed);
    assert!(line(&tally, 0).contains("; chip restarts reset-watchdog x1 start-failed x1; "));
}

#[test]
fn the_peak_is_the_most_operations_in_any_window() {
    let mut tally = Tally::NEW;
    let window = u64::from(COMMAND_WINDOW.0);
    for i in 0..20 {
        tally.step(t(30_000 + i * 1_000), &Input::Tick, &quiet(), Some(Op::CancelConnect));
    }
    for i in 0..20 {
        tally.step(t(window + i * 1_000), &Input::Tick, &quiet(), Some(Op::CancelConnect));
    }
    assert_eq!(tally.commands_peak, 40);
    for i in 0..PEAK_KEPT as u64 + 5 {
        tally.step(t(10 * window + i), &Input::Tick, &quiet(), Some(Op::CancelConnect));
    }
    assert_eq!(tally.commands_peak as usize, PEAK_KEPT);
    assert!(line(&tally, 0).contains(&format!("at most at least {PEAK_KEPT};")));
}

#[test]
fn an_unreachable_spell_is_measured_to_now_and_kept_at_its_worst() {
    let mut tally = Tally::NEW;
    let mut gap = ready(t(0));
    gap.phone_verdict = Verdict::Busy(Conflict::Scan);
    tally.step(t(4_000), &Input::Tick, &gap, None);
    assert!(line(&tally, 60_000).contains("unreachable now 60 s, worst 60 s"));
    tally.step(t(9_000), &Input::Tick, &quiet(), None);
    assert!(line(&tally, 60_000).contains("unreachable now 0 s, worst 9 s"));
    gap.phone_verdict = Verdict::NotWanted;
    tally.step(t(100_000), &Input::Tick, &gap, None);
    assert!(line(&tally, 200_000).contains("unreachable now 0 s, worst 9 s"));
}

#[test]
fn drift_is_measured_to_now_and_kept_at_its_worst() {
    let mut tally = Tally::NEW;
    let mut drifting = quiet();
    drifting.drift_since = Some(t(1_000));
    tally.step(t(2_000), &Input::Tick, &drifting, None);
    assert!(line(&tally, 30_000).ends_with("plan drift now 29 s, worst 29 s"));
    tally.step(t(6_000), &Input::Tick, &quiet(), None);
    assert!(line(&tally, 30_000).ends_with("plan drift now 0 s, worst 5 s"));
}

fn core_with_phone() -> Core<'static> {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    let g = Goals { radio_on: true, phone: PhoneGoal { discoverable: true, beside: false, link: Power::Battery }, power: Power::Battery, ..Goals::OFF };
    core.step(t(0), Input::Goals(g));
    let start = core.state.chip.starting().expect("a start");
    assert!(matches!(core.step(t(0), Input::Started(start, Ok(INFO))).op, Some(Op::Advertise(_))));
    core.step(t(0), Input::Submitted(Ok(OpId(1))));
    core.step(t(0), Input::Radio(RadioEvent::Done(OpId(1), Ok(Outcome::Done))));
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([9, 9, 9, 9, 9, 0xC0]) };
    let params = LinkParams { interval: Duration::from_u16(24), latency: 0, timeout: Duration::from_u16(500) };
    core.step(t(100), Input::Radio(RadioEvent::LinkUp { link: phone(), role: LeConnRole::Peripheral, peer, params: Some(params) }));
    core
}

/// The driver's end of an operation the core already let go with its link is not a failure.
#[test]
fn an_operation_ended_by_its_links_end_is_no_failure() {
    let mut core = core_with_phone();
    assert_eq!(core.step(t(10_000), Input::Tick).op, Some(Op::RequestSecurity(phone())));
    core.step(t(10_000), Input::Submitted(Ok(OpId(2))));
    core.step(t(10_100), down(0x13));
    core.step(t(10_200), Input::Radio(RadioEvent::Done(OpId(2), Err(Failure { kind: FailureKind::NotConnected, native: 0 }))));
    assert_eq!((core.tally.failures.total(), core.tally.hang_ups.total()), (0, 1));
}

/// An ask the chip refuses busy is held for the central's answer: ordinary work, not a failure.
#[test]
fn an_ask_held_for_the_centrals_answer_is_no_failure() {
    let mut core = core_with_phone();
    let asked = core.step(t(1_000), Input::Radio(RadioEvent::Encryption { link: phone(), on: Ok(true) })).op;
    assert!(matches!(asked, Some(Op::UpdateParams { .. })), "{asked:?}");
    let ms = 1_000;
    core.step(t(ms), Input::Submitted(Err(Failure { kind: FailureKind::Busy, native: 0x46 })));
    assert_eq!((core.counters.refused, core.tally.failures.total()), (1, 0));
}

/// A refusal the core counts as a failure is in the tally too.
#[test]
fn a_refusal_the_core_backs_off_from_is_a_failure() {
    let mut core = core_with_phone();
    assert_eq!(core.step(t(10_000), Input::Tick).op, Some(Op::RequestSecurity(phone())));
    core.step(t(10_000), Input::Submitted(Err(Failure { kind: FailureKind::Busy, native: 0x0C })));
    assert_eq!(core.tally.failures.rows[0], Some(((FailureKind::Busy, 0x0C), 1)));
}

/// A chip that comes up again by itself is a restart the core counts, and the tally with it.
#[test]
fn a_restart_is_counted_where_the_core_counts_it() {
    let mut core = core_with_phone();
    core.step(t(20_000), Input::Radio(RadioEvent::Ready(INFO)));
    assert_eq!((core.counters.resets, core.tally.restarts.total()), (1, 1));
}

/// Every event that restarts a chip starting or up is named, and no other is.
#[test]
fn restarts_are_named_by_what_the_core_was_told() {
    use wrist_ble::policy::chip::{ChipMachine, Event};
    assert_eq!(Restart::of(Event::Reset(ResetCause::Crash)), Some(Restart::Reset(ResetCause::Crash)));
    assert_eq!(Restart::of(Event::StartFailed), Some(Restart::StartFailed));
    assert_eq!(Restart::of(Event::BaselineRefused), Some(Restart::BaselineRefused));
    assert_eq!(Restart::of(Event::Tick), Some(Restart::Deadline));
    let starting = ChipMachine::OFF.step(CAPS, t(0), Event::RadioOn).0;
    let ready = starting.step(CAPS, t(0), Event::Ready(INFO)).0;
    let late = t(0) + CAPS.start_within;
    let events = [
        Event::RadioOn,
        Event::RadioOff,
        Event::Ready(INFO),
        Event::Reset(ResetCause::Crash),
        Event::StartFailed,
        Event::BaselineRefused,
        Event::BusySpent,
        Event::Retry,
        Event::Tick,
    ];
    for e in events {
        let restarts = [starting, ready].iter().any(|c| matches!(c.step(CAPS, late, e).1, Some(Action::Start(_))));
        assert_eq!(Restart::of(e).is_some(), restarts, "{e:?}");
    }
}

/// The peak can show I2 broken: more operations than I2 allows are told apart.
#[test]
fn the_peak_tells_a_breach_of_i2_apart() {
    use wrist_ble::policy::invariants::COMMANDS_PER_MINUTE;
    assert!(PEAK_KEPT > COMMANDS_PER_MINUTE as usize);
    let mut tally = Tally::NEW;
    for i in 0..=u64::from(COMMANDS_PER_MINUTE) {
        tally.step(t(i * 100), &Input::Tick, &quiet(), Some(Op::CancelConnect));
    }
    assert_eq!(tally.commands_peak, COMMANDS_PER_MINUTE + 1);
}

#[test]
fn operations_a_whole_window_apart_are_not_in_one_window() {
    let mut tally = Tally::NEW;
    tally.step(t(0), &Input::Tick, &quiet(), Some(Op::CancelConnect));
    tally.step(t(u64::from(COMMAND_WINDOW.0)), &Input::Tick, &quiet(), Some(Op::CancelConnect));
    assert_eq!(tally.commands_peak, 1);
}

/// The core's own timeout of an operation is a failure.
#[test]
fn an_operation_the_core_times_out_is_a_failure() {
    let mut core = core_with_phone();
    assert_eq!(core.step(t(10_000), Input::Tick).op, Some(Op::RequestSecurity(phone())));
    core.step(t(10_000), Input::Submitted(Ok(OpId(2))));
    core.step(t(400_000), Input::Tick);
    assert_eq!(core.counters.timed_out, 1);
    assert_eq!(core.tally.failures.rows[0], Some(((FailureKind::Timeout, 0), 1)));
}

/// A refusal for a link that ended before the answer came is the link's end, not a failure.
#[test]
fn a_refusal_for_a_link_already_gone_is_no_failure() {
    let mut core = core_with_phone();
    assert_eq!(core.step(t(10_000), Input::Tick).op, Some(Op::RequestSecurity(phone())));
    core.step(t(10_050), down(0x13));
    core.step(t(10_100), Input::Submitted(Err(Failure { kind: FailureKind::NotConnected, native: 0x02 })));
    assert_eq!((core.tally.failures.total(), core.tally.hang_ups.total()), (0, 1));
}

/// Time hidden is chosen: an unreachable spell after it starts where hiding ended.
#[test]
fn a_spell_after_hiding_starts_where_hiding_ended() {
    let mut tally = Tally::NEW;
    let mut gap = ready(t(0));
    gap.phone_verdict = Verdict::NotWanted;
    tally.step(t(3_600_000), &Input::Tick, &gap, None);
    gap.phone_verdict = Verdict::Fits;
    tally.step(t(3_601_000), &Input::Tick, &gap, None);
    assert!(line(&tally, 3_602_000).contains("unreachable now 1 s, worst 1 s"));
}

/// Asks a whole wrap of a 32-bit millisecond count apart are not in one window.
#[test]
fn asks_days_apart_are_not_in_one_window() {
    let mut tally = Tally::NEW;
    for i in 0..30 {
        tally.step(t(i), &Input::Tick, &quiet(), Some(Op::CancelConnect));
    }
    for i in 0..30 {
        tally.step(t((1 << 32) + i), &Input::Tick, &quiet(), Some(Op::CancelConnect));
    }
    assert_eq!(tally.commands_peak, 30);
}

/// A link a resync puts in the old one's place has its own peer and no encryption time.
#[test]
fn a_link_swapped_by_a_resync_starts_afresh() {
    let mut tally = Tally::NEW;
    let up = Input::Radio(RadioEvent::LinkUp { link: phone(), role: LeConnRole::Peripheral, peer: peer(), params: None });
    tally.step(t(0), &up, &with_phone(false), None);
    tally.step(t(100), &Input::Tick, &with_phone(true), None);
    let mut swapped = quiet();
    let found = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0xAA, 0, 0, 0, 0, 0]) };
    swapped.phones = swapped.phones.step(t(200), phone::Event::LinkUp(sensor(), found)).0;
    tally.step(t(200), &Input::Tick, &swapped, None);
    let failed = Input::Radio(RadioEvent::Pairing(PairingEvent { link: sensor(), step: PairingStep::Failed(None) }));
    tally.step(t(300), &failed, &swapped, None);
    tally.step(t(400), &Input::Radio(RadioEvent::LinkDown { link: sensor(), reason: Reason(0x08) }), &quiet(), None);
    assert!(line(&tally, 500).contains("(last failed from 00:00:00:00:00:AA); "));
    assert_eq!((tally.hang_ups.total(), tally.early_ends.total()), (1, 0));
}

/// An operation that ends in failure, and a refusal the model did not predict, are failures.
#[test]
fn a_failed_operation_and_a_divergence_are_failures() {
    let mut core = core_with_phone();
    assert_eq!(core.step(t(10_000), Input::Tick).op, Some(Op::RequestSecurity(phone())));
    core.step(t(10_000), Input::Submitted(Ok(OpId(2))));
    core.step(t(10_100), Input::Radio(RadioEvent::Done(OpId(2), Err(Failure { kind: FailureKind::PeerRejected, native: 0x05 }))));
    assert_eq!(core.tally.failures.rows[0], Some(((FailureKind::PeerRejected, 0x05), 1)));
    let mut core = core_with_phone();
    let advertise = core.step(t(100), Input::Radio(RadioEvent::LinkDown { link: phone(), reason: Reason(0x13) })).op;
    assert!(matches!(advertise, Some(Op::Advertise(Some(_)))), "{advertise:?}");
    core.step(t(100), Input::Submitted(Err(Failure { kind: FailureKind::ModeExclusion, native: 0x0C })));
    assert_eq!((core.counters.divergences, core.tally.failures.rows[0]), (1, Some(((FailureKind::ModeExclusion, 0x0C), 1))));
}

/// An operation the chip took after its link had gone ends in failure, but that is the link's end.
#[test]
fn an_operation_taken_after_its_link_went_is_no_failure() {
    for (end, timed_out) in [(Some(Failure { kind: FailureKind::NotConnected, native: 0 }), 0), (None, 1)] {
        let mut core = core_with_phone();
        assert_eq!(core.step(t(10_000), Input::Tick).op, Some(Op::RequestSecurity(phone())));
        core.step(t(10_050), down(0x13));
        core.step(t(10_100), Input::Submitted(Ok(OpId(2))));
        match end {
            Some(f) => core.step(t(10_200), Input::Radio(RadioEvent::Done(OpId(2), Err(f)))),
            None => core.step(t(400_000), Input::Tick),
        };
        assert_eq!((core.counters.timed_out, core.tally.failures.total()), (timed_out, 0));
    }
}

/// A peripheral's link is the core's as much as the phone's: a refused operation on it counts.
#[test]
fn a_refusal_on_a_peripherals_link_is_a_failure() {
    use wrist_ble::policy::peripheral::Event;
    let mut core = core_with_phone();
    let ctx = ctx(&HR);
    let dropping = live(&ctx, t(1_000)).step(&ctx, t(1_000), Event::Unwant);
    core.state = with_peer(core.state, &HR, dropping);
    let op = (1_000..30_000).step_by(100).find_map(|ms| core.step(t(ms), Input::Tick).op.map(|op| (ms, op)));
    let (ms, op) = op.expect("an operation");
    assert_eq!(op.link(), Some(sensor()), "{op:?}");
    core.step(t(ms), Input::Submitted(Err(Failure { kind: FailureKind::NoResources, native: 0x07 })));
    assert_eq!(core.tally.failures.rows[0], Some(((FailureKind::NoResources, 0x07), 1)));
}

/// A second central the core never adopted is no link that went: a refused answer to its
/// request is a failure like any other.
#[test]
fn a_refused_answer_to_an_unadopted_central_is_a_failure() {
    use wrist_ble::{ConnHandle, ParamRange};
    let mut core = core_with_phone();
    let second = ConnHandle::new(0x802);
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([8, 8, 8, 8, 8, 0xC0]) };
    core.step(t(200), Input::Radio(RadioEvent::LinkUp { link: second, role: LeConnRole::Peripheral, peer, params: None }));
    let range = ParamRange { interval_min: Duration::from_u16(80), interval_max: Duration::from_u16(160), latency: 0, timeout: Duration::from_u16(600) };
    let op = core.step(t(300), Input::Radio(RadioEvent::PeerParamRequest { link: second, range })).op;
    assert!(matches!(op, Some(Op::AnswerParamRequest { .. })), "{op:?}");
    core.step(t(300), Input::Submitted(Err(Failure { kind: FailureKind::Busy, native: 0x0C })));
    assert_eq!(core.tally.failures.rows[0], Some(((FailureKind::Busy, 0x0C), 1)));
}

/// A phone link a resync finds gone, whose end the core was never told, is counted.
#[test]
fn a_phone_link_a_resync_finds_gone_is_counted() {
    let mut tally = Tally::NEW;
    tally.step(t(0), &Input::Tick, &with_phone(true), None);
    tally.step(t(100), &Input::Snapshot(Err(wrist_ble::Fault::Silent)), &quiet(), None);
    assert_eq!(tally.vanished, 1);
    assert!(line(&tally, 200).contains("; phone hang-ups none; phone links found gone by a resync 1; "));
    tally.step(t(300), &Input::Tick, &with_phone(false), None);
    tally.step(t(400), &down(0x13), &quiet(), None);
    assert_eq!(tally.vanished, 1);
}

#[test]
fn a_busy_restart_is_named() {
    use wrist_ble::policy::chip::Event;
    assert_eq!(Restart::of(Event::BusySpent), Some(Restart::Busy));
    let mut tally = Tally::NEW;
    tally.restart(Restart::Busy);
    assert!(line(&tally, 0).contains("; chip restarts busy x1; "));
}


/// A phone link a resync found gone has gone: an operation asked on it, refused, is its end.
#[test]
fn an_operation_on_a_link_a_resync_found_gone_is_no_failure() {
    let mut core = core_with_phone();
    assert_eq!(core.step(t(10_000), Input::Tick).op, Some(Op::RequestSecurity(phone())));
    core.step(t(10_010), Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    let none = wrist_ble::Snapshot { at: t(10_020), links: [None; wrist_ble::MAX_LINKS], advertising: true, scanning: false, initiating: false, anchor: None };
    core.step(t(10_020), Input::Snapshot(Ok(none)));
    core.step(t(10_030), Input::Submitted(Err(Failure { kind: FailureKind::NotConnected, native: 0x02 })));
    assert_eq!(core.tally.failures.total(), 0);
}


/// However many links come and go meanwhile, an operation queued for one that went never reaches
/// the chip.
#[test]
fn a_queued_operation_for_a_gone_link_goes_with_it() {
    use wrist_ble::{ConnHandle, ParamRange};
    let mut core = core_with_phone();
    assert_eq!(core.step(t(10_000), Input::Tick).op, Some(Op::RequestSecurity(phone())));
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([8, 8, 8, 8, 8, 0xC0]) };
    let range = ParamRange { interval_min: Duration::from_u16(80), interval_max: Duration::from_u16(160), latency: 0, timeout: Duration::from_u16(600) };
    for (i, handle) in (0x802..0x808).enumerate() {
        let link = ConnHandle::new(handle);
        let at = 10_010 + 10 * i as u64;
        core.step(t(at), Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer, params: None }));
        if i == 0 {
            core.step(t(at), Input::Radio(RadioEvent::PeerParamRequest { link, range }));
        }
        core.step(t(at + 5), Input::Radio(RadioEvent::LinkDown { link, reason: Reason(0x13) }));
    }
    let next = core.step(t(10_100), Input::Submitted(Ok(OpId(2)))).op;
    assert!(!matches!(next, Some(Op::AnswerParamRequest { .. })), "{next:?}");
    assert_eq!(core.tally.failures.total(), 0);
}

/// A link's end takes its own queued operations only: another link's still go out.
#[test]
fn another_links_queued_operation_stays() {
    use wrist_ble::{ConnHandle, ParamRange};
    let mut core = core_with_phone();
    assert_eq!(core.step(t(10_000), Input::Tick).op, Some(Op::RequestSecurity(phone())));
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([8, 8, 8, 8, 8, 0xC0]) };
    let range = ParamRange { interval_min: Duration::from_u16(80), interval_max: Duration::from_u16(160), latency: 0, timeout: Duration::from_u16(600) };
    let (going, staying) = (ConnHandle::new(0x802), ConnHandle::new(0x803));
    for (i, link) in [going, staying].into_iter().enumerate() {
        let at = 10_010 + 10 * i as u64;
        core.step(t(at), Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer, params: None }));
        core.step(t(at), Input::Radio(RadioEvent::PeerParamRequest { link, range }));
    }
    core.step(t(10_050), Input::Radio(RadioEvent::LinkDown { link: going, reason: Reason(0x13) }));
    let next = core.step(t(10_100), Input::Submitted(Ok(OpId(2)))).op;
    assert!(matches!(next, Some(op @ Op::AnswerParamRequest { .. }) if op.link() == Some(staying)), "{next:?}");
}

/// However many other links come and go before the chip answers, the asked operation's link went.
#[test]
fn an_asked_operations_link_that_went_is_remembered_however_many_follow() {
    use wrist_ble::ConnHandle;
    let mut core = core_with_phone();
    assert_eq!(core.step(t(10_000), Input::Tick).op, Some(Op::RequestSecurity(phone())));
    core.step(t(10_005), down(0x13));
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([8, 8, 8, 8, 8, 0xC0]) };
    for (i, handle) in (0x802..0x808).enumerate() {
        let link = ConnHandle::new(handle);
        let at = 10_010 + 10 * i as u64;
        core.step(t(at), Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer, params: None }));
        core.step(t(at + 5), Input::Radio(RadioEvent::LinkDown { link, reason: Reason(0x13) }));
    }
    core.step(t(10_100), Input::Submitted(Err(Failure { kind: FailureKind::NotConnected, native: 0x02 })));
    assert_eq!(core.tally.failures.total(), 0);
}

/// A core on `power`, every operation it asks taken at once and advertising done, with each
/// operation and whether it was the phone link's own.
struct Driven {
    core: Core<'static>,
    id: u16,
    asked: Vec<(Op, bool)>,
    /// The phone's link as a snapshot finds it.
    found: Option<LinkStatus>,
    /// A start the chip has yet to answer, held when `hold`.
    start: Option<StartId>,
    hold: bool,
    /// Every parameter ask answered busy.
    busy: bool,
}

impl Driven {
    fn new(power: Power) -> Self {
        let mut d = Self { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), id: 0, asked: Vec::new(), found: None, start: None, hold: false, busy: false };
        d.at(0, Input::Goals(wrist_ble_sim::sim::on(power)));
        d
    }

    fn at(&mut self, ms: u64, input: Input) {
        let out = self.core.step(t(ms), input);
        if let Some(Action::Start(id)) = out.chip {
            if self.hold {
                self.start = Some(id);
            } else {
                self.at(ms, Input::Started(id, Ok(INFO)));
            }
        }
        if out.snapshot {
            let mut links = [None; MAX_LINKS];
            links[0] = self.found;
            self.at(ms, Input::Snapshot(Ok(Snapshot { at: t(ms), links, advertising: false, scanning: false, initiating: false, anchor: None })));
        }
        if let Some(op) = out.op {
            self.asked.push((op, out.own));
            self.id += 1;
            let id = OpId(self.id);
            if self.busy && op.kind() == wrist_ble::OpKind::UpdateParams {
                return self.at(ms, Input::Submitted(Err(Failure { kind: FailureKind::Busy, native: 0x0C })));
            }
            self.at(ms, Input::Submitted(Ok(id)));
            if op.kind() == wrist_ble::OpKind::Advertise {
                self.at(ms, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
            }
        }
    }

    /// The phone's link up and encrypted at `ms` with `params`, then ticked a few seconds.
    fn linked(&mut self, ms: u64, params: LinkParams) {
        self.at(ms, Input::Radio(RadioEvent::LinkUp { link: phone(), role: LeConnRole::Peripheral, peer: peer(), params: Some(params) }));
        self.at(ms + 200, Input::Radio(RadioEvent::Encryption { link: phone(), on: Ok(true) }));
        for s in 1..=5 {
            self.at(ms + s * 1_000, Input::Tick);
        }
    }

    fn since(&self, n: usize) -> Vec<(Op, bool)> {
        self.asked[n..].to_vec()
    }
}

/// A Mac's link as it comes up (`fixtures/traces/mac-*`).
const MAC: LinkParams = LinkParams { interval: Duration::from_u16(24), latency: 0, timeout: Duration::from_u16(72) };
/// `BlueZ`'s link as it comes up (`fixtures/traces/bluez-*`).
const LINUX: LinkParams = LinkParams { interval: Duration::from_u16(24), latency: 0, timeout: Duration::from_u16(500) };

/// The first ask of a link that does not fit, and the advertising after its end, are its own and
/// not the minute's; any other is.
#[test]
fn a_phone_links_own_asks_are_not_the_minutes() {
    let mut d = Driven::new(Power::Cable);
    d.linked(100_000, MAC);
    let n = d.asked.len();
    d.at(110_000, down(0x13));
    d.at(111_000, Input::Goals(wrist_ble_sim::sim::on(Power::Battery)));
    let asked: Vec<_> = d.since(n).into_iter().map(|(op, own)| (op.kind(), own)).collect();
    assert_eq!(asked, [(wrist_ble::OpKind::Advertise, true), (wrist_ble::OpKind::Advertise, false), (wrist_ble::OpKind::Advertise, false)]);
    assert!(matches!(d.asked[n - 1], (Op::UpdateParams(..), true)), "{:?}", d.asked);
    assert_eq!(d.core.tally.commands_within(t(111_000)), 2);
}

/// A link that fits leaves no credit for an ask a later want makes of it.
#[test]
fn a_fitting_link_leaves_no_credit_for_a_later_ask() {
    let mut d = Driven::new(Power::Cable);
    d.linked(100_000, LINUX);
    let n = d.asked.len();
    d.at(110_000, Input::Goals(wrist_ble_sim::sim::on(Power::Battery)));
    assert!(matches!(d.since(n)[..], [(Op::UpdateParams(..), false)]), "{:?}", d.since(n));
    assert_eq!(d.core.tally.commands_within(t(110_000)), 1);
}

/// A chip reset ends the phone's link as a hang-up does, and the link a resync then finds on the
/// same handle asks as any other.
#[test]
fn a_chip_reset_ends_a_phone_links_own_asks() {
    let mut d = Driven::new(Power::Cable);
    d.at(100_000, Input::Radio(RadioEvent::LinkUp { link: phone(), role: LeConnRole::Peripheral, peer: peer(), params: Some(MAC) }));
    let n = d.asked.len();
    d.at(100_500, Input::Radio(RadioEvent::ChipReset(ResetCause::Watchdog)));
    assert!(matches!(d.since(n)[..], [(Op::Advertise(Some(_)), true)]), "{:?}", d.since(n));
    d.found = Some(LinkStatus { link: phone(), role: LeConnRole::Peripheral, peer: peer(), encrypted: Some(true) });
    let n = d.asked.len();
    d.at(110_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    for s in 1..=5 {
        d.at(110_000 + s * 1_000, Input::Tick);
    }
    assert!(matches!(d.since(n)[..], [(Op::UpdateParams(..), false)]), "{:?}", d.since(n));
}

/// A restart the core chose is no end the phone's link made: the advertising after it is the minute's.
#[test]
fn the_advertising_after_the_cores_own_restart_is_the_minutes() {
    let mut d = Driven::new(Power::Cable);
    d.linked(100_000, MAC);
    d.busy = true;
    let resets = d.core.counters.resets;
    let (mut ms, mut n) = (106_000, 0);
    while d.core.counters.resets == resets {
        ms += 1_000;
        assert!(ms < 1_000_000, "no restart");
        let power = if ms / 5_000 % 2 == 0 { Power::Battery } else { Power::Cable };
        n = d.asked.len();
        d.at(ms, if ms % 5_000 == 0 { Input::Goals(wrist_ble_sim::sim::on(power)) } else { Input::Tick });
    }
    d.busy = false;
    d.at(ms + 1_000, Input::Tick);
    let advertised = d.since(n).into_iter().find(|(op, _)| matches!(op, Op::Advertise(Some(_))));
    assert!(matches!(advertised, Some((_, false))), "{:?}", d.since(n));
}

/// Hidden while the chip restarts, a link's end leaves no credit for advertising once visible.
#[test]
fn hiding_while_the_chip_restarts_leaves_no_credit() {
    let hidden = Goals { phone: PhoneGoal { discoverable: false, ..wrist_ble_sim::sim::on(Power::Cable).phone }, ..wrist_ble_sim::sim::on(Power::Cable) };
    let mut d = Driven::new(Power::Cable);
    d.linked(100_000, MAC);
    d.hold = true;
    d.at(110_000, Input::Radio(RadioEvent::ChipReset(ResetCause::Watchdog)));
    d.at(111_000, Input::Goals(hidden));
    d.at(112_000, Input::Goals(wrist_ble_sim::sim::on(Power::Cable)));
    let n = d.asked.len();
    let id = d.start.take().unwrap();
    d.at(113_000, Input::Started(id, Ok(INFO)));
    assert!(matches!(d.since(n)[..], [(Op::Advertise(Some(_)), false)]), "{:?}", d.since(n));
}

/// A link that ends with nothing to advertise after it leaves no credit for advertising later.
#[test]
fn a_link_ended_while_hidden_leaves_no_credit_for_later_advertising() {
    let hidden = Goals { phone: PhoneGoal { discoverable: false, ..wrist_ble_sim::sim::on(Power::Cable).phone }, ..wrist_ble_sim::sim::on(Power::Cable) };
    let mut d = Driven::new(Power::Cable);
    d.linked(100_000, LINUX);
    d.at(105_000, Input::Goals(hidden));
    d.at(110_000, down(0x13));
    let n = d.asked.len();
    d.at(115_000, Input::Goals(wrist_ble_sim::sim::on(Power::Cable)));
    assert!(matches!(d.since(n)[..], [(Op::Advertise(Some(_)), false)]), "{:?}", d.since(n));
    assert_eq!(d.core.tally.commands_within(t(115_000)), 1);
}

/// Asks beside a phone that links once a second and asks nothing of its own are the minute's.
#[test]
fn asks_beside_a_flapping_phone_are_the_minutes() {
    let mut tally = Tally::NEW;
    for s in 0..60 {
        tally.step(t(s * 1_000), &Input::Tick, &with_phone(true), Some(Op::CancelConnect));
        tally.step(t(s * 1_000 + 100), &down(0x13), &quiet(), Some(Op::CancelConnect));
    }
    assert!(tally.commands_within(t(59_999)) > wrist_ble::policy::invariants::COMMANDS_PER_MINUTE);
}
