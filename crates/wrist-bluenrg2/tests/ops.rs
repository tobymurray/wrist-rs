//! The operations the chip has taken: ids, deadlines, and the event that ends each.

use wrist_ble::{
    AddrKind, AdvParams, BdAddr, BluetoothUuid, ConnHandle, ConnParams, DisconnectReason, DiscoverWhat, Failure, FailureKind, Interval,
    LeConnRole, LinkParams, LinkStatus, Op, OpId, Outcome, PairingEvent, PairingStep, PeerAddr, RadioEvent, ResetCause, SchedKind, Reason,
    Timeout, MAX_LINKS,
};
use wrist_ble::Lost;
use bluenrg2::BleStatus;
use wrist_bluenrg2::driver::Unanswered;
use wrist_bluenrg2::ops::{refusal, refused, unanswered, Ops, MAX_PENDING};
use wrist_bluenrg2::INFO;

const OK: BleStatus = BleStatus::SUCCESS;

fn link(n: u16) -> ConnHandle {
    ConnHandle::new(0x0800 + n)
}

const ADV: AdvParams = AdvParams { interval: wrist_ble::AdvInterval::new(160, 160).unwrap(), admits: Some(wrist_ble::Admits::Anyone) };

fn ask(l: ConnHandle) -> Op {
    let params = ConnParams::new(12, 24, 0, 500, 4).unwrap();
    Op::UpdateParams(l, params)
}

fn done(id: u16) -> RadioEvent {
    RadioEvent::Done(OpId(id), Ok(Outcome::Done))
}

fn failed(id: u16, kind: FailureKind) -> RadioEvent {
    RadioEvent::Done(OpId(id), Err(Failure { kind, native: 0 }))
}

#[test]
fn an_operation_its_answer_ends_is_done_at_once_and_ids_count_up() {
    let mut ops = Ops::default();
    assert_eq!(ops.answered(&Op::Advertise(Some(ADV)), OK, 0), Ok(OpId(0)));
    assert_eq!(ops.answered(&Op::AllowRebond(link(1)), OK, 0), Ok(OpId(1)));
    assert_eq!((ops.ended(), ops.ended(), ops.ended()), (Some(done(0)), Some(done(1)), None));
    assert_eq!(ops.due(), None);
}

#[test]
fn a_refusal_keeps_the_chips_code_and_takes_no_id() {
    let mut ops = Ops::default();
    let r = ops.answered(&Op::Advertise(Some(ADV)), BleStatus::COMMAND_DISALLOWED, 0);
    assert_eq!(r, Err(Failure { kind: FailureKind::ModeExclusion, native: 0x0C }));
    assert_eq!(ops.ended(), None);
    assert_eq!(ops.answered(&Op::Advertise(None), OK, 0), Ok(OpId(0)), "the refused one used no id");
}

#[test]
fn the_chips_refusals_read_as_the_core_reads_them() {
    for (status, kind) in [
        (0x0C, FailureKind::ModeExclusion),
        (0x46, FailureKind::ModeExclusion),
        (0x82, FailureKind::Schedule(SchedKind::NoSlot)),
        (0x84, FailureKind::Schedule(SchedKind::NewIntervalFailed)),
        (0x85, FailureKind::Schedule(SchedKind::IntervalTooLarge)),
        (0x86, FailureKind::Schedule(SchedKind::LengthFailed)),
        (0x64, FailureKind::NoResources),
        (0x02, FailureKind::NotConnected),
        (0x3E, FailureKind::NotEstablished),
        (0x41, FailureKind::Unknown),
    ] {
        assert_eq!(refusal(BleStatus::new(status)), Failure { kind, native: u16::from(status) }, "{status:02x}");
    }
    assert_eq!(unanswered(Unanswered::NoReply).kind, FailureKind::Timeout);
    assert_eq!(unanswered(Unanswered::NotTaken).kind, FailureKind::NotTaken);
    assert_eq!(unanswered(Unanswered::Restarted).kind, FailureKind::NotTaken);
    assert_eq!(unanswered(Unanswered::TooLong).kind, FailureKind::Unknown);
}

#[test]
fn an_operation_ended_by_an_event_waits_for_it_and_no_other() {
    let mut ops = Ops::default();
    let params = LinkParams { interval: Interval::from_u16(24), latency: 0, timeout: Timeout::from_u16(500) };
    ops.answered(&ask(link(1)), OK, 0).unwrap();
    ops.answered(&Op::RequestSecurity(link(1)), OK, 0).unwrap();
    ops.answered(&Op::Disconnect(link(2), DisconnectReason::RemoteUserTerminatedConn), OK, 0).unwrap();
    ops.saw(&RadioEvent::Params { link: link(2), result: Ok(params) });
    ops.saw(&RadioEvent::Params { link: link(1), result: Ok(params) });
    ops.saw(&RadioEvent::Pairing(PairingEvent { link: link(1), step: PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(123_456)) }));
    ops.saw(&RadioEvent::LinkDown { link: link(2), reason: Reason(0x16) });
    assert_eq!((ops.ended(), ops.due()), (None, None), "each ended by its own event, which is its report");
}

#[test]
fn an_event_leaves_what_waits_on_another_link_or_for_another_event() {
    let mut ops = Ops::default();
    let params = LinkParams { interval: Interval::from_u16(24), latency: 0, timeout: Timeout::from_u16(500) };
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) };
    for op in [ask(link(1)), ask(link(2)), Op::RequestSecurity(link(1)), Op::RequestSecurity(link(2))] {
        ops.answered(&op, OK, 9).unwrap();
    }
    ops.saw(&RadioEvent::LinkUp { link: link(3), role: LeConnRole::Peripheral, peer, params: None });
    ops.saw(&RadioEvent::Params { link: link(1), result: Ok(params) });
    ops.saw(&RadioEvent::Encryption { link: link(2), on: Ok(true) });
    ops.expire(9);
    let left = (ops.ended(), ops.ended(), ops.ended());
    assert_eq!(left, (Some(failed(1, FailureKind::Timeout)), Some(failed(2, FailureKind::Timeout)), None));
}

#[test]
fn a_link_going_down_fails_what_waited_on_it() {
    let mut ops = Ops::default();
    ops.answered(&ask(link(1)), OK, 0).unwrap();
    ops.answered(&ask(link(2)), OK, 0).unwrap();
    ops.saw(&RadioEvent::LinkDown { link: link(1), reason: Reason(0x13) });
    assert_eq!(ops.ended(), Some(failed(0, FailureKind::NotConnected)));
    assert_eq!(ops.ended(), None);
    assert!(ops.due().is_some(), "link 2's ask still waits");
}

#[test]
fn the_central_taking_the_ask_ends_it() {
    let mut ops = Ops::default();
    ops.answered(&ask(link(1)), OK, 0).unwrap();
    ops.saw(&RadioEvent::ParamsAnswered { link: link(2), accepted: true });
    assert_eq!(ops.ended(), None);
    ops.saw(&RadioEvent::ParamsAnswered { link: link(1), accepted: true });
    assert_eq!(ops.ended(), Some(done(0)));
}

#[test]
fn a_chip_that_restarts_holds_nothing() {
    for event in [RadioEvent::ChipReset(ResetCause::Watchdog), RadioEvent::Ready(INFO)] {
        let mut ops = Ops::default();
        ops.answered(&ask(link(1)), OK, 0).unwrap();
        ops.saw(&event);
        assert_eq!((ops.due(), ops.ended()), (None, None), "{event:?}");
    }
}

#[test]
fn an_operation_past_its_deadline_times_out() {
    let mut ops = Ops::default();
    ops.answered(&ask(link(1)), OK, 5_000).unwrap();
    assert_eq!(ops.due(), Some(5_000));
    ops.expire(4_999);
    assert_eq!(ops.ended(), None);
    ops.expire(5_000);
    assert_eq!(ops.ended(), Some(failed(0, FailureKind::Timeout)));
}

#[test]
fn more_waiting_than_fit_is_refused() {
    let mut ops = Ops::default();
    for n in 0..MAX_PENDING {
        ops.answered(&ask(link(u16::try_from(n).unwrap())), OK, 0).unwrap();
    }
    assert_eq!(ops.answered(&ask(link(99)), OK, 0).map_err(|f| f.kind), Err(FailureKind::NoResources));
}

#[test]
fn endings_past_what_the_queue_holds_are_lost_and_said_to_be() {
    let mut ops = Ops::default();
    for _ in 0..17 {
        ops.answered(&Op::Advertise(None), OK, 0).unwrap();
    }
    assert_eq!(ops.ended(), Some(RadioEvent::EventsLost(Lost::Driver)));
    assert_eq!(ops.ended(), Some(done(0)), "the oldest first");
}

#[test]
fn an_operation_taken_on_a_link_already_down_is_ended_at_once() {
    let mut ops = Ops::default();
    ops.saw(&RadioEvent::LinkDown { link: link(1), reason: Reason(0x13) });
    assert_eq!(ops.answered(&ask(link(1)), OK, 9), Ok(OpId(0)));
    assert_eq!(ops.ended(), Some(failed(0, FailureKind::NotConnected)));
    assert_eq!(ops.answered(&Op::Disconnect(link(1), DisconnectReason::RemoteUserTerminatedConn), OK, 9), Ok(OpId(1)));
    assert_eq!(ops.ended(), Some(RadioEvent::Done(OpId(1), Ok(Outcome::Done))), "its going down came first: the hang-up is done");
    assert_eq!(ops.due(), None);
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) };
    ops.saw(&RadioEvent::LinkUp { link: link(1), role: LeConnRole::Peripheral, peer, params: None });
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    ops.saw(&RadioEvent::LinkDown { link: link(2), reason: Reason(0x13) });
    ops.saw(&RadioEvent::EventsLost(Lost::Driver));
    ops.answered(&ask(link(2)), OK, 9).unwrap();
    assert_eq!((ops.ended(), ops.due()), (None, Some(9)), "made again, the link holds an ask; after a loss, nothing is known to be down");
}

#[test]
fn a_link_stays_down_while_others_come_and_go() {
    let mut ops = Ops::default();
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) };
    ops.saw(&RadioEvent::LinkDown { link: link(1), reason: Reason(0x13) });
    for _ in 0..9 {
        ops.saw(&RadioEvent::LinkUp { link: link(2), role: LeConnRole::Peripheral, peer, params: None });
        ops.saw(&RadioEvent::LinkDown { link: link(2), reason: Reason(0x13) });
    }
    for n in 3..9 {
        ops.saw(&RadioEvent::LinkDown { link: link(n), reason: Reason(0x13) });
    }
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    assert_eq!(ops.ended(), Some(failed(0, FailureKind::NotConnected)), "eight links down fill the record; link 1 is still in it");
    ops.saw(&RadioEvent::LinkDown { link: link(10), reason: Reason(0x13) });
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    assert_eq!((ops.ended(), ops.due()), (None, Some(9)), "a ninth pushes out the oldest");
}

#[test]
fn the_central_taking_an_ask_ends_the_oldest_on_its_link() {
    let mut ops = Ops::default();
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    ops.saw(&RadioEvent::ParamsAnswered { link: link(1), accepted: true });
    assert_eq!(ops.ended(), Some(RadioEvent::Done(OpId(0), Ok(Outcome::Done))));
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    ops.saw(&RadioEvent::ParamsAnswered { link: link(1), accepted: true });
    assert_eq!(ops.ended(), Some(RadioEvent::Done(OpId(1), Ok(Outcome::Done))), "not the newer one in the freed slot");
}

#[test]
fn the_down_record_holds_each_link_once_and_lets_the_oldest_go_first() {
    let mut ops = Ops::default();
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) };
    let down = |ops: &mut Ops, n| ops.saw(&RadioEvent::LinkDown { link: link(n), reason: Reason(0x13) });
    let up = |ops: &mut Ops, n| ops.saw(&RadioEvent::LinkUp { link: link(n), role: LeConnRole::Peripheral, peer, params: None });
    down(&mut ops, 1);
    down(&mut ops, 1);
    up(&mut ops, 1);
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    assert_eq!(ops.ended(), None, "down twice and up once is up");
    for n in 2..10 {
        down(&mut ops, n);
    }
    up(&mut ops, 2);
    down(&mut ops, 10);
    down(&mut ops, 11);
    ops.answered(&ask(link(10)), OK, 9).unwrap();
    assert_eq!(ops.ended(), Some(failed(1, FailureKind::NotConnected)), "the newest stays");
    ops.answered(&ask(link(3)), OK, 9).unwrap();
    assert_eq!(ops.ended(), None, "the oldest went");
}

#[test]
fn a_snapshot_without_a_link_ends_what_waited_on_it_as_its_going_down_would() {
    let mut ops = Ops::default();
    ops.answered(&Op::Disconnect(link(1), DisconnectReason::RemoteUserTerminatedConn), OK, 9).unwrap();
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    ops.answered(&ask(link(2)), OK, 9).unwrap();
    let mut links = [None; MAX_LINKS];
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) };
    links[3] = Some(LinkStatus { link: link(2), role: LeConnRole::Peripheral, peer, encrypted: None });
    ops.resynced(&links, false);
    assert_eq!(ops.ended(), Some(failed(1, FailureKind::NotConnected)), "the hang-up is over, as a link going down ends it");
    assert_eq!(ops.ended(), None);
    assert_eq!(ops.due(), Some(9), "the ask on the link still there waits");
}

#[test]
fn a_cancel_taken_ends_the_connection() {
    let mut ops = Ops::default();
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) };
    let params = ConnParams::new(40, 40, 0, 400, 4).unwrap();
    ops.answered(&Op::Connect(peer, params), OK, 9).unwrap();
    ops.answered(&Op::CancelConnect, OK, 9).unwrap();
    assert!(!ops.connecting());
    assert_eq!((ops.ended(), ops.ended()), (Some(done(1)), None), "the cancel reports its end, the connection none");
}

fn up(ops: &mut Ops, l: ConnHandle, role: LeConnRole) {
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) };
    ops.saw(&RadioEvent::LinkUp { link: l, role, peer, params: None });
}

#[test]
fn an_interval_ask_refused_not_allowed_is_busy_and_anything_else_so_refused_is_excluded() {
    let mut ops = Ops::default();
    up(&mut ops, link(1), LeConnRole::Peripheral);
    assert_eq!(ops.answered(&ask(link(1)), BleStatus::NOT_ALLOWED, 9), Err(Failure { kind: FailureKind::Busy, native: 0x46 }));
    let phone = Some(LeConnRole::Peripheral);
    assert_eq!(refused(&ask(link(1)), phone, BleStatus::NOT_ALLOWED).kind, FailureKind::Busy);
    assert_eq!(refused(&Op::Advertise(Some(ADV)), None, BleStatus::NOT_ALLOWED).kind, FailureKind::ModeExclusion);
    assert_eq!(refused(&ask(link(1)), phone, BleStatus::COMMAND_DISALLOWED).kind, FailureKind::ModeExclusion);
    assert_eq!(refused(&ask(link(1)), phone, BleStatus::INTERVAL_TOO_LARGE), refusal(BleStatus::INTERVAL_TOO_LARGE));
}

/// The chip's code beside advertising at seven links (HARDWARE.md).
#[test]
fn a_general_failure_excludes_a_link_out_and_tells_nothing_of_anything_else() {
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1; 6]) };
    let connect = Op::Connect(peer, ConnParams::new(84, 84, 0, 400, 4).unwrap());
    assert_eq!(refused(&connect, None, BleStatus::FAILED), Failure { kind: FailureKind::ModeExclusion, native: 0x41 });
    assert_eq!(refused(&Op::Advertise(Some(ADV)), None, BleStatus::FAILED).kind, FailureKind::Unknown);
}

#[test]
fn on_a_central_link_command_disallowed_and_not_allowed_are_busy() {
    let mut ops = Ops::default();
    up(&mut ops, link(1), LeConnRole::Central);
    up(&mut ops, link(2), LeConnRole::Peripheral);
    let discover = Op::Discover(link(1), DiscoverWhat::Service(BluetoothUuid::from_u16(0x180D)));
    for (op, status) in [(ask(link(1)), BleStatus::COMMAND_DISALLOWED), (discover, BleStatus::NOT_ALLOWED), (discover, BleStatus::COMMAND_DISALLOWED)] {
        assert_eq!(ops.answered(&op, status, 9), Err(Failure { kind: FailureKind::Busy, native: u16::from(status.into_inner()) }), "{op:?}");
    }
    assert_eq!(ops.answered(&ask(link(2)), BleStatus::COMMAND_DISALLOWED, 9).map_err(|f| f.kind), Err(FailureKind::ModeExclusion), "the phone's link");
    assert_eq!(ops.answered(&ask(link(1)), BleStatus::INTERVAL_TOO_LARGE, 9), Err(refusal(BleStatus::INTERVAL_TOO_LARGE)));
}

/// After the Security Manager's timeout on a link the chip refuses its security request as an
/// unknown connection, and no outcome follows (HARDWARE.md).
#[test]
fn a_security_request_refused_for_an_unknown_connection_can_never_succeed() {
    let mut ops = Ops::default();
    let request = Op::RequestSecurity(link(1));
    assert_eq!(ops.answered(&request, BleStatus::STATUS_UNKNOWN_CONNECTION_ID, 9), Err(Failure { kind: FailureKind::Spent, native: 0x40 }));
    let phone = Some(LeConnRole::Peripheral);
    assert_eq!(refused(&ask(link(1)), phone, BleStatus::STATUS_UNKNOWN_CONNECTION_ID), refusal(BleStatus::STATUS_UNKNOWN_CONNECTION_ID));
    assert_eq!(refused(&request, phone, BleStatus::COMMAND_DISALLOWED).kind, FailureKind::ModeExclusion);
}

/// After its L2CAP timeout on a link the chip refuses every interval ask there `INVALID_PARAMS`
/// (HARDWARE.md); on a central link the code is an ordinary refusal.
#[test]
fn a_phones_interval_ask_refused_invalid_params_can_never_succeed() {
    let mut ops = Ops::default();
    up(&mut ops, link(1), LeConnRole::Peripheral);
    up(&mut ops, link(2), LeConnRole::Central);
    assert_eq!(ops.answered(&ask(link(1)), BleStatus::INVALID_PARAMS, 9), Err(Failure { kind: FailureKind::Spent, native: 0x42 }));
    assert_eq!(ops.answered(&ask(link(2)), BleStatus::INVALID_PARAMS, 9), Err(refusal(BleStatus::INVALID_PARAMS)));
    assert_eq!(refusal(BleStatus::INVALID_PARAMS).kind, FailureKind::Unknown);
    assert_eq!(refused(&Op::RequestSecurity(link(1)), Some(LeConnRole::Peripheral), BleStatus::INVALID_PARAMS), refusal(BleStatus::INVALID_PARAMS));
}

#[test]
fn a_refusal_on_a_link_already_down_is_not_connected_whatever_the_code() {
    let mut ops = Ops::default();
    ops.saw(&RadioEvent::LinkDown { link: link(1), reason: Reason(0x13) });
    let request = Op::RequestSecurity(link(1));
    assert_eq!(ops.answered(&request, BleStatus::STATUS_UNKNOWN_CONNECTION_ID, 9), Err(Failure { kind: FailureKind::NotConnected, native: 0x40 }), "not refused for good");
    assert_eq!(ops.answered(&ask(link(1)), BleStatus::NOT_ALLOWED, 9), Err(Failure { kind: FailureKind::NotConnected, native: 0x46 }));
    assert_eq!(ops.answered(&Op::RequestSecurity(link(2)), BleStatus::STATUS_UNKNOWN_CONNECTION_ID, 9).map_err(|f| f.kind), Err(FailureKind::Spent), "another link's refusal keeps its kind");
    assert_eq!(ops.answered(&Op::Advertise(Some(ADV)), BleStatus::COMMAND_DISALLOWED, 9).map_err(|f| f.kind), Err(FailureKind::ModeExclusion), "and so does one on no link");
    up(&mut ops, link(1), LeConnRole::Peripheral);
    assert_eq!(ops.answered(&request, BleStatus::STATUS_UNKNOWN_CONNECTION_ID, 9).map_err(|f| f.kind), Err(FailureKind::Spent), "made again, the link's refusal is the chip's");
    assert_eq!(ops.ended(), None, "a refusal ends nothing");
}

/// The chip's own order on a peripheral link (`ble interval now` three times running, 2026-11-13):
/// the second ask refused busy, the first answered, the held one taken, then the first's update.
#[test]
fn on_a_peripheral_link_the_centrals_answer_ends_an_ask_and_an_update_ends_none() {
    let mut ops = Ops::default();
    up(&mut ops, link(1), LeConnRole::Peripheral);
    assert_eq!(ops.answered(&ask(link(1)), OK, 9), Ok(OpId(0)));
    assert_eq!(ops.answered(&ask(link(1)), BleStatus::NOT_ALLOWED, 9).map_err(|f| f.kind), Err(FailureKind::Busy));
    ops.saw(&RadioEvent::ParamsAnswered { link: link(1), accepted: true });
    assert_eq!(ops.ended(), Some(done(0)));
    assert_eq!(ops.answered(&ask(link(1)), OK, 9), Ok(OpId(1)));
    let params = LinkParams { interval: Interval::from_u16(24), latency: 0, timeout: Timeout::from_u16(500) };
    ops.saw(&RadioEvent::Params { link: link(1), result: Ok(params) });
    assert_eq!((ops.ended(), ops.due()), (None, Some(9)), "the first ask's update leaves the second waiting");
    ops.saw(&RadioEvent::ParamsAnswered { link: link(1), accepted: true });
    assert_eq!((ops.ended(), ops.due()), (Some(done(1)), None));
}

#[test]
fn a_centrals_refusal_ends_only_the_oldest_ask_by_its_own_event() {
    let mut ops = Ops::default();
    up(&mut ops, link(1), LeConnRole::Peripheral);
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    ops.saw(&RadioEvent::ParamsAnswered { link: link(1), accepted: false });
    assert_eq!((ops.ended(), ops.due()), (None, Some(9)), "the refusal is the first's end; the second waits");
    ops.saw(&RadioEvent::ParamsAnswered { link: link(1), accepted: true });
    assert_eq!(ops.ended(), Some(done(1)));
}

/// The chip's timeout is the oldest ask's end, which the core ends itself, as it does a refusal.
#[test]
fn the_chips_timeout_takes_the_oldest_ask_and_leaves_the_next() {
    let mut ops = Ops::default();
    up(&mut ops, link(1), LeConnRole::Peripheral);
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    ops.saw(&RadioEvent::ParamsUnanswered { link: link(1) });
    assert_eq!((ops.ended(), ops.due()), (None, Some(9)), "the first taken without an end; the second waits");
    ops.saw(&RadioEvent::ParamsAnswered { link: link(1), accepted: true });
    assert_eq!((ops.ended(), ops.due()), (Some(done(1)), None));
}

#[test]
fn an_update_ends_the_ask_on_a_central_link_or_one_whose_role_went_with_it() {
    let params = LinkParams { interval: Interval::from_u16(24), latency: 0, timeout: Timeout::from_u16(500) };
    for (role, gone) in [(LeConnRole::Central, false), (LeConnRole::Peripheral, true)] {
        let mut ops = Ops::default();
        up(&mut ops, link(1), LeConnRole::Peripheral);
        if gone {
            ops.saw(&RadioEvent::ChipReset(ResetCause::Watchdog));
        } else {
            up(&mut ops, link(1), role);
        }
        ops.answered(&ask(link(1)), OK, 9).unwrap();
        ops.saw(&RadioEvent::Params { link: link(1), result: Ok(params) });
        assert_eq!((ops.ended(), ops.due()), (None, None), "{role:?} {gone}");
    }
}

#[test]
fn a_centrals_update_ends_only_its_oldest_ask() {
    let params = LinkParams { interval: Interval::from_u16(24), latency: 0, timeout: Timeout::from_u16(500) };
    let mut ops = Ops::default();
    up(&mut ops, link(1), LeConnRole::Central);
    ops.answered(&ask(link(1)), OK, 9).unwrap();
    ops.answered(&ask(link(1)), OK, 10).unwrap();
    ops.saw(&RadioEvent::Params { link: link(1), result: Ok(params) });
    assert_eq!((ops.ended(), ops.due()), (None, Some(10)), "the second ask waits");
    ops.saw(&RadioEvent::Params { link: link(1), result: Ok(params) });
    assert_eq!(ops.due(), None);
}

/// An encryption change or a pairing step that comes before a security request's answer has
/// ended it; one from before the command went out, or on another link, has not.
#[test]
fn a_security_requests_end_before_its_answer_ends_it() {
    let encrypted = |l| RadioEvent::Encryption { link: l, on: Ok(true) };
    let mut ops = Ops::default();
    ops.saw(&encrypted(link(1)));
    assert_eq!(ops.answered(&ask(link(1)), OK, 9), Ok(OpId(0)));
    assert_eq!(ops.answered(&Op::RequestSecurity(link(2)), OK, 9), Ok(OpId(1)));
    assert_eq!((ops.ended(), ops.due()), (None, Some(9)), "another kind, another link");
    assert_eq!(ops.answered(&Op::RequestSecurity(link(1)), OK, 9), Ok(OpId(2)));
    assert_eq!(ops.ended(), Some(done(2)));
    ops.sending();
    assert_eq!(ops.answered(&Op::RequestSecurity(link(1)), OK, 9), Ok(OpId(3)));
    assert_eq!(ops.ended(), None, "from before the command");
    ops.sending();
    for _ in 0..MAX_LINKS {
        ops.saw(&RadioEvent::Pairing(PairingEvent { link: link(3), step: PairingStep::TimedOut }));
    }
    ops.saw(&encrypted(link(4)));
    for (id, l) in [(4, 3), (5, 4)] {
        assert_eq!(ops.answered(&Op::RequestSecurity(link(l)), OK, 9), Ok(OpId(id)));
        assert_eq!(ops.ended(), Some(done(id)));
    }
}

#[test]
fn a_snapshot_gives_each_link_its_role() {
    for (role, kind) in [(LeConnRole::Peripheral, FailureKind::ModeExclusion), (LeConnRole::Central, FailureKind::Busy)] {
        let mut ops = Ops::default();
        up(&mut ops, link(1), if role == LeConnRole::Central { LeConnRole::Peripheral } else { LeConnRole::Central });
        let mut links = [None; MAX_LINKS];
        links[1] = Some(LinkStatus { link: link(1), role, peer: PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) }, encrypted: None });
        links[0] = Some(LinkStatus { link: link(2), role: LeConnRole::Central, ..links[1].unwrap() });
        ops.resynced(&links, false);
        assert_eq!(ops.answered(&ask(link(1)), BleStatus::COMMAND_DISALLOWED, 9).map_err(|f| f.kind), Err(kind), "{role:?}");
    }
}
