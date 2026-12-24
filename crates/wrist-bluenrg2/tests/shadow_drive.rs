//! The shadow driving: the core's operations handed to the driver and answered with the driver's
//! own answers, every command of the driver's set beside them.

use bluenrg2::BleStatus;
use wrist_ble::{
    AddrKind, Admits, AdvParams, BdAddr, BondOp, ConnHandle, Fault, Instant, LeConnRole, LinkStatus, Op, OpId, Outcome, PeerAddr, RadioEvent,
    Slots, Snapshot, MAX_LINKS,
};
use wrist_ble::Lost;
use wrist_ble::policy::chip::Action;
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power};
use wrist_ble::policy::phone::{PhoneLink, Security, ASK_TO_PAIR_AFTER};
use wrist_bluenrg2::shadow::verdict::{Act, Disagreement};
use wrist_bluenrg2::shadow::{Excuse, Mode, Observer, Shadow};
use wrist_bluenrg2::ops::refused;
use wrist_bluenrg2::INFO;

#[derive(Default)]
struct Log {
    found: Vec<Disagreement>,
    excused: usize,
    snapshots: usize,
    done: Vec<RadioEvent>,
    kept: Vec<(u8, Vec<u8>)>,
}

impl Observer for Log {
    fn disagreed(&mut self, d: Disagreement) {
        self.found.push(d);
    }

    fn excused(&mut self, _: Instant, _: Act, _: Excuse) {
        self.excused += 1;
    }

    fn snapshot(&mut self, _: &wrist_ble::Snapshot) {
        self.snapshots += 1;
    }

    fn event(&mut self, _: Instant, e: &RadioEvent) {
        if let RadioEvent::Done(..) = e {
            self.done.push(*e);
        }
    }

    fn kept(&mut self, _: Instant, kind: u8, bytes: &[u8]) {
        self.kept.push((kind, bytes.to_vec()));
    }
}

const BOOTED: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x01];
/// The phone's link, 0x0801, at 45 ms, latency 0, 5 s.
const PHONE: &[u8] = &[0x04, 0x3E, 0x13, 0x01, 0x00, 0x01, 0x08, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0x24, 0x00, 0x00, 0x00, 0xF4, 0x01, 0x00];
const ENCRYPTED: &[u8] = &[0x04, 0x08, 0x04, 0x00, 0x01, 0x08, 0x01];
/// The central's acceptance of the watch's ask on 0x0801.
const ACCEPTED: &[u8] = &[0x04, 0xFF, 0x06, 0x00, 0x08, 0x01, 0x08, 0x00, 0x00];
/// A packet shorter than its own length, after which the core asks for a snapshot.
const CUT: &[u8] = &[0x04, 0x3E, 0x13, 0x01];

const SECURITY_REQ: u16 = 0xFC8D;
const L2CAP_UPDATE_REQ: u16 = 0xFD81;

fn link() -> ConnHandle {
    ConnHandle::new(0x0801)
}

fn goals() -> Goals {
    Goals { radio_on: true, phone: PhoneGoal { discoverable: true, beside: false, link: Power::Cable }, power: Power::Cable, ..Goals::OFF }
}

fn command_status(status: u8, opcode: u16) -> Vec<u8> {
    bluenrg2::command_status(opcode, BleStatus::new(status)).to_vec()
}

/// The command `op` goes out as, its opcode and parameters, as the driver's builder writes it.
fn sent(op: &Op) -> (u16, Vec<u8>) {
    let c = wrist_bluenrg2::commands::command(op, wrist_bluenrg2::commands::Name::new(b"UNA").unwrap(), |_| Some(wrist_ble::LeConnRole::Peripheral), None).expect("a command");
    (c.opcode, c.params().to_vec())
}

/// A shadow driving, its start answered by the chip's ready at 100 ms and no bond kept.
fn driving() -> Shadow<Log> {
    let mut s = booted();
    s.bonds(Instant(100), 0);
    s
}

/// A shadow driving, its chip up at 100 ms and the bonds yet to be read.
fn booted() -> Shadow<Log> {
    let mut s = Shadow::new(INFO, Goals::OFF, Log::default());
    assert!(s.set_mode(Mode::Drive));
    s.set_goals(Instant(0), goals());
    assert!(matches!(s.chip_action(), Some(Action::Start(_))));
    s.boot(Instant(100), BOOTED);
    s
}

/// The next operation, sent as its command at `at` and answered with `r`; for one that ends at
/// once, the driver's report of its end.
fn carry_out(s: &mut Shadow<Log>, at: u64, r: Result<OpId, wrist_ble::Failure>) -> Op {
    let op = s.issue().expect("an operation to carry out");
    let (code, params) = sent(&op);
    s.command(Instant(at), code, &params);
    s.submitted(Instant(at), r);
    if let (Ok(id), false) = (r, op.kind().ends_with_event()) {
        s.reported(Instant(at), RadioEvent::Done(id, Ok(Outcome::Done)));
    }
    op
}

/// Advertising, then the phone's link up at 1 s, encrypted at 1.3 s: the core's ask handed out.
fn asked() -> Shadow<Log> {
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.event(Instant(1_000), PHONE);
    s.event(Instant(1_300), ENCRYPTED);
    s
}

#[test]
fn the_cores_operation_waits_for_the_driver_and_its_answer() {
    let mut s = driving();
    assert!(s.issuing());
    s.advance(Instant(200));
    let op = s.issue().expect("advertising");
    assert!(matches!(op, Op::Advertise(Some(AdvParams { interval, .. })) if interval.min() == Slots::from_u16(160)), "{op:?}");
    assert_eq!(s.issue(), None, "handed out once");
    s.advance(Instant(5_000));
    assert_eq!(s.issue(), None, "nothing more before its answer");
    assert_eq!(s.state().radio.advertising, None);
    s.submitted(Instant(5_000), Ok(OpId(9)));
    assert_eq!(s.state().radio.advertising, None, "not until it is done");
    s.reported(Instant(5_000), RadioEvent::Done(OpId(9), Ok(Outcome::Done)));
    assert!(s.state().radio.advertising.is_some());
    assert_eq!(s.observer.done.len(), 1);
}

/// Whom each advertising the driver sends at `at` takes, every operation carried out: what a phone
/// nearby sees.
fn on_air(s: &mut Shadow<Log>, at: u64) -> Vec<Option<Admits>> {
    let mut admits = Vec::new();
    for id in 1.. {
        if !s.issuing() || s.bonds_due() {
            return admits;
        }
        if let Op::Advertise(Some(a)) = carry_out(s, at, Ok(OpId(id))) {
            admits.push(a.admits);
        }
    }
    unreachable!()
}

/// The core asks for advertising as the chip boots, before the driver can have read the bonds: what
/// goes on air is what the read leaves it wanting.
#[test]
fn advertising_asked_for_before_the_bonds_are_read_is_decided_again_after() {
    // The whitelist and its private addresses go out before advertising that filters by it.
    for (kept, then, submitted) in [(Some(4), vec![Some(Admits::Bonded)], 3), (Some(0), vec![Some(Admits::Anyone)], 1), (None, vec![], 0)] {
        let mut s = booted();
        assert!(s.issuing());
        match kept {
            Some(n) => s.bonds(Instant(160), n),
            None => s.bonds_unread(Instant(160)),
        }
        assert_eq!(on_air(&mut s, 170), then, "{kept:?}");
        assert!(!s.issuing(), "{kept:?}");
        let c = *s.counters();
        assert_eq!((c.submitted, c.refused, c.failed, c.divergences), (submitted, 0, 0, 0), "{kept:?}");
        s.advance(Instant(5_000));
        s.finish();
        assert_eq!(s.observer.found, [], "{kept:?}");
    }
}

#[test]
fn nothing_is_handed_out_until_the_bonds_are_read() {
    let mut s = booted();
    assert_eq!(s.issue(), None);
    assert!(s.issuing(), "it waits");
    s.bonds(Instant(160), 0);
    assert!(matches!(s.issue(), Some(Op::Advertise(Some(_)))));
}

/// The wearer's window stands whether it is opened before the read or, with the bonds unreadable,
/// after it.
#[test]
fn pairing_opened_around_the_first_read_takes_anyone() {
    let mut s = booted();
    s.pairing(Instant(120), true);
    s.bonds(Instant(160), 4);
    assert_eq!(on_air(&mut s, 170), [Some(Admits::Anyone)]);
    assert!(s.state().pairing.until(Instant(170)).is_some());
    let mut s = booted();
    s.bonds_unread(Instant(160));
    s.pairing(Instant(200), true);
    assert_eq!(on_air(&mut s, 210), [Some(Admits::Anyone)]);
}

#[test]
fn a_window_closed_before_its_advertising_is_sent_takes_no_stranger() {
    let mut s = booted();
    s.bonds(Instant(160), 4);
    assert_eq!(on_air(&mut s, 170), [Some(Admits::Bonded)]);
    s.pairing(Instant(1_000), true);
    carry_out(&mut s, 1_000, Ok(OpId(9)));
    assert!(s.issuing());
    s.pairing(Instant(1_001), false);
    assert_eq!(on_air(&mut s, 1_010), [Some(Admits::Bonded)]);
}

/// The chip's whitelist takes a forgotten central until it is made again.
#[test]
fn advertising_waiting_as_a_bond_goes_is_sent_after_the_whitelist() {
    let mut s = booted();
    s.bonds(Instant(160), 2);
    assert_eq!(on_air(&mut s, 170), [Some(Admits::Bonded)]);
    s.event(Instant(1_000), PHONE);
    s.event(Instant(2_000), &[0x04, 0x05, 0x04, 0x00, 0x01, 0x08, 0x13]);
    assert!(s.issuing());
    s.bonds(Instant(2_001), 1);
    assert_eq!(carry_out(&mut s, 2_010, Ok(OpId(8))), Op::Bonds(BondOp::Admit));
    assert_eq!(on_air(&mut s, 2_020), [Some(Admits::Bonded)]);
}

#[test]
fn an_operation_waiting_as_the_chip_goes_is_never_handed_out() {
    const WATCHDOG: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x05];
    for off in [true, false] {
        let mut s = booted();
        assert!(s.issuing());
        if off {
            s.radio(Instant(150), false);
        } else {
            s.event(Instant(150), WATCHDOG);
        }
        assert!(!s.issuing(), "off {off}");
        if off {
            s.radio(Instant(200), true);
        }
        s.resetting();
        s.boot(Instant(300), BOOTED);
        s.bonds_unread(Instant(360));
        assert_eq!(on_air(&mut s, 370), [], "off {off}");
    }
}

#[test]
fn advertising_waiting_as_a_resync_finds_a_phone_is_not_sent() {
    let mut s = driving();
    s.reported(Instant(150), RadioEvent::EventsLost(Lost::Driver));
    assert!(s.take_snapshot());
    s.snapshotted(Instant(160), Ok(snapshot(Some(link()), false)));
    assert_eq!(on_air(&mut s, 170), []);
}

#[test]
fn only_an_operations_end_is_taken_from_the_drivers_reports() {
    let mut s = driving();
    let op = carry_out(&mut s, 100, Ok(OpId(1)));
    assert!(matches!(op, Op::Advertise(Some(_))));
    s.reported(Instant(200), RadioEvent::LinkUp { link: link(), role: wrist_ble::LeConnRole::Peripheral, peer: wrist_ble::PeerAddr { kind: wrist_ble::AddrKind::RANDOM, addr: wrist_ble::BdAddr::new([0; 6]) }, params: None });
    assert!(!s.state().phones.any(), "the chip's events come as packets");
}

#[test]
fn the_drivers_command_that_is_the_cores_agrees() {
    let mut s = asked();
    let op = carry_out(&mut s, 1_310, Ok(OpId(2)));
    assert!(matches!(op, Op::UpdateParams(l, _) if l == link()), "{op:?}");
    s.advance(Instant(10_000));
    assert_eq!(s.observer.found, []);
}

/// No excuse while driving: the menu's ask on a link that fits it is a command the core didn't
/// ask for, and so is a security request on an encrypted link.
#[test]
fn a_command_the_core_did_not_ask_for_is_the_drivers_alone() {
    let mut s = asked();
    carry_out(&mut s, 1_310, Ok(OpId(2)));
    s.event(Instant(1_500), ACCEPTED);
    let (code, params) = sent(&Op::UpdateParams(link(), s.phone_want().expect("a want")));
    s.command(Instant(3_000), code, &params);
    s.command(Instant(3_000), SECURITY_REQ, &[0x01, 0x08]);
    s.advance(Instant(4_000));
    assert_eq!(s.observer.excused, 0);
    let acts: Vec<(bool, Act)> = s.observer.found.iter().map(|d| (d.core, d.act)).collect();
    assert_eq!(acts.len(), 2, "{acts:?}");
    assert!(acts.iter().all(|&(core, _)| !core), "{acts:?}");
    assert!(acts.contains(&(false, Act::RequestSecurity)), "{acts:?}");
}

/// The chip's refusal reaches the core as the driver's answer to the submission, never as a
/// second answer read from the reply packet.
#[test]
fn a_refusal_in_the_stream_is_not_a_second_answer() {
    let mut s = asked();
    let op = s.issue().expect("the ask");
    let (code, params) = sent(&op);
    s.command(Instant(1_310), code, &params);
    s.event(Instant(1_311), &command_status(0x64, L2CAP_UPDATE_REQ));
    assert!(s.state().phones.first().map(|l| l.link).is_some());
    s.submitted(Instant(1_311), Ok(OpId(2)));
    s.advance(Instant(20_000));
    assert_eq!(s.issue(), None, "still on air: the chip's packet was not taken as its end");
}

/// A refusal for want of resources is asked again after the backoff.
#[test]
fn an_ask_refused_for_resources_is_asked_again() {
    let mut s = asked();
    let op = s.issue().expect("the ask");
    let (code, params) = sent(&op);
    s.command(Instant(1_310), code, &params);
    s.submitted(Instant(1_310), Err(refused(&op, Some(LeConnRole::Peripheral), BleStatus::INSUFFICIENT_RESOURCES)));
    s.advance(Instant(2_300));
    assert_eq!(s.issue(), None, "not within the backoff");
    s.advance(Instant(2_311));
    assert_eq!(s.issue(), Some(op));
    assert_eq!(s.counters().refused, 1);
}

/// An ask refused busy waits for the central's answer to the one before.
#[test]
fn an_ask_refused_busy_waits_for_the_centrals_answer() {
    let mut s = asked();
    let op = s.issue().expect("the ask");
    let (code, params) = sent(&op);
    s.command(Instant(1_310), code, &params);
    s.submitted(Instant(1_310), Err(refused(&op, Some(LeConnRole::Peripheral), BleStatus::NOT_ALLOWED)));
    s.advance(Instant(20_000));
    assert_eq!(s.issue(), None);
    s.event(Instant(20_100), ACCEPTED);
    assert_eq!(s.issue(), Some(op));
}

/// A security request the chip refuses for good fails the pairing at once, and the link may be
/// asked for parameters.
#[test]
fn a_security_request_refused_for_good_fails_the_pairing_at_once() {
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.event(Instant(1_000), PHONE);
    s.advance(Instant(1_000 + u64::from(ASK_TO_PAIR_AFTER.0) + 1));
    let op = s.issue().expect("the security request");
    assert_eq!(op, Op::RequestSecurity(link()));
    let (code, params) = sent(&op);
    s.command(Instant(6_002), code, &params);
    s.submitted(Instant(6_002), Err(refused(&op, Some(LeConnRole::Peripheral), BleStatus::STATUS_UNKNOWN_CONNECTION_ID)));
    assert!(matches!(s.state().phones.first(), Some(l) if l.security == Security::Unsecured));
    assert!(s.state().phones.first().is_some_and(PhoneLink::may_ask_params));
    assert!(matches!(s.issue(), Some(Op::UpdateParams(l, _)) if l == link()));
}

#[test]
fn the_cores_word_on_the_chip_is_handed_out() {
    let mut s = driving();
    assert_eq!(s.chip_action(), None, "taken once");
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.radio(Instant(500), false);
    assert_eq!(s.chip_action(), Some(Action::Hold));
}

#[test]
fn the_mode_changes_only_with_the_radio_off() {
    let mut s = driving();
    assert!(!s.set_mode(Mode::Shadow));
    assert_eq!(s.mode(), Mode::Drive);
    s.radio(Instant(500), false);
    assert!(s.set_mode(Mode::Shadow));
    assert_eq!(s.mode(), Mode::Shadow);
    assert_eq!(s.chip_action(), None, "nothing of the other mode is handed out");
}

/// In the shadow's own mode nothing is handed out: each operation is taken as the driver's.
#[test]
fn a_shadow_hands_out_nothing() {
    let mut s = Shadow::new(INFO, Goals::OFF, Log::default());
    s.set_goals(Instant(0), goals());
    s.boot(Instant(100), BOOTED);
    assert!(!s.issuing());
    assert_eq!(s.chip_action(), None);
    assert!(s.state().radio.advertising.is_some(), "answered at once");
    s.event(Instant(1_000), PHONE);
    s.event(Instant(1_300), ENCRYPTED);
    let id = s.core_in_flight().next().expect("the ask on air").id;
    s.reported(Instant(1_400), RadioEvent::Done(id, Ok(Outcome::Done)));
    assert_eq!(s.core_in_flight().map(|p| p.id).collect::<Vec<_>>(), [id], "a driver's report is not the shadow's to take");
}

/// After lost events the core waits for the driver's snapshot, not the shadow's record.
#[test]
fn lost_events_are_resynced_from_the_drivers_snapshot() {
    let mut s = asked();
    carry_out(&mut s, 1_310, Ok(OpId(2)));
    s.event(Instant(2_000), CUT);
    assert!(s.snapshot_wanted());
    assert_eq!(s.observer.snapshots, 0, "the shadow's record is not the core's");
    assert!(s.take_snapshot());
    assert!(!s.snapshot_wanted(), "taken once");
    s.snapshotted(Instant(2_100), Ok(snapshot(Some(link()), false)));
    assert!(!s.snapshot_wanted());
    assert_eq!(s.observer.snapshots, 1);
    assert_eq!(s.state().phones.first().map(|l| l.link), Some(link()));
}

/// The chip's state as the driver read it: `phone` up as a peripheral link, `advertising` or not.
fn snapshot(phone: Option<ConnHandle>, advertising: bool) -> Snapshot {
    let mut links = [None; MAX_LINKS];
    links[0] = phone.map(|link| LinkStatus { link, role: LeConnRole::Peripheral, peer: PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([0; 6]) }, encrypted: Some(false) });
    Snapshot { at: Instant(0), links, advertising, scanning: false, initiating: false, anchor: None }
}

/// A phone's link lost in the driver's dropped read is found by its snapshot, so its end readvertises.
#[test]
fn a_link_lost_with_the_drivers_dropped_read_is_found_and_its_end_readvertised() {
    const DOWN: &[u8] = &[0x04, 0x05, 0x04, 0x00, 0x01, 0x08, 0x13];
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    assert!(s.state().radio.advertising.is_some());
    s.reported(Instant(1_000), RadioEvent::EventsLost(Lost::Driver));
    assert!(s.take_snapshot());
    s.snapshotted(Instant(1_010), Ok(snapshot(Some(link()), false)));
    assert_eq!(s.state().radio.advertising, None);
    assert_eq!(s.state().phones.first().map(|l| l.link), Some(link()));
    s.event(Instant(5_000), DOWN);
    assert!(matches!(s.issue(), Some(Op::Advertise(Some(_)))));
}

/// Events lost while the driver takes a snapshot want another after it.
#[test]
fn a_snapshot_asked_for_while_one_is_taken_is_taken_after_it() {
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.reported(Instant(1_000), RadioEvent::EventsLost(Lost::Driver));
    assert!(s.take_snapshot());
    s.reported(Instant(1_005), RadioEvent::EventsLost(Lost::Driver));
    s.snapshotted(Instant(1_010), Ok(snapshot(None, true)));
    assert!(s.take_snapshot());
}

/// A failed snapshot leaves the core as it was, and is asked for again.
#[test]
fn a_failed_snapshot_changes_nothing() {
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.reported(Instant(1_000), RadioEvent::EventsLost(Lost::Driver));
    assert!(s.take_snapshot());
    s.snapshotted(Instant(1_010), Err(Fault::Silent));
    assert!(!s.snapshot_wanted());
    assert!(s.state().radio.advertising.is_some());
    assert_eq!(s.observer.snapshots, 0);
    s.advance(Instant(2_010));
    assert!(s.take_snapshot());
}

/// In the shadow's own mode the driver's lost reads are not the core's: its record is the shadow's.
#[test]
fn a_shadow_takes_no_lost_read_of_the_drivers() {
    let mut s = Shadow::new(INFO, Goals::OFF, Log::default());
    s.set_goals(Instant(0), goals());
    s.boot(Instant(100), BOOTED);
    s.reported(Instant(1_000), RadioEvent::EventsLost(Lost::Driver));
    assert_eq!(s.observer.snapshots, 0);
    assert!(!s.snapshot_wanted());
}

#[test]
fn the_radio_shown_is_the_cores_record() {
    use wrist_bluenrg2::wake::ble::Radio;
    let mut s = Shadow::new(INFO, Goals::OFF, Log::default());
    assert!(s.set_mode(Mode::Drive));
    assert_eq!(Radio::of(s.state()), Radio::Off);
    s.set_goals(Instant(0), goals());
    assert_eq!(Radio::of(s.state()), Radio::Starting);
    s.boot(Instant(100), BOOTED);
    assert_eq!(Radio::of(s.state()), Radio::Idle);
    s.bonds(Instant(100), 0);
    carry_out(&mut s, 100, Ok(OpId(1)));
    assert_eq!(Radio::of(s.state()), Radio::Advertising);
    // A scan's pause: the core's own stop.
    s.set_goals(Instant(200), Goals { phone: PhoneGoal { discoverable: false, ..goals().phone }, ..goals() });
    assert_eq!(carry_out(&mut s, 200, Ok(OpId(2))), Op::Advertise(None));
    assert_eq!(Radio::of(s.state()), Radio::Idle);
    s.set_goals(Instant(300), goals());
    carry_out(&mut s, 300, Ok(OpId(3)));
    s.event(Instant(1_000), PHONE);
    assert_eq!(Radio::of(s.state()), Radio::Connected);
}

#[test]
fn the_phones_parameters_are_its_links_alone() {
    let mut s = asked();
    let interval = |s: &Shadow<Log>| s.phone_params(link()).map(|p| (p.interval.as_u16(), p.latency));
    assert_eq!(interval(&s), Some((0x24, 0)));
    // A central link, 0x0802, and its update to 100 ms, latency 4.
    let central = [&[0x04, 0x3E, 0x13, 0x01, 0x00, 0x02, 0x08, 0x00, 0x00][..], &[1, 2, 3, 4, 5, 6, 0x50, 0x00, 0x00, 0x00, 0xF4, 0x01, 0x00]].concat();
    s.event(Instant(2_000), &central);
    s.event(Instant(2_100), &[0x04, 0x3E, 0x0A, 0x03, 0x00, 0x02, 0x08, 0x50, 0x00, 0x04, 0x00, 0xF4, 0x01]);
    assert_eq!(interval(&s), Some((0x24, 0)), "another link's update");
    s.event(Instant(2_200), &[0x04, 0x3E, 0x0A, 0x03, 0x00, 0x01, 0x08, 0x18, 0x00, 0x00, 0x00, 0xF4, 0x01]);
    assert_eq!(interval(&s), Some((0x18, 0)));
    s.event(Instant(3_000), &[0x04, 0x05, 0x04, 0x00, 0x01, 0x08, 0x13]);
    assert_eq!(interval(&s), None, "the next link's are its own");
}

/// The chip's own restarts and the core's spend one budget, the core's: within it each is started
/// again, past it the chip is held and the radio shown failed.
#[test]
fn a_chip_that_keeps_restarting_is_held_by_the_cores_budget() {
    use wrist_ble::policy::chip::RESETS_PER_HOUR;
    use wrist_bluenrg2::wake::ble::Radio;
    const WATCHDOG: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x05];
    let mut s = driving();
    let mut at = 1_000;
    for _ in 0..RESETS_PER_HOUR {
        s.event(Instant(at), WATCHDOG);
        assert!(matches!(s.chip_action(), Some(Action::Start(_))), "restarted within the budget");
        s.boot(Instant(at + 100), BOOTED);
        assert_eq!(Radio::of(s.state()), Radio::Idle);
        at += 60_000;
    }
    s.event(Instant(at), WATCHDOG);
    assert_eq!(s.chip_action(), Some(Action::Hold));
    assert_eq!(Radio::of(s.state()), Radio::Failed);
}

/// A start the core asks for waits, seen by `chip_acting`, until the driver takes it.
#[test]
fn a_chip_action_waits_until_taken() {
    const WATCHDOG: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x05];
    let mut s = driving();
    assert!(!s.chip_acting());
    s.event(Instant(1_000), WATCHDOG);
    assert!(s.chip_acting());
    assert!(s.chip_action().is_some());
    assert!(!s.chip_acting());
}

/// A start the driver failed, told to the core: a restart, and past the budget a hold with the
/// time it is tried again, which the user's retry ends.
#[test]
fn a_failed_start_is_the_cores_to_retry() {
    use wrist_ble::policy::chip::RESETS_PER_HOUR;
    let mut s = driving();
    let mut at = 1_000;
    for _ in 0..RESETS_PER_HOUR {
        s.start_failed(Instant(at));
        assert!(matches!(s.chip_action(), Some(Action::Start(_))));
        s.boot(Instant(at + 100), BOOTED);
        at += 1_000;
    }
    assert_eq!(s.retry_at(), None);
    s.start_failed(Instant(at));
    assert_eq!(s.chip_action(), Some(Action::Hold));
    assert!(s.retry_at().is_some_and(|t| t.0 > at));
    s.retry_radio(Instant(at + 500));
    assert!(matches!(s.chip_action(), Some(Action::Start(_))));
    assert_eq!(s.retry_at(), None);
}

/// `ble selftest` holding the chip: its commands compared with nothing, its start's boot, its
/// operations' ends and its initiation's failure kept from the core, then a snapshot asked for.
#[test]
fn a_selftest_holding_the_chip_is_not_the_cores_and_ends_in_a_snapshot() {
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    let advertising = s.state().radio.advertising;
    assert!(advertising.is_some());
    let done = s.observer.done.len();
    s.testing(Instant(1_000), true);
    let stop = sent(&Op::Advertise(None));
    s.command(Instant(1_000), stop.0, &stop.1);
    let start = sent(&Op::Advertise(advertising));
    s.command(Instant(1_010), start.0, &start.1);
    s.command(Instant(1_020), SECURITY_REQ, &[0x01, 0x08]);
    s.reported(Instant(1_020), RadioEvent::Done(OpId(7), Ok(Outcome::Done)));
    s.reported(Instant(1_020), RadioEvent::EventsLost(Lost::Driver));
    // The selftest's own start, and its initiation ended with Unknown Connection Identifier.
    s.resetting();
    s.boot(Instant(1_500), BOOTED);
    s.event(Instant(1_600), &[0x04, 0x3E, 0x13, 0x01, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    s.advance(Instant(3_000));
    assert_eq!(s.observer.found, [], "nothing compared");
    assert_eq!(s.observer.done.len(), done, "no end of the selftest's reached the core");
    assert_eq!(s.chip_action(), None, "the selftest's start is not a reset to the core");
    assert!(!s.snapshot_wanted());
    assert_eq!(s.state().radio.advertising, advertising);
    s.testing(Instant(3_000), false);
    assert!(s.snapshot_wanted(), "given back, the core looks");
    assert!(s.take_snapshot());
    let snapshot = Snapshot { at: Instant(3_000), links: [None; MAX_LINKS], advertising: true, scanning: false, initiating: false, anchor: None };
    s.snapshotted(Instant(3_000), Ok(snapshot));
    s.advance(Instant(10_000));
    assert_eq!(s.observer.found, []);
    assert_eq!(s.issue(), None, "advertising as before: nothing to do");
}

/// A central's link reaches the core while the selftest has the chip.
#[test]
fn a_link_reaches_the_core_while_a_selftest_has_the_chip() {
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.testing(Instant(1_000), true);
    s.event(Instant(1_100), PHONE);
    assert_eq!(s.state().phones.first().map(|l| l.link), Some(link()));
}

/// The chip restarting by itself while a selftest has it is the core's to answer with a start.
#[test]
fn a_chip_restart_of_its_own_reaches_the_core_while_a_selftest_has_the_chip() {
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.testing(Instant(1_000), true);
    s.event(Instant(1_100), &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x05]);
    assert!(matches!(s.chip_action(), Some(Action::Start(_))));
    s.testing(Instant(2_000), false);
    assert_eq!(s.chip_action(), None, "given back, the start under way is not failed by a lost read");
    assert!(!s.snapshot_wanted());
}

/// The selftest's own reset hides its boot whatever reason the chip gives, and a boot without
/// one reaches the core whatever its reason.
#[test]
fn only_the_boot_of_the_selftests_own_reset_is_kept_from_the_core() {
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.testing(Instant(1_000), true);
    s.resetting();
    s.event(Instant(1_100), &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x07]);
    assert_eq!(s.chip_action(), None, "a brownout reported by its own start");
    s.boot(Instant(1_200), BOOTED);
    assert!(matches!(s.chip_action(), Some(Action::Start(_))), "a restart reported as started");
}

/// Given back after a record that lost the selftest's start, the core still takes a snapshot.
#[test]
fn the_chip_given_back_is_a_lost_read_whatever_came_before() {
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.testing(Instant(1_000), false);
    assert!(s.snapshot_wanted());
}

const STRAP_CHOSEN_AT: u64 = 200;

/// A shadow whose strap, chosen at [`STRAP_CHOSEN_AT`], is [`unheard`] up to `until`.
fn seeking_a_strap(until: u64) -> Shadow<Log> {
    let mut s = driving();
    assert!(!choose(&mut s, STRAP_CHOSEN_AT, Some(strap(6))), "chosen for the first time");
    unheard(&mut s, 1_000, until);
    s
}

/// Whether the choice was recorded as a retry.
fn choose(s: &mut Shadow<Log>, at: u64, want: Option<wrist_ble::policy::goals::Want>) -> bool {
    let mut retried = false;
    s.choose(Instant(at), 0, want, |_| retried = true);
    retried
}

fn strap(last: u8) -> wrist_ble::policy::goals::Want {
    wrist_ble::policy::goals::Want {
        profile: &wrist_ble::policy::profile::HEART_RATE,
        peer: wrist_ble::PeerAddr { kind: wrist_ble::AddrKind::PUBLIC, addr: wrist_ble::BdAddr::new([1, 2, 3, 4, 5, last]) },
        priority: 0,
    }
}

/// Every operation refused, each second from `from` to `until`.
fn unheard(s: &mut Shadow<Log>, from: u64, until: u64) {
    for t in (from..=until).step_by(1_000) {
        while s.issue().is_some() {
            s.submitted(Instant(t), Err(wrist_ble::Failure { kind: wrist_ble::FailureKind::NoResources, native: 0x64 }));
        }
        s.advance(Instant(t));
    }
}

fn strap_stage(s: &Shadow<Log>) -> wrist_ble::policy::peripheral::Stage {
    s.state().peers[0].expect("wanted").machine.stage
}

#[test]
fn a_retry_looks_for_a_stopped_strap_again() {
    use wrist_ble::policy::peripheral::{Stage, StopReason};
    let mut s = seeking_a_strap(400_000);
    assert_eq!(strap_stage(&s), Stage::Stopped(StopReason::NotFound));
    assert!(strap_stage(&s).stopped().is_some());
    assert!(s.retry(Instant(400_001), 0));
    assert!(strap_stage(&s).stopped().is_none());
    assert!(matches!(strap_stage(&s), Stage::Seeking { .. }), "{:?}", strap_stage(&s));
}

/// A retry whose give-up is due but not yet ticked is taken: the retry brings the core's clock to
/// now before it answers, so the stop it was owed counts.
#[test]
fn a_retry_once_the_give_up_is_due_but_not_ticked_is_taken() {
    use wrist_ble::policy::peripheral::{Stage, GIVE_UP};
    let give_up = STRAP_CHOSEN_AT + u64::from(GIVE_UP.0);
    let mut s = seeking_a_strap(give_up - 1_000);
    assert!(matches!(strap_stage(&s), Stage::Seeking { .. }), "{:?}", strap_stage(&s));
    assert!(strap_stage(&s).stopped().is_none(), "stopped as of the last step");
    assert!(s.retry(Instant(give_up + 5_000), 0));
    let m = s.state().peers[0].expect("wanted").machine;
    assert!(matches!(m.stage, Stage::Seeking { .. }), "{m:?}");
    assert_eq!(m.chosen_at, Instant(give_up + 5_000), "sought afresh from the retry");
}

/// A retry with nothing stopped is refused, says so, and leaves the search as it was; so is one
/// for a slot with nothing chosen.
#[test]
fn a_retry_with_nothing_stopped_is_refused_and_says_so() {
    let mut s = seeking_a_strap(60_000);
    let machine = |s: &Shadow<Log>| {
        let m = s.state().peers[0].expect("wanted").machine;
        (m.stage, m.chosen_at, m.attempts)
    };
    let before = machine(&s);
    assert!(!s.retry(Instant(60_500), 0));
    assert_eq!(machine(&s), before);
    assert!(!s.retry(Instant(60_600), 1));
}

/// One due to stop by the time it is chosen counts as stopped.
#[test]
fn a_stopped_strap_chosen_again_is_looked_for() {
    use wrist_ble::policy::peripheral::{Stage, GIVE_UP};
    let give_up = STRAP_CHOSEN_AT + u64::from(GIVE_UP.0);
    let mut s = seeking_a_strap(give_up - 1_000);
    let sought = strap_stage(&s);
    assert!(!choose(&mut s, give_up - 500, Some(strap(6))));
    assert_eq!(strap_stage(&s), sought, "still sought");
    assert!(choose(&mut s, give_up + 5_000, Some(strap(6))));
    assert_eq!(strap_stage(&s), Stage::Seeking { since: Instant(give_up + 5_000), quick: 0 });
    unheard(&mut s, give_up + 6_000, 2 * give_up + 10_000);
    assert!(strap_stage(&s).stopped().is_some());
    let at = 2 * give_up + 11_000;
    assert!(!choose(&mut s, at, Some(strap(7))));
    assert_eq!(s.state().peers[0].map(|p| (p.want.peer, p.machine.stage)), Some((strap(7).peer, Stage::Seeking { since: Instant(at), quick: 0 })));
    assert!(!choose(&mut s, at, None));
    assert!(s.state().peers[0].is_none());
}

#[test]
fn a_strap_chosen_with_the_radio_down_is_sought_once_it_is_back() {
    use wrist_ble::policy::chip::RESETS_PER_HOUR;
    use wrist_ble::policy::peripheral::{Stage, GIVE_UP};
    for (held, stopped) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut s = if stopped { seeking_a_strap(400_000) } else { driving() };
        assert_eq!(s.state().peers[0].is_some_and(|p| p.machine.stage.stopped().is_some()), stopped);
        let mut at = 401_000;
        if held {
            for _ in 0..=RESETS_PER_HOUR {
                s.start_failed(Instant(at));
                at += 1_000;
            }
            assert!(s.retry_at().is_some());
        } else {
            s.radio(Instant(at), false);
        }
        let _ = (s.issue(), s.chip_action());
        assert_eq!(choose(&mut s, at + 100, Some(strap(6))), stopped);
        assert!(matches!(strap_stage(&s), Stage::Seeking { .. }), "{:?}", strap_stage(&s));
        // The give-up does not run with the radio down.
        at += 2 * u64::from(GIVE_UP.0);
        s.advance(Instant(at));
        assert_eq!((s.issue(), s.chip_action()), (None, None), "held {held}");
        if held {
            s.retry_radio(Instant(at));
        } else {
            s.radio(Instant(at), true);
        }
        assert!(matches!(s.chip_action(), Some(Action::Start(_))));
        s.boot(Instant(at + 100), BOOTED);
        s.bonds(Instant(at + 100), 0);
        let mut asked = Vec::new();
        while let Some(op) = s.issue() {
            asked.push(op);
            s.submitted(Instant(at + 200), Ok(OpId(1)));
            if !op.kind().ends_with_event() {
                s.reported(Instant(at + 200), RadioEvent::Done(OpId(1), Ok(Outcome::Done)));
            }
        }
        assert!(matches!(asked.last(), Some(Op::Connect(..))), "held {held}, stopped {stopped}: {asked:?}");
    }
}

/// Every bring-up's boot comes after the driver stopped waiting for it, so each is one nobody
/// asked for: each counts once against the core's budget, whether the bring-up it stops ends
/// short or had the chip up, and the driver gives up at the boot past the budget.
#[test]
fn every_late_boot_counts_once_against_the_cores_budget() {
    use wrist_ble::policy::chip::RESETS_PER_HOUR;
    use wrist_bluenrg2::shadow::Recovery;
    use wrist_bluenrg2::wake::ble::Radio;
    for stopped_short in [true, false] {
        let mut s = Shadow::new(INFO, Goals::OFF, Log::default());
        assert!(s.set_mode(Mode::Drive));
        s.set_goals(Instant(0), goals());
        assert!(matches!(s.chip_action(), Some(Action::Start(_))));
        let mut at = 0;
        let mut boots = 0;
        loop {
            s.resetting();
            at += 4_000;
            s.event(Instant(at), BOOTED);
            boots += 1;
            match s.recover(Instant(at), stopped_short, true) {
                Recovery::Start { .. } => assert!(boots <= RESETS_PER_HOUR, "stopped short {stopped_short}: started again past the budget"),
                Recovery::GaveUp { .. } => break,
                Recovery::Up => panic!("a chip that restarted is not up"),
            }
        }
        assert_eq!((boots, Radio::of(s.state())), (RESETS_PER_HOUR + 1, Radio::Failed), "stopped short {stopped_short}");
    }
}

/// A chip that restarts by itself in the middle of each bring-up, after its boot, is counted once
/// a time: the start the restart asks for answers the bring-up it stopped.
#[test]
fn a_restart_during_a_bring_up_counts_once() {
    use wrist_ble::policy::chip::RESETS_PER_HOUR;
    use wrist_bluenrg2::shadow::Recovery;
    const WATCHDOG: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x05];
    let mut s = driving();
    let mut at = 1_000;
    let mut restarts = 0;
    loop {
        s.event(Instant(at), WATCHDOG);
        restarts += 1;
        match s.recover(Instant(at), true, true) {
            Recovery::Start { failed } => assert!(!failed && restarts <= RESETS_PER_HOUR, "restart {restarts}"),
            Recovery::GaveUp { .. } => break,
            Recovery::Up => panic!("a chip that restarted is not up"),
        }
        s.resetting();
        s.boot(Instant(at + 100), BOOTED);
        at += 1_000;
    }
    assert_eq!(restarts, RESETS_PER_HOUR + 1);
}

/// A chip that restarts by itself while up is started again.
#[test]
fn a_chip_that_restarts_while_up_is_started_again() {
    use wrist_bluenrg2::shadow::Recovery;
    const WATCHDOG: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x05];
    let mut s = driving();
    s.event(Instant(1_000), WATCHDOG);
    assert_eq!(s.recover(Instant(1_000), false, true), Recovery::Start { failed: false });
}

/// A bring-up that had the chip up before its boot was seen is up, its start left to the core.
#[test]
fn a_bring_up_whose_boot_was_not_seen_is_up() {
    use wrist_bluenrg2::shadow::Recovery;
    let mut s = Shadow::new(INFO, Goals::OFF, Log::default());
    assert!(s.set_mode(Mode::Drive));
    s.set_goals(Instant(0), goals());
    assert!(matches!(s.chip_action(), Some(Action::Start(_))));
    assert_eq!(s.recover(Instant(1_000), false, false), Recovery::Up);
}

/// The boot a reset asked for that is no start is a restart; one nobody asked for, while the core
/// starts, is that start's failure.
#[test]
fn a_boot_while_the_core_starts_restarts_it_if_asked_and_fails_it_if_not() {
    use wrist_bluenrg2::shadow::Recovery;
    const WATCHDOG: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x05];
    for asked in [true, false] {
        let mut s = Shadow::new(INFO, Goals::OFF, Log::default());
        assert!(s.set_mode(Mode::Drive));
        s.set_goals(Instant(0), goals());
        assert!(matches!(s.chip_action(), Some(Action::Start(_))));
        s.resetting();
        if asked {
            s.boot(Instant(100), WATCHDOG);
            assert!(s.chip_acting(), "asked");
        } else {
            s.event(Instant(100), WATCHDOG);
            assert!(!s.chip_acting(), "unasked");
            assert_eq!(s.recover(Instant(100), true, true), Recovery::Start { failed: true });
        }
    }
}

/// The driver learns whether the core took an answer or a passkey: only for the pairing asking.
#[test]
fn the_driver_hears_whether_its_answer_or_passkey_was_taken() {
    let digits = wrist_ble::SixDigits::from_low_digits(913_004);
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.event(Instant(1_000), PHONE);
    s.event(Instant(1_100), &[0x04, 0xFF, 0x08, 0x09, 0x04, 0x01, 0x08, 0x6C, 0xEE, 0x0D, 0x00]);
    assert!(!s.answer(Instant(1_200), wrist_ble::SixDigits::from_low_digits(913_005), true), "other digits");
    assert!(s.answer(Instant(1_300), digits, true));
    assert!(!s.answer(Instant(1_400), digits, true), "answered already");
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.event(Instant(1_000), PHONE);
    let link = ConnHandle::new(0x0801);
    assert!(!s.passkey(Instant(1_050), link, digits), "no pairing wants one");
    s.event(Instant(1_100), &[0x04, 0xFF, 0x04, 0x02, 0x04, 0x01, 0x08]);
    assert!(s.state().phones.wants_passkey().is_some());
    assert!(!s.passkey(Instant(1_150), ConnHandle::new(0x0802), digits), "not that link's");
    assert!(s.passkey(Instant(1_200), link, digits));
    assert!(!s.passkey(Instant(1_300), link, digits), "given already");
}

/// The core's view of the chip is kept each time it changes, each radio activity in its place:
/// advertising, its pause for new goals, a scan beside it, then the strap's initiation.
#[test]
fn the_cores_view_is_kept_as_it_changes() {
    use wrist_ble::policy::goals::{ScanGoal, Want};
    use wrist_ble::policy::profile::HEART_RATE;
    use wrist_bluenrg2::events::Translator;
    use wrist_bluenrg2::shadow::{record, trace};
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    let scan = ScanGoal { duration: wrist_ble::Millis::secs(5), duty: wrist_ble::ScanDuty::new(160, 96).unwrap() };
    let strap = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    s.set_goals(Instant(200), Goals { scan: Some(scan), peripherals: [Some(Want { profile: &HEART_RATE, peer: strap, priority: 0 }), None, None], ..goals() });
    let mut id = 2;
    for at in [200, 6_000u64] {
        s.advance(Instant(at));
        while let Some(op) = s.issue() {
            let c = wrist_bluenrg2::commands::central(&op, &Translator::new(INFO)).map(Into::into).or_else(|| wrist_bluenrg2::commands::command(&op, wrist_bluenrg2::commands::Name::new(b"UNA").unwrap(), |_| Some(LeConnRole::Peripheral), None)).expect("a command");
            s.command(Instant(at + u64::from(id)), c.opcode, c.params());
            s.submitted(Instant(at + u64::from(id)), Ok(OpId(id)));
            if !op.kind().ends_with_event() {
                s.reported(Instant(at + u64::from(id)), RadioEvent::Done(OpId(id), Ok(Outcome::Done)));
            }
            id += 1;
        }
    }
    let views: Vec<_> = s.observer.kept.iter().filter(|(kind, _)| *kind == record::VIEW).map(|(_, b)| trace::decode(Instant(0), b).expect("a view")).map(|v| (v.advertising, v.scanning, v.initiating)).collect();
    let (off, advertising, scanning, initiating) = ((false, false, false), (true, false, false), (true, true, false), (true, false, true));
    assert_eq!(views, [off, advertising, off, advertising, scanning, advertising, initiating]);
}


/// The driver's action just after records were lost may answer one of the core's the dump no
/// longer holds, so it is owed nothing; one past that is the driver's alone again.
#[test]
fn only_the_drivers_action_just_after_a_loss_is_owed_nothing() {
    use wrist_bluenrg2::shadow::verdict::NEAR;
    let mut s = asked();
    s.caught_up(Instant(1_400), snapshot(Some(link()), false), [], [], None);
    s.command(Instant(1_400 + NEAR), SECURITY_REQ, &[0x01, 0x08]);
    s.command(Instant(3_000), SECURITY_REQ, &[0x01, 0x08]);
    s.advance(Instant(4_000));
    let drivers: Vec<_> = s.observer.found.iter().filter(|d| !d.core).map(|d| (d.at, d.act)).collect();
    assert_eq!(drivers, [(3_000, Act::RequestSecurity)]);
}

/// A connection update of the phone's link to `interval`.
fn updated(interval: u8) -> [u8; 13] {
    [0x04, 0x3E, 0x0A, 0x03, 0x00, 0x01, 0x08, interval, 0x00, 0x00, 0x00, 0xF4, 0x01]
}

/// The first phone's link as `s` last recorded it.
fn phone_record(s: &Shadow<Log>) -> Vec<u8> {
    s.observer.kept.iter().rfind(|(kind, _)| *kind == wrist_bluenrg2::shadow::record::PHONES[0]).expect("a phone record").1.clone()
}

/// A shadow caught up at `at` to the encrypted phone's link as `watch` last recorded it.
fn caught_up(watch: &Shadow<Log>, at: u64) -> Shadow<Log> {
    caught_up_with(watch, at, goals())
}

/// [`caught_up`], to `goals`.
fn caught_up_with(watch: &Shadow<Log>, at: u64, goals: Goals) -> Shadow<Log> {
    let phone = phone_record(watch);
    let mut s = Shadow::new(INFO, goals, Log::default());
    s.set_goals(Instant(at), goals);
    assert!(s.seed());
    let mut view = snapshot(Some(link()), true);
    view.links[0] = view.links[0].map(|l| LinkStatus { encrypted: Some(true), ..l });
    s.caught_up(Instant(at), view, [phone.as_slice()], [], None);
    s
}

fn in_flight(s: &Shadow<Log>) -> Vec<wrist_ble::OpKind> {
    s.core_in_flight().map(|p| p.op.kind()).collect()
}

/// A phone's link a dump opens with, its parameters already as wanted, is asked nothing as the core
/// catches up: no ask holds back what the core does next, and a move off them is asked again.
#[test]
fn a_phones_link_caught_up_at_its_want_leaves_no_ask_open() {
    let mut watch = asked();
    carry_out(&mut watch, 1_300, Ok(OpId(2)));
    watch.event(Instant(1_400), ACCEPTED);
    watch.event(Instant(1_500), &updated(24));
    let mut s = caught_up(&watch, 2_000);
    assert_eq!(in_flight(&s), []);
    assert_eq!(phone_record(&s), phone_record(&watch), "the ask as the watch held it");
    let asks = s.counters().reasks;
    s.event(Instant(10_000), &updated(36));
    s.advance(Instant(14_000));
    assert_eq!(in_flight(&s), [wrist_ble::OpKind::UpdateParams]);
    assert_eq!(s.counters().reasks, asks + 1);
}

/// An ask on the air when a dump opens is still there once the core catches up.
#[test]
fn a_phones_link_caught_up_with_an_ask_on_the_air_holds_it() {
    let mut watch = asked();
    carry_out(&mut watch, 1_300, Ok(OpId(2)));
    assert_eq!(in_flight(&caught_up(&watch, 2_000)), [wrist_ble::OpKind::UpdateParams]);
}

/// A phone that let an ask time out is asked nothing more once the core catches up.
#[test]
fn a_phones_link_caught_up_after_an_unanswered_ask_is_asked_no_more() {
    const TIMED_OUT: &[u8] = &[0x04, 0xFF, 0x05, 0x01, 0x08, 0x01, 0x08, 0x00];
    let mut watch = asked();
    carry_out(&mut watch, 1_300, Ok(OpId(2)));
    watch.event(Instant(31_300), TIMED_OUT);
    let mut s = caught_up(&watch, 32_000);
    s.advance(Instant(90_000));
    assert_eq!(in_flight(&s), []);
    assert_eq!(s.counters().reasks, 0);
}

/// A link holding what the console asked of it is not asked for the menu's once the core catches up.
#[test]
fn a_phones_link_caught_up_at_the_consoles_want_is_not_asked_for_the_menus() {
    let mut watch = asked();
    carry_out(&mut watch, 1_300, Ok(OpId(2)));
    watch.event(Instant(1_400), ACCEPTED);
    watch.event(Instant(1_500), &updated(24));
    watch.interval_now(Instant(5_000), 80, 80);
    carry_out(&mut watch, 5_000, Ok(OpId(3)));
    watch.event(Instant(5_100), ACCEPTED);
    watch.event(Instant(5_200), &updated(80));
    let mut s = caught_up(&watch, 6_000);
    s.advance(Instant(60_000));
    assert_eq!(in_flight(&s), []);
    assert_eq!(s.counters().reasks, 0);
}

/// The want that changed while an ask was on the air is asked once that ask is answered, after the
/// core catches up too.
#[test]
fn a_phones_link_caught_up_with_an_older_wants_ask_on_the_air_asks_the_new_one_after_it() {
    let mut watch = asked();
    carry_out(&mut watch, 1_300, Ok(OpId(2)));
    let battery = Goals { phone: PhoneGoal { link: Power::Battery, ..goals().phone }, power: Power::Battery, ..goals() };
    watch.set_goals(Instant(1_500), battery);
    let mut s = caught_up_with(&watch, 2_000, battery);
    s.event(Instant(3_000), ACCEPTED);
    watch.event(Instant(3_000), ACCEPTED);
    let (code, params) = sent(&watch.issue().expect("the new want's ask"));
    s.command(Instant(3_001), code, &params);
    s.advance(Instant(4_000));
    assert_eq!(s.observer.found, []);
}

/// The console's ask the chip refused is asked again after the core catches up, at the intervals
/// the console gave.
#[test]
fn a_phones_link_caught_up_after_a_refused_console_ask_asks_it_again() {
    let mut watch = asked();
    carry_out(&mut watch, 1_300, Ok(OpId(2)));
    watch.event(Instant(1_400), ACCEPTED);
    watch.event(Instant(1_500), &updated(24));
    watch.interval_now(Instant(5_000), 300, 400);
    let op = watch.issue().expect("the console's ask");
    let (code, params) = sent(&op);
    watch.command(Instant(5_000), code, &params);
    watch.submitted(Instant(5_000), Err(refused(&op, Some(LeConnRole::Peripheral), BleStatus::INSUFFICIENT_RESOURCES)));
    let s = caught_up(&watch, 5_100);
    assert_eq!(s.core_in_flight().map(|p| p.op).collect::<Vec<_>>(), [op]);
    assert_eq!(s.counters().reasks, 1);
}

/// A watch that lost a read on the phone's link, so knows none of its parameters, and asked again.
fn asked_with_params_unknown() -> Shadow<Log> {
    let mut watch = asked();
    carry_out(&mut watch, 1_300, Ok(OpId(2)));
    watch.event(Instant(1_400), ACCEPTED);
    watch.event(Instant(1_500), &updated(24));
    watch.event(Instant(5_000), CUT);
    assert!(watch.snapshot_wanted());
    let mut view = snapshot(Some(link()), false);
    view.links[0] = view.links[0].map(|l| LinkStatus { encrypted: Some(true), ..l });
    watch.snapshotted(Instant(5_000), Ok(view));
    carry_out(&mut watch, 5_000, Ok(OpId(3)));
    assert_eq!(in_flight(&watch), [wrist_ble::OpKind::UpdateParams]);
    watch
}

fn on_battery() -> Goals {
    Goals { phone: PhoneGoal { link: Power::Battery, ..goals().phone }, power: Power::Battery, ..goals() }
}

#[test]
fn an_ask_on_the_air_with_the_links_parameters_unknown_is_caught_up() {
    let mut watch = asked_with_params_unknown();
    let mut s = caught_up(&watch, 6_000);
    assert_eq!(in_flight(&s), [wrist_ble::OpKind::UpdateParams]);
    for x in [&mut watch, &mut s] {
        x.set_goals(Instant(7_000), on_battery());
        x.advance(Instant(10_000));
    }
    assert!(!watch.issuing(), "the watch waits for the answer");
    for x in [&mut watch, &mut s] {
        x.event(Instant(12_000), ACCEPTED);
    }
    let (code, params) = sent(&watch.issue().expect("the new want's ask"));
    s.command(Instant(12_001), code, &params);
    s.advance(Instant(20_000));
    assert_eq!(s.observer.found, []);
}

#[test]
fn a_link_that_answers_no_ask_is_caught_up_with_its_parameters_unknown() {
    const TIMED_OUT: &[u8] = &[0x04, 0xFF, 0x05, 0x01, 0x08, 0x01, 0x08, 0x00];
    let mut watch = asked_with_params_unknown();
    watch.event(Instant(35_000), TIMED_OUT);
    let mut s = caught_up(&watch, 36_000);
    for x in [&mut watch, &mut s] {
        x.set_goals(Instant(37_000), on_battery());
        x.advance(Instant(60_000));
    }
    assert!(!watch.issuing());
    assert_eq!(s.observer.found, []);
}

#[test]
fn the_consoles_want_is_caught_up_during_a_pairing() {
    const NUMERIC: &[u8] = &[0x04, 0xFF, 0x08, 0x09, 0x04, 0x01, 0x08, 0x40, 0xE2, 0x01, 0x00];
    const PAIRED: &[u8] = &[0x04, 0xFF, 0x06, 0x07, 0x04, 0x01, 0x08, 0x00, 0x00];
    let mut watch = asked();
    carry_out(&mut watch, 1_300, Ok(OpId(2)));
    watch.event(Instant(1_400), ACCEPTED);
    watch.event(Instant(1_500), &updated(24));
    watch.interval_now(Instant(5_000), 80, 80);
    carry_out(&mut watch, 5_000, Ok(OpId(3)));
    watch.event(Instant(5_100), ACCEPTED);
    watch.event(Instant(5_200), &updated(80));
    watch.event(Instant(10_000), NUMERIC);
    let mut s = caught_up(&watch, 11_000);
    for x in [&mut watch, &mut s] {
        x.event(Instant(12_000), PAIRED);
        x.event(Instant(12_010), ENCRYPTED);
        x.advance(Instant(60_000));
    }
    assert!(!watch.issuing(), "the link is at the console's want");
    assert_eq!(s.observer.found, []);
}

/// A want the chip has refused as often as it is asked for is asked for no more once the core
/// catches up.
#[test]
fn a_phones_link_caught_up_with_its_asks_spent_is_asked_no_more() {
    let mut watch = asked();
    let mut at = 1_300;
    while watch.issuing() {
        let op = watch.issue().expect("an ask");
        let (code, params) = sent(&op);
        watch.command(Instant(at), code, &params);
        watch.submitted(Instant(at), Err(refused(&op, Some(LeConnRole::Peripheral), BleStatus::INSUFFICIENT_RESOURCES)));
        at += 60_000;
        watch.advance(Instant(at));
    }
    assert!(watch.counters().reasks > 0);
    let mut s = caught_up(&watch, at);
    s.advance(Instant(at + 60_000));
    assert_eq!(in_flight(&s), []);
    assert_eq!(s.counters().reasks, 0);
}

/// The phone's link up and encrypted while advertising: the core's ask waits to be handed out.
fn ask_waiting() -> Shadow<Log> {
    let mut s = driving();
    carry_out(&mut s, 100, Ok(OpId(1)));
    s.event(Instant(1_000), PHONE);
    s.event(Instant(1_300), ENCRYPTED);
    assert!(s.issuing());
    s
}

fn judged(mut s: Shadow<Log>) -> Vec<Disagreement> {
    s.advance(Instant(9_000));
    s.finish();
    s.observer.found
}

#[test]
fn the_cores_ask_carried_out_while_a_probe_has_the_chip_is_no_disagreement() {
    let mut s = ask_waiting();
    s.testing(Instant(1_305), true);
    assert!(matches!(carry_out(&mut s, 1_310, Ok(OpId(2))), Op::UpdateParams(..)));
    assert_eq!(judged(s), []);
}

#[test]
fn the_cores_ask_carried_out_after_a_probe_or_a_slow_pass_is_no_disagreement() {
    let mut s = ask_waiting();
    s.testing(Instant(1_305), true);
    s.testing(Instant(2_500), false);
    assert!(matches!(carry_out(&mut s, 2_510, Ok(OpId(2))), Op::UpdateParams(..)));
    assert_eq!(judged(s), []);
    let mut s = ask_waiting();
    carry_out(&mut s, 2_000, Ok(OpId(2)));
    assert_eq!(judged(s), []);
}

#[test]
fn an_operation_the_driver_never_sends_is_the_cores_alone() {
    let mut s = ask_waiting();
    let op = s.issue().expect("the ask");
    s.submitted(Instant(1_310), Err(wrist_ble::Failure { kind: wrist_ble::FailureKind::Unknown, native: 0 }));
    let Op::UpdateParams(_, p) = op else { panic!("{op:?}") };
    let ask = Act::Ask(p.interval_min().as_u16(), p.interval_max().as_u16(), p.latency());
    assert_eq!(judged(s), [Disagreement { at: 1_310, core: true, act: ask }]);
}

#[test]
fn a_command_of_the_drivers_own_leaves_the_cores_handed_operation_waiting_for_its_own() {
    let mut s = ask_waiting();
    let op = s.issue().expect("the ask");
    s.command(Instant(1_310), SECURITY_REQ, &0x0801u16.to_le_bytes());
    let (code, params) = sent(&op);
    s.command(Instant(2_000), code, &params);
    s.submitted(Instant(2_000), Ok(OpId(2)));
    assert_eq!(judged(s), [Disagreement { at: 1_310, core: false, act: Act::RequestSecurity }]);
}

/// Each phone's link has a record of its own, and a core caught up to both holds both; lost
/// events leave the snapshot the shadow makes with both links.
#[test]
fn two_phones_links_are_each_recorded_and_caught_up() {
    use wrist_bluenrg2::shadow::record::PHONES;
    const SECOND: &[u8] = &[0x04, 0x3E, 0x13, 0x01, 0x00, 0x02, 0x08, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0x24, 0x00, 0x00, 0x00, 0xF4, 0x01, 0x00];
    let second = ConnHandle::new(0x0802);
    let mut watch = asked();
    watch.event(Instant(2_000), SECOND);
    watch.event(Instant(2_300), &[0x04, 0x08, 0x04, 0x00, 0x02, 0x08, 0x01]);
    let slots = [link(), second].map(|l| watch.phone_slot(l).expect("a slot"));
    assert_ne!(slots[0], slots[1]);
    let record = |kind| watch.observer.kept.iter().rfind(|(k, _)| *k == kind).expect("a phone record").1.clone();
    let records = PHONES.map(record);
    assert_eq!(records.each_ref().map(|r| u16::from_le_bytes([r[2], r[3]])), [0x0801, 0x0802]);

    let mut s = Shadow::new(INFO, goals(), Log::default());
    s.set_goals(Instant(3_000), goals());
    assert!(s.seed());
    let mut view = snapshot(Some(link()), false);
    view.links[1] = view.links[0].map(|l| LinkStatus { link: second, ..l });
    view.links = view.links.map(|l| l.map(|l| LinkStatus { encrypted: Some(true), ..l }));
    s.caught_up(Instant(3_000), view, records.iter().map(Vec::as_slice), [], None);
    let held = |s: &Shadow<Log>| s.state().phones.slots().map(|(slot, l)| (slot, l.link, l.since, l.security)).collect::<Vec<_>>();
    assert_eq!(held(&s), held(&watch));
    assert_eq!(held(&s).len(), 2);
}

/// The first of two centrals left, so the watch records the other in the second slot alone: a core
/// caught up to that holds it there too, and records it as the watch does.
#[test]
fn a_link_alone_in_the_second_slot_is_caught_up_there() {
    use wrist_bluenrg2::shadow::record::PHONES;
    const SECOND: &[u8] = &[0x04, 0x3E, 0x13, 0x01, 0x00, 0x02, 0x08, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0x24, 0x00, 0x00, 0x00, 0xF4, 0x01, 0x00];
    let second = ConnHandle::new(0x0802);
    let mut watch = asked();
    watch.event(Instant(2_000), SECOND);
    watch.event(Instant(2_300), &[0x04, 0x08, 0x04, 0x00, 0x02, 0x08, 0x01]);
    watch.event(Instant(2_600), &[0x04, 0x05, 0x04, 0x00, 0x01, 0x08, 0x13]);
    let records = |s: &Shadow<Log>| PHONES.map(|kind| s.observer.kept.iter().rfind(|(k, _)| *k == kind).map_or_default(|(_, b)| b.clone()));
    let recorded = records(&watch);
    assert!(recorded[0].is_empty() && !recorded[1].is_empty());

    let mut s = Shadow::new(INFO, goals(), Log::default());
    s.set_goals(Instant(3_000), goals());
    assert!(s.seed());
    let mut view = snapshot(Some(second), false);
    view.links[0] = view.links[0].map(|l| LinkStatus { encrypted: Some(true), ..l });
    s.caught_up(Instant(3_000), view, recorded.iter().map(Vec::as_slice), [], None);
    let held = |s: &Shadow<Log>| s.state().phones.slots().map(|(slot, l)| (slot, l.link, l.since, l.security)).collect::<Vec<_>>();
    assert_eq!(held(&s), held(&watch));
    assert_eq!(held(&s).len(), 1);
    assert_eq!(records(&s).map(|r| r.is_empty()), [true, false]);
    assert_eq!(s.phone_params(second), watch.phone_params(second));
}

/// A driven connection that fails on its own ends at the driver's report of it, never at the
/// chip's packet as a second answer.
#[test]
fn a_failed_initiation_in_the_stream_is_not_a_second_answer() {
    use wrist_ble::policy::goals::Want;
    use wrist_ble::policy::profile::HEART_RATE;
    let mut s = Shadow::new(INFO, Goals::OFF, Log::default());
    assert!(s.set_mode(Mode::Drive));
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    s.set_goals(Instant(0), Goals { radio_on: true, peripherals: [Some(Want { profile: &HEART_RATE, peer, priority: 0 }), None, None], ..Goals::OFF });
    assert!(matches!(s.chip_action(), Some(Action::Start(_))));
    s.boot(Instant(100), BOOTED);
    s.bonds(Instant(100), 0);
    let mut id = 0;
    let connect = loop {
        id += 1;
        let op = s.issue().expect("an operation to carry out");
        let c = wrist_bluenrg2::commands::command_for(&op, wrist_bluenrg2::commands::Name::new(b"UNA").unwrap(), &wrist_bluenrg2::events::Translator::new(INFO)).expect("a command");
        s.command(Instant(101), c.opcode, c.params());
        s.submitted(Instant(101), Ok(OpId(id)));
        if matches!(op, Op::Connect(..)) {
            break OpId(id);
        }
        s.reported(Instant(101), RadioEvent::Done(OpId(id), Ok(Outcome::Done)));
        assert!(id < 10, "no connection asked");
    };
    // LE Connection Complete, 0x3E: none formed.
    s.event(Instant(200), &[0x04, 0x3E, 0x13, 0x01, 0x3E, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert!(s.core_in_flight().any(|p| p.id == connect), "the driver's to report");
    s.reported(Instant(200), RadioEvent::Done(connect, Err(wrist_bluenrg2::ops::refusal(BleStatus::CONNECTION_FAILED_TO_ESTABLISH))));
    assert!(!s.core_in_flight().any(|p| p.id == connect));
}
