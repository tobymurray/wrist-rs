//! Two centrals linked at once, `Core::step` driven input by input.

use wrist_ble::policy::engine::{Core, Input};
use wrist_ble::Lost;
use wrist_ble::policy::goals::Goals;
use wrist_ble::policy::phone::{Phones, ASK_TO_PAIR_AFTER};
use wrist_ble::policy::status::{status, PhoneStatus};
use wrist_ble::policy::Holder;
use wrist_ble::{
    AddrKind, BdAddr, ConnHandle, DisconnectReason, Duration, Failure, FailureKind, Instant, LeConnRole, LinkParams, LinkStatus, Op, OpId, Outcome, PairingEvent, PairingStep,
    PeerAddr, RadioEvent, Reason, SixDigits, Snapshot,
};
use wrist_bluenrg2::shadow::menu::MENU;
use wrist_bluenrg2::{Scheduler, CAPABILITIES, INFO};

const PARAMS: LinkParams = LinkParams { interval: Duration::from_u16(24), latency: 0, timeout: Duration::from_u16(500) };

fn first() -> ConnHandle {
    ConnHandle::new(0x801)
}

fn second() -> ConnHandle {
    ConnHandle::new(0x802)
}

fn peer(n: u8) -> PeerAddr {
    PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([n, 9, 9, 9, 9, 0xC0]) }
}

/// Answers every operation as accepted at once, and advertising as done.
struct Harness {
    core: Core<'static>,
    now: Instant,
    ops: Vec<Op>,
    next_id: u16,
}

impl Harness {
    /// The chip up and discoverable.
    fn new() -> Self {
        let mut h = Self { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), next_id: 1 };
        h.step(Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
        let id = h.core.state.chip.starting().expect("a start in flight");
        h.step(Input::Started(id, Ok(INFO)));
        h
    }

    fn step(&mut self, input: Input) {
        let out = self.core.step(self.now, input);
        if let Some(op) = out.op {
            self.ops.push(op);
            let id = OpId(self.next_id);
            self.next_id += 1;
            self.step(Input::Submitted(Ok(id)));
            if matches!(op, Op::Advertise(_)) {
                self.step(Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
            }
        }
    }

    fn at(&mut self, ms: u64, input: Input) {
        self.now = Instant(ms);
        self.step(input);
    }

    fn radio(&mut self, ms: u64, e: RadioEvent) {
        self.at(ms, Input::Radio(e));
    }

    /// The core's timers run to `ms`.
    fn run_to(&mut self, ms: u64) {
        while let Some(next) = self.core.step(self.now, Input::Tick).next.filter(|n| n.0 <= ms && *n > self.now) {
            self.at(next.0, Input::Tick);
        }
        self.at(ms, Input::Tick);
    }

    fn up(&mut self, ms: u64, link: ConnHandle, n: u8) {
        self.radio(ms, RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer: peer(n), params: Some(PARAMS) });
    }

    fn encrypted(&mut self, ms: u64, link: ConnHandle) {
        self.radio(ms, RadioEvent::Encryption { link, on: Ok(true) });
    }

    fn down(&mut self, ms: u64, link: ConnHandle) {
        self.radio(ms, RadioEvent::LinkDown { link, reason: Reason::REMOTE_USER_TERMINATED_CONN });
    }

    fn phone(&self) -> PhoneStatus {
        status(&self.core.state, self.now).phone
    }

    fn line(&self) -> String {
        let mut s = String::new();
        status(&self.core.state, self.now).write_line(&mut s).unwrap();
        s
    }

    /// Both centrals linked and encrypted.
    fn both() -> Self {
        let mut h = Self::new();
        h.up(1_000, first(), 1);
        h.encrypted(1_200, first());
        h.up(2_000, second(), 2);
        h.encrypted(2_200, second());
        h
    }
}

fn advertises(ops: &[Op]) -> bool {
    ops.iter().any(|op| matches!(op, Op::Advertise(Some(_))))
}

#[test]
fn a_second_central_is_held_beside_the_first() {
    let h = Harness::both();
    assert_eq!(h.core.state.holder(first()), Some(Holder::Phone(peer(1))));
    assert_eq!(h.core.state.holder(second()), Some(Holder::Phone(peer(2))));
    assert_eq!(h.core.state.radio.peripheral, 2);
    assert!(h.line().starts_with("[ble] status phone=connected+connected peers="), "{}", h.line());
}

/// The chip holds two centrals and refuses advertising for a third: with one gone the other is
/// still linked, so nothing is advertised as if the watch were alone.
#[test]
fn the_first_central_leaving_keeps_the_second_and_advertises_nothing() {
    let mut h = Harness::both();
    h.ops.clear();
    h.down(10_000, first());
    h.run_to(20_000);
    assert_eq!(h.phone(), PhoneStatus::Connected);
    assert_eq!(h.core.state.holder(second()), Some(Holder::Phone(peer(2))));
    assert_eq!((h.core.state.holder(first()), h.core.state.radio.peripheral), (None, 1));
    assert!(!advertises(&h.ops), "{:?}", h.ops);
    assert!(h.line().starts_with("[ble] status phone=connected peers="), "{}", h.line());
}

#[test]
fn the_second_central_leaving_keeps_the_first() {
    let mut h = Harness::both();
    h.ops.clear();
    h.down(10_000, second());
    h.run_to(20_000);
    assert_eq!((h.phone(), h.core.state.holder(first())), (PhoneStatus::Connected, Some(Holder::Phone(peer(1)))));
    assert_eq!((h.core.state.holder(second()), h.core.state.radio.peripheral), (None, 1));
    assert!(!advertises(&h.ops), "{:?}", h.ops);
}

#[test]
fn the_watch_advertises_again_once_both_centrals_have_left() {
    for [one, other] in [[first(), second()], [second(), first()]] {
        let mut h = Harness::both();
        h.down(10_000, one);
        h.ops.clear();
        h.down(11_000, other);
        assert!(advertises(&h.ops), "{:?}", h.ops);
        assert_eq!(h.core.state.radio.peripheral, 0);
        assert!(matches!(h.phone(), PhoneStatus::Discoverable { .. }), "{:?}", h.phone());
    }
}

/// A slot freed is taken by the next central, beside the one that stayed.
#[test]
fn a_freed_slot_is_the_next_centrals() {
    let mut h = Harness::both();
    h.down(10_000, first());
    let third = ConnHandle::new(0x803);
    h.up(11_000, third, 3);
    assert_eq!(h.core.state.holder(third), Some(Holder::Phone(peer(3))));
    assert_eq!(h.core.state.holder(second()), Some(Holder::Phone(peer(2))));
    assert!(h.line().starts_with("[ble] status phone=securing+connected peers="), "{}", h.line());
}

/// The second central's pairing is the wearer's to answer, and the answer goes to its link.
#[test]
fn the_second_centrals_comparison_is_asked_and_answered_on_its_link() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.encrypted(1_200, first());
    h.up(2_000, second(), 2);
    let value = SixDigits::from_low_digits(123_456);
    h.radio(2_100, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Numeric(value) }));
    assert!(matches!(h.phone(), PhoneStatus::Pairing { ask: Some(_), .. }), "{:?}", h.phone());
    h.ops.clear();
    h.at(3_000, Input::Answer(value, true));
    assert!(h.ops.contains(&Op::ConfirmNumeric(second(), true)), "{:?}", h.ops);
    h.radio(3_100, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Complete }));
    h.encrypted(3_200, second());
    assert!(h.line().starts_with("[ble] status phone=connected+connected peers="), "{}", h.line());
}

/// Each central is asked for the watch's interval on its own link, one ask on the air at a time.
#[test]
fn each_central_is_asked_for_the_wanted_interval() {
    let mut h = Harness::both();
    let asked = |h: &Harness, link| h.ops.iter().find_map(|op| matches!(op, Op::UpdateParams(l, _) if *l == link).then_some(*op));
    h.run_to(10_000);
    let (Some(Op::UpdateParams(_, want)), None) = (asked(&h, first()), asked(&h, second())) else { panic!("{:?}", h.ops) };
    h.radio(10_100, RadioEvent::ParamsAnswered { link: first(), accepted: true });
    let granted = LinkParams { interval: Duration::from_u16(want.interval_min().as_u16()), latency: want.latency(), timeout: Duration::from_u16(want.timeout().as_u16()) };
    h.radio(10_200, RadioEvent::Params { link: first(), result: Ok(granted) });
    h.run_to(20_000);
    assert_eq!(asked(&h, second()), Some(Op::UpdateParams(second(), want)), "{:?}", h.ops);
    assert_eq!(h.ops.iter().filter(|op| matches!(op, Op::UpdateParams(..))).count(), 2, "{:?}", h.ops);
}

/// One central's failure to pair is its own: the other stays connected.
#[test]
fn one_centrals_failed_pairing_leaves_the_other_connected() {
    let mut h = Harness::both();
    h.radio(5_000, RadioEvent::Encryption { link: second(), on: Ok(false) });
    assert!(h.line().starts_with("[ble] status phone=connected+"), "{}", h.line());
    assert!(!h.line().starts_with("[ble] status phone=connected+connected"), "{}", h.line());
    assert_eq!(h.phone(), PhoneStatus::Connected);
}

/// Events lost with two centrals linked: the resync holds both, and drops the one that went.
#[test]
fn a_resync_holds_each_central_the_chip_does() {
    let link = |link, n, encrypted| Some(LinkStatus { link, role: LeConnRole::Peripheral, peer: peer(n), encrypted: Some(encrypted) });
    let snapshot = |links: [Option<LinkStatus>; 2]| {
        let mut all = [None; wrist_ble::MAX_LINKS];
        all[..2].copy_from_slice(&links);
        Input::Snapshot(Ok(Snapshot { at: Instant(0), links: all, advertising: false, scanning: false, initiating: false, anchor: None }))
    };
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.radio(2_000, RadioEvent::EventsLost(Lost::Chip));
    h.at(2_000, snapshot([link(first(), 1, true), link(second(), 2, false)]));
    assert_eq!(h.core.state.holder(second()), Some(Holder::Phone(peer(2))));
    assert_eq!(h.core.state.radio.peripheral, 2);
    assert!(h.line().starts_with("[ble] status phone=connected+securing peers="), "{}", h.line());
    h.ops.clear();
    h.radio(3_000, RadioEvent::EventsLost(Lost::Chip));
    h.at(3_000, snapshot([link(second(), 2, true), None]));
    assert_eq!((h.core.state.holder(first()), h.core.state.holder(second())), (None, Some(Holder::Phone(peer(2)))));
    assert_eq!(h.core.state.radio.peripheral, 1);
    assert!(!advertises(&h.ops), "{:?}", h.ops);
    assert_eq!(h.phone(), PhoneStatus::Connected);
}

/// The chip holds two centrals: a third link has no slot, and takes neither of theirs.
#[test]
fn a_third_central_takes_no_slot() {
    let mut h = Harness::both();
    let third = ConnHandle::new(0x803);
    h.up(3_000, third, 3);
    assert_eq!(h.core.state.holder(third), None);
    assert_eq!(h.core.state.radio.peripheral, 2);
    h.down(4_000, third);
    assert_eq!(h.core.state.radio.peripheral, 2);
    assert!(h.line().starts_with("[ble] status phone=connected+connected peers="), "{}", h.line());
}

/// What an event says of a link it has just ended is still said of a phone's, until the next.
#[test]
fn a_link_is_its_slots_through_the_event_that_ends_it() {
    let mut h = Harness::both();
    let slot = h.core.phone_slot(second()).expect("held");
    assert_ne!(h.core.phone_slot(first()), Some(slot));
    h.down(10_000, second());
    assert_eq!(h.core.phone_slot(second()), Some(slot));
    h.radio(10_001, RadioEvent::Unknown { raw_code: 0 });
    assert_eq!(h.core.phone_slot(second()), None);
    assert!(h.core.phone_slot(first()).is_some());
}

/// The radio switched off holds no central's link.
#[test]
fn the_radio_off_holds_no_central() {
    let mut h = Harness::both();
    h.at(5_000, Input::Goals(Goals::OFF));
    assert_eq!(h.core.state.phones, Phones::OFF);
}

/// The one status the glass has room for is the link the wearer has more to do about: a pairing
/// under way before a link only just up.
#[test]
fn a_pairing_under_way_is_shown_before_a_link_just_up() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.radio(1_100, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::PasskeyWanted }));
    h.up(1_200, second(), 2);
    assert!(matches!(h.phone(), PhoneStatus::Pairing { ask: None, .. }), "{:?}", h.phone());
}

/// And a link left unsecured before one only just up.
#[test]
fn a_link_left_unsecured_is_shown_before_a_link_just_up() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.radio(1_100, RadioEvent::Encryption { link: first(), on: Ok(false) });
    let later = 2_000 + u64::from(ASK_TO_PAIR_AFTER.0);
    h.run_to(later);
    h.up(later + 100, second(), 2);
    assert!(matches!(h.phone(), PhoneStatus::Unsecured { .. }), "{:?}", h.phone());
}

/// The console's ask for an interval is of its own link: the other central's is still asked for
/// the menu's.
#[test]
fn the_consoles_interval_is_wanted_of_its_link_alone() {
    let mut h = Harness::both();
    let menu = h.core.phone_want(second()).expect("the menu's");
    let now = wrist_bluenrg2::shadow::menu::interval_now_ask(8, 8).expect("an ask");
    assert_ne!(now, menu);
    h.at(3_000, Input::IntervalNow(now));
    assert_eq!(h.core.phone_want(first()), Some(now));
    assert_eq!(h.core.phone_want(second()), Some(menu));
}

/// Both centrals pairing at once: the driver's refusal of one pairing, for want of room for its
/// bond, is that link's, not the other's.
#[test]
fn a_refusal_is_the_pairing_of_the_link_it_names() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.up(2_000, second(), 2);
    let (a, b) = (SixDigits::from_low_digits(111_111), SixDigits::from_low_digits(222_222));
    h.radio(2_100, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Numeric(a) }));
    h.radio(2_200, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Numeric(b) }));
    h.ops.clear();
    h.at(2_300, Input::RefusePairing(second()));
    assert_eq!(h.ops, [Op::ConfirmNumeric(second(), false)]);
    assert_eq!(h.core.state.phones.ask(), Some(wrist_ble::policy::phone::Ask::Compare(a)));
}

/// The later phone's status shows when it tells the wearer more than the earlier one's.
#[test]
fn the_status_shown_is_the_more_telling_links() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.up(2_000, second(), 2);
    assert_eq!(h.phone(), PhoneStatus::Securing);
    h.radio(2_100, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::PasskeyWanted }));
    assert!(matches!(h.phone(), PhoneStatus::Pairing { ask: None, .. }), "{:?}", h.phone());
    h.radio(2_200, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Complete }));
    h.encrypted(2_300, second());
    assert_eq!(h.phone(), PhoneStatus::Connected);
}

/// A phone left unencrypted shows before one that has only just linked, though that took the first slot.
#[test]
fn a_phone_left_unencrypted_shows_before_one_just_linked() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.up(2_000, second(), 2);
    h.down(2_500, first());
    let late = 2_000 + u64::from(ASK_TO_PAIR_AFTER.0);
    h.up(late - 100, ConnHandle::new(0x803), 3);
    h.run_to(late + 100);
    assert!(matches!(h.phone(), PhoneStatus::Unsecured { .. }), "{:?}", h.phone());
}

/// A link the chip reports up twice is still one phone's.
#[test]
fn a_link_reported_up_twice_holds_one_slot() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.up(1_100, first(), 1);
    assert_eq!(h.core.state.phones.links().count(), 1);
}

/// Two comparisons asked at once: the page shows the one an answer from it goes to first.
#[test]
fn the_question_shown_is_the_one_asked_first() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.up(2_000, second(), 2);
    let (a, b) = (SixDigits::from_low_digits(111_111), SixDigits::from_low_digits(222_222));
    h.radio(2_100, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Numeric(a) }));
    h.radio(2_200, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Numeric(b) }));
    assert_eq!(h.phone().ask(), h.core.state.phones.ask());
}

/// The chip's bond-lost event names no link: it is the one the watch's security request went to,
/// though another came up after it.
#[test]
fn a_lost_bond_is_the_link_asked_to_pair() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.run_to(1_000 + u64::from(ASK_TO_PAIR_AFTER.0) + 1_000);
    assert!(h.ops.contains(&Op::RequestSecurity(first())), "{:?}", h.ops);
    let later = h.now.0 + 1_000;
    h.up(later, second(), 2);
    h.encrypted(later + 100, second());
    h.ops.clear();
    h.radio(later + 200, RadioEvent::BondLost);
    assert_eq!(h.ops.first(), Some(&Op::AllowRebond(first())), "{:?}", h.ops);
}

/// A link using its kept keys again awaits its encryption, not a rebond: the event is
/// about the link the watch's security request went to, though the other came up after it.
#[test]
fn a_lost_bond_is_not_the_link_using_its_kept_keys() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.run_to(1_000 + u64::from(ASK_TO_PAIR_AFTER.0) + 1_000);
    assert!(h.ops.contains(&Op::RequestSecurity(first())), "{:?}", h.ops);
    let later = h.now.0 + 1_000;
    h.up(later, second(), 2);
    h.radio(later + 100, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Complete }));
    h.ops.clear();
    h.radio(later + 200, RadioEvent::BondLost);
    assert_eq!(h.ops.first(), Some(&Op::AllowRebond(first())), "{:?}", h.ops);
    // Asked to pair in its turn, the newer link is the one a later event is about.
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.up(2_000, second(), 2);
    h.run_to(2_000 + u64::from(ASK_TO_PAIR_AFTER.0) + 1_000);
    assert!(h.ops.contains(&Op::RequestSecurity(first())) && h.ops.contains(&Op::RequestSecurity(second())), "{:?}", h.ops);
    h.ops.clear();
    h.radio(h.now.0 + 100, RadioEvent::BondLost);
    assert_eq!(h.ops.first(), Some(&Op::AllowRebond(second())), "{:?}", h.ops);
}

/// A strap that lost its key draws the event too (HARDWARE.md).
#[test]
fn a_straps_lost_bond_is_not_the_phones() {
    let mut h = Harness::new();
    h.radio(1_000, RadioEvent::LinkUp { link: first(), role: LeConnRole::Central, peer: peer(1), params: Some(PARAMS) });
    h.up(2_000, second(), 2);
    h.ops.clear();
    h.radio(2_100, RadioEvent::BondLost);
    h.radio(2_200, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Failed(None) }));
    let out = h.core.step(Instant(2_300), Input::Radio(RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Failed(None) })));
    assert_eq!(out.tell, [None, None]);
    assert!(!h.ops.iter().any(|op| matches!(op, Op::AllowRebond(_))), "{:?}", h.ops);
}

/// With no strap linked the event is a phone's, its request out or not.
#[test]
fn a_lost_bond_with_no_strap_linked_is_the_newest_phones() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.up(2_000, second(), 2);
    h.ops.clear();
    h.radio(2_100, RadioEvent::BondLost);
    assert_eq!(h.ops.first(), Some(&Op::AllowRebond(second())), "{:?}", h.ops);
}

#[test]
fn a_lost_bond_after_a_resync_is_the_link_asked_to_pair() {
    for found in [Some(false), None] {
        let mut h = Harness::new();
        h.radio(500, RadioEvent::LinkUp { link: second(), role: LeConnRole::Central, peer: peer(2), params: Some(PARAMS) });
        h.up(1_000, first(), 1);
        h.run_to(1_000 + u64::from(ASK_TO_PAIR_AFTER.0));
        assert!(h.ops.contains(&Op::RequestSecurity(first())), "{:?}", h.ops);
        let status = LinkStatus { link: first(), role: LeConnRole::Peripheral, peer: peer(1), encrypted: found };
        let mut links = [None; wrist_ble::MAX_LINKS];
        links[0] = Some(status);
        links[1] = Some(LinkStatus { link: second(), role: LeConnRole::Central, peer: peer(2), encrypted: Some(false) });
        h.radio(7_000, RadioEvent::EventsLost(Lost::Chip));
        h.at(7_000, Input::Snapshot(Ok(Snapshot { at: Instant(0), links, advertising: false, scanning: false, initiating: false, anchor: None })));
        h.ops.clear();
        h.radio(8_000, RadioEvent::BondLost);
        assert_eq!(h.ops.first(), Some(&Op::AllowRebond(first())), "{found:?}: {:?}", h.ops);
        h.radio(9_000, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Complete }));
        h.ops.clear();
        h.radio(9_100, RadioEvent::BondLost);
        assert!(!h.ops.contains(&Op::AllowRebond(first())), "answered, {found:?}: {:?}", h.ops);
    }
}

/// The chip breaks off one phone's link: it alone is hung up, its unanswered ask not waited for,
/// again after a refusal, and a link that later takes its handle is left alone.
#[test]
fn a_phone_whose_link_breaks_is_hung_up() {
    let mut h = Harness::both();
    h.radio(3_000, RadioEvent::ParamsAnswered { link: first(), accepted: true });
    assert!(h.core.pending().is_some_and(|p| matches!(p.op, Op::UpdateParams(l, _) if l == second())), "{:?}", h.ops);
    let hung_up = |h: &Harness, link| h.ops.iter().filter(|&&op| op == Op::Disconnect(link, DisconnectReason::RemoteUserTerminatedConn)).count();
    assert_eq!(hung_up(&h, second()), 0);
    let out = h.core.step(h.now, Input::Radio(RadioEvent::LinkBroken { link: second() }));
    assert_eq!(out.op, Some(Op::Disconnect(second(), DisconnectReason::RemoteUserTerminatedConn)));
    h.step(Input::Submitted(Err(Failure { kind: FailureKind::Busy, native: 0 })));
    assert_eq!(hung_up(&h, second()), 0, "after the backoff");
    h.run_to(5_000);
    assert_eq!(hung_up(&h, second()), 1);
    // Reported again with the hang-up on its way.
    h.radio(5_010, RadioEvent::LinkBroken { link: second() });
    assert_eq!(hung_up(&h, second()), 1);
    h.down(5_100, second());
    h.up(6_000, second(), 2);
    h.encrypted(6_200, second());
    h.run_to(120_000);
    assert_eq!((hung_up(&h, first()), hung_up(&h, second())), (0, 1));
    assert_eq!(h.core.state.phones.links().count(), 2);
}

fn hang_up() -> Op {
    Op::Disconnect(first(), DisconnectReason::RemoteUserTerminatedConn)
}

/// The break comes ahead of the chip's answer to an ask of the link: the hang-up follows the answer.
#[test]
fn an_ask_answered_after_its_link_broke_is_not_waited_for() {
    let mut h = Harness::new();
    h.up(1_000, first(), 1);
    h.now = Instant(1_200);
    let asked = h.core.step(h.now, Input::Radio(RadioEvent::Encryption { link: first(), on: Ok(true) })).op;
    assert!(matches!(asked, Some(Op::UpdateParams(l, _)) if l == first()), "{asked:?}");
    assert_eq!(h.core.step(h.now, Input::Radio(RadioEvent::LinkBroken { link: first() })).op, None);
    assert_eq!(h.core.step(h.now, Input::Submitted(Ok(OpId(100)))).op, Some(hang_up()));
}

/// An ask while the refused hang-up backs off would hold it back until the ask's own deadline.
#[test]
fn a_broken_link_is_asked_nothing_but_its_hang_up() {
    for encrypts in [true, false] {
        let mut h = Harness::new();
        h.up(1_000, first(), 1);
        h.run_to(1_000 + u64::from(ASK_TO_PAIR_AFTER.0) - 10);
        assert_eq!(h.core.step(h.now, Input::Radio(RadioEvent::LinkBroken { link: first() })).op, Some(hang_up()));
        h.ops.clear();
        h.step(Input::Submitted(Err(Failure { kind: FailureKind::Busy, native: 0 })));
        if encrypts {
            h.encrypted(h.now.0, first());
        }
        h.run_to(h.now.0 + 5_000);
        assert_eq!(h.ops, [hang_up()], "encrypts: {encrypts}");
    }
}

/// The chip refuses the hang-up for want of the link, whose end no event reported: it has gone.
#[test]
fn a_broken_link_the_chip_no_longer_has_is_let_go() {
    let mut h = Harness::both();
    for link in [first(), second()] {
        h.radio(3_000, RadioEvent::ParamsAnswered { link, accepted: true });
    }
    let mut op = h.core.step(h.now, Input::Radio(RadioEvent::LinkBroken { link: first() })).op;
    let mut asked = 0;
    while op == Some(hang_up()) && asked < 100 {
        asked += 1;
        op = h.core.step(h.now, Input::Submitted(Err(Failure { kind: FailureKind::NotConnected, native: 0 }))).op;
    }
    assert_eq!(asked, 1);
    assert_eq!((h.core.state.holder(first()), h.core.state.radio.peripheral), (None, 1));
    assert_eq!(h.core.state.holder(second()), Some(Holder::Phone(peer(2))));
}
