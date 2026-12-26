//! The core as the central: a chosen strap's link opened, set up and kept, each step scripted.

use wrist_ble::{
    AddrKind, Admits, AdvParams, AttRef, BdAddr, BluetoothUuid, Cccd, CharRef, ConnHandle, ConnParams, DiscoverWhat, Duration, Failure, FailureKind, Instant, LeConnRole,
    LinkParams, LinkStatus, Micros, Op, ParamRange, OpId, OpKind, Outcome, PairingEvent, PairingStep, PeerAddr, RadioEvent, SchedKind, ServiceRef, Snapshot,
    ScanParams, MAX_LINKS,
};
use wrist_ble::Lost;
use wrist_ble::policy::engine::{Core, Input, CENTRAL_RECORD, CONNECT_BUDGET, CONNECT_REFILL, REFUSALS, TO_ALL, TO_ONE};
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, ScanGoal, Want};
use wrist_ble::policy::plan::Verdict;
use wrist_ble::policy::peripheral::{attempt_window, Phase, Stage, StopReason, Then, GIVE_UP};
use wrist_ble::policy::phone::{PhoneLink, MAX_PHONES, SETTLE};
use wrist_ble::policy::profile::{Profile, SecurityNeed, Silence, CONCEPT2, HEART_RATE};
use bluenrg2::BleStatus;
use wrist_bluenrg2::ops::refused;
use wrist_bluenrg2::shadow::menu::{interval_now_ask, MENU};
use wrist_bluenrg2::{Scheduler, CAPABILITIES, INFO};

static HR_ENCRYPTED: Profile = Profile { security: SecurityNeed::Encrypted, ..HEART_RATE };

fn strap() -> PeerAddr {
    PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 0x51, 0x52, 0x53, 0x54, 0x55]) }
}

fn link() -> ConnHandle {
    ConnHandle::new(0x0802)
}

fn phone_link() -> ConnHandle {
    ConnHandle::new(0x0801)
}

const SERVICE: ServiceRef = ServiceRef { start: AttRef(0x10), end: AttRef(0x1F) };
const MEASUREMENT: CharRef = CharRef { value: AttRef(0x12), cccd: Some(AttRef(0x13)) };

fn connecting() -> ConnParams {
    MENU.connecting[0].params
}

fn live() -> ConnParams {
    MENU.live[0].params
}

fn failure(kind: FailureKind) -> Failure {
    Failure { kind, native: 0 }
}

/// The core with scripted answers: every operation is taken unless one is set to be refused,
/// advertising and answers end at once, and the rest wait for the test to end them.
struct Bench {
    core: Core<'static>,
    now: Instant,
    ops: Vec<(u64, Op)>,
    /// Taken, not yet ended.
    open: Vec<(OpId, Op)>,
    ids: u16,
    refuse: Option<Failure>,
    next: Option<Instant>,
}

impl Bench {
    fn new(power: Power, profile: &'static Profile) -> Self {
        let mut b = Self { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), open: Vec::new(), ids: 1, refuse: None, next: None };
        b.feed(Input::Goals(Goals { radio_on: true, power, phone: PhoneGoal { link: power, ..Goals::OFF.phone }, ..Goals::OFF }));
        b.feed(Input::Started(b.core.state.chip.starting().expect("a start in flight"), Ok(INFO)));
        b.want(profile);
        b
    }

    fn want(&mut self, profile: &'static Profile) {
        let g = Goals { peripherals: [Some(Want { profile, peer: strap(), priority: 0 }), None, None], ..*self.core.goals() };
        self.feed(Input::Goals(g));
    }

    fn feed(&mut self, input: Input) {
        let out = self.core.step(self.now, input);
        self.next = out.next;
        let Some(op) = out.op else { return };
        self.ops.push((self.now.0, op));
        if let Some(f) = self.refuse.take() {
            self.feed(Input::Submitted(Err(f)));
            return;
        }
        let id = OpId(self.ids);
        self.ids += 1;
        self.open.push((id, op));
        self.feed(Input::Submitted(Ok(id)));
        if matches!(op, Op::Advertise(_) | Op::CancelConnect | Op::AnswerParamRequest(..) | Op::Scan(_) | Op::Bonds(_)) {
            self.end(|o| *o == op, Ok(Outcome::Done));
        }
    }

    /// The open operation `pick` names ends with `r`.
    fn end(&mut self, pick: impl Fn(&Op) -> bool, r: Result<Outcome, Failure>) {
        let i = self.open.iter().position(|(_, op)| pick(op)).unwrap_or_else(|| panic!("no such operation open: {:?}", self.open));
        let (id, _) = self.open.remove(i);
        self.feed(Input::Radio(RadioEvent::Done(id, r)));
    }

    fn event(&mut self, e: RadioEvent) {
        if let RadioEvent::LinkUp { .. } = e {
            self.open.retain(|(_, op)| op.kind() != OpKind::Connect);
        }
        self.feed(Input::Radio(e));
    }

    /// Every step the core asks for until `ms`, then a step at `ms`.
    fn run_to(&mut self, ms: u64) {
        while let Some(n) = self.next.filter(|n| n.0 <= ms) {
            assert!(n >= self.now, "the core asks to wake in the past: {n:?} at {:?}", self.now);
            self.now = n;
            self.feed(Input::Tick);
            assert!(self.next != Some(n), "the core asks to wake at {n:?} again");
        }
        self.now = Instant(self.now.0.max(ms));
        self.feed(Input::Tick);
    }

    fn last(&self) -> Option<Op> {
        self.ops.last().map(|&(_, op)| op)
    }

    fn count(&self, pick: impl Fn(&Op) -> bool) -> usize {
        self.ops.iter().filter(|(_, op)| pick(op)).count()
    }

    fn when(&self, pick: impl Fn(&Op) -> bool) -> Vec<u64> {
        self.ops.iter().filter(|(_, op)| pick(op)).map(|&(at, _)| at).collect()
    }

    fn stage(&self) -> Stage {
        self.core.state.peers[0].expect("a strap is wanted").machine.stage
    }

    fn connected(&mut self) {
        let params = LinkParams { interval: connecting().interval_max(), latency: 0, timeout: connecting().timeout() };
        self.event(RadioEvent::LinkUp { link: link(), role: LeConnRole::Central, peer: strap(), params: Some(params) });
    }

    /// The strap linked, its service and characteristic found, subscribed: live.
    fn live(power: Power) -> Self {
        Self::live_as(power, &HEART_RATE)
    }

    fn live_as(power: Power, profile: &'static Profile) -> Self {
        let mut b = Self::linked(power, profile);
        b.subscribed();
        assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
        b
    }

    /// The link up, its service and characteristic found, subscribed.
    fn subscribed(&mut self) {
        self.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Service(Some(SERVICE))));
        self.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Characteristic(Some(MEASUREMENT))));
        self.end(|op| matches!(op, Op::Subscribe(..)), Ok(Outcome::Done));
    }

    /// Steps until an attempt to connect is open, then links and subscribes.
    fn found(&mut self) {
        let start = self.now.0;
        while !(matches!(self.stage(), Stage::Seeking { .. }) && self.open.iter().any(|(_, op)| matches!(op, Op::Connect(..)))) {
            assert!(self.now.0 < start + 2 * 60_000, "no attempt to connect: {:?}", self.stage());
            self.run_to(self.now.0 + 500);
        }
        self.connected();
        self.subscribed();
        assert!(matches!(self.stage(), Stage::Live { .. }), "{:?}", self.stage());
    }

    fn lose(&mut self) {
        self.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::CONN_TIMEOUT });
    }

    /// One notification of the strap's measurement, `bpm` in it.
    fn reading(&mut self, bpm: u8) {
        let data = wrist_ble::Payload::new(&[0x06, bpm]).expect("fits");
        self.event(RadioEvent::Notification { link: link(), att: MEASUREMENT.value, data });
    }

    fn linked(power: Power, profile: &'static Profile) -> Self {
        let mut b = Self::new(power, profile);
        assert!(matches!(b.last(), Some(Op::Connect(p, c)) if p == strap() && c == connecting()), "{:?}", b.ops);
        b.connected();
        b
    }

    fn snapshot(&mut self, links: &[LinkStatus], initiating: bool) {
        let mut all = [None; MAX_LINKS];
        for (slot, l) in all.iter_mut().zip(links) {
            *slot = Some(*l);
        }
        self.resync(Snapshot { at: self.now, links: all, advertising: self.core.state.radio.advertising.is_some(), scanning: false, initiating, anchor: None });
    }

    fn resync(&mut self, s: Snapshot) {
        self.feed(Input::Snapshot(Ok(s)));
    }
}

// --- Setting the link up ---

#[test]
fn a_strap_is_set_up_one_procedure_at_a_time_then_retimed() {
    let mut b = Bench::linked(Power::Battery, &HEART_RATE);
    let service = |op: &Op| matches!(op, Op::Discover(l, DiscoverWhat::Service(u)) if *l == link() && *u == BluetoothUuid::from_u16(0x180D));
    assert!(b.last().is_some_and(|op| service(&op)), "{:?}", b.ops);
    b.run_to(500);
    assert_eq!(b.count(|op| matches!(op, Op::Discover(..))), 1, "one ATT procedure at a time: {:?}", b.ops);
    b.end(service, Ok(Outcome::Service(Some(SERVICE))));
    assert_eq!(b.last(), Some(Op::Discover(link(), DiscoverWhat::Characteristic(SERVICE, BluetoothUuid::from_u16(0x2A37)))));
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Characteristic(Some(MEASUREMENT))));
    assert_eq!(b.last(), Some(Op::Subscribe(link(), MEASUREMENT, Cccd::Notify)));
    assert!(matches!(b.stage(), Stage::Linked { phase: Phase::Subscribing, .. }), "{:?}", b.stage());
    b.end(|op| matches!(op, Op::Subscribe(..)), Ok(Outcome::Done));
    assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
    assert_eq!(b.last(), Some(Op::UpdateParams(link(), live())));
    let c = *b.core.state.centrals.link(link()).expect("the strap's link");
    assert_eq!(c.params, live());
    assert_eq!(b.core.state.radio.central[usize::from(c.slot)].map(|s| s.interval), Some(live().interval_max()));
}

/// A chip that finds the characteristic in one procedure and its descriptor in another: the
/// descriptor is asked for next, and one not found is missing.
#[test]
fn a_characteristic_found_without_its_cccd_has_it_looked_for() {
    let mut b = Bench::linked(Power::Battery, &HEART_RATE);
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Service(Some(SERVICE))));
    let bare = CharRef { cccd: None, ..MEASUREMENT };
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Characteristic(Some(bare))));
    assert_eq!(b.last(), Some(Op::Discover(link(), DiscoverWhat::Cccd(SERVICE, bare))));
    assert!(matches!(b.stage(), Stage::Linked { phase: Phase::Discovering, .. }), "{:?}", b.stage());
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Characteristic(Some(MEASUREMENT))));
    assert_eq!(b.last(), Some(Op::Subscribe(link(), MEASUREMENT, Cccd::Notify)));

    let mut b = Bench::linked(Power::Battery, &HEART_RATE);
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Service(Some(SERVICE))));
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Characteristic(Some(bare))));
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Characteristic(None)));
    assert_eq!(b.stage(), Stage::Dropping { link: link(), then: Then::Rediscover });
    assert_eq!(b.last(), Some(Op::Disconnect(link(), wrist_ble::DisconnectReason::RemoteUserTerminatedConn)));
}

#[test]
fn a_service_not_found_is_missing() {
    let mut b = Bench::linked(Power::Battery, &HEART_RATE);
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Service(None)));
    assert_eq!(b.stage(), Stage::Dropping { link: link(), then: Then::Rediscover });
}

#[test]
fn a_refused_subscription_rediscovers_and_one_timed_out_reconnects() {
    for (kind, then) in [(FailureKind::PeerRejected, Then::Rediscover), (FailureKind::Timeout, Then::Reconnect)] {
        let mut b = Bench::linked(Power::Battery, &HEART_RATE);
        b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Service(Some(SERVICE))));
        b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Characteristic(Some(MEASUREMENT))));
        b.end(|op| matches!(op, Op::Subscribe(..)), Err(failure(kind)));
        assert_eq!(b.stage(), Stage::Dropping { link: link(), then }, "{kind:?}");
    }
}

#[test]
fn a_failed_discovery_reconnects() {
    let mut b = Bench::linked(Power::Battery, &HEART_RATE);
    b.end(|op| matches!(op, Op::Discover(..)), Err(failure(FailureKind::PeerRejected)));
    assert_eq!(b.stage(), Stage::Dropping { link: link(), then: Then::Reconnect });
}

#[test]
fn a_discovery_the_chip_refuses_busy_is_asked_again_and_one_refused_otherwise_fails() {
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    b.refuse = Some(failure(FailureKind::Busy));
    b.connected();
    assert!(matches!(b.stage(), Stage::Linked { phase: Phase::Discovering, .. }), "{:?}", b.stage());
    b.run_to(3_000);
    assert_eq!(b.count(|op| matches!(op, Op::Discover(..))), 2, "{:?}", b.ops);

    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    b.refuse = Some(failure(FailureKind::PeerRejected));
    b.connected();
    assert_eq!(b.stage(), Stage::Dropping { link: link(), then: Then::Reconnect });
}

/// A procedure refused for want of buffers is asked again after the backoff, the link kept.
#[test]
fn a_procedure_refused_for_want_of_buffers_is_asked_again() {
    let full = Failure { kind: FailureKind::NoResources, native: 0x64 };
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    b.refuse = Some(full);
    b.connected();
    assert!(matches!(b.stage(), Stage::Linked { phase: Phase::Discovering, .. }), "{:?}", b.stage());
    b.run_to(3_000);
    assert_eq!(b.count(|op| matches!(op, Op::Discover(..))), 2, "{:?}", b.ops);
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Service(Some(SERVICE))));
    // The subscription, asked as the characteristic is found, refused the same way.
    b.refuse = Some(full);
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Characteristic(Some(MEASUREMENT))));
    assert_eq!(b.count(|op| matches!(op, Op::Subscribe(..))), 1, "{:?}", b.ops);
    assert!(matches!(b.stage(), Stage::Linked { phase: Phase::Subscribing, .. }), "not missing: {:?}", b.stage());
    b.run_to(b.now.0 + 3_000);
    assert_eq!(b.count(|op| matches!(op, Op::Subscribe(..))), 2, "{:?}", b.ops);
    b.end(|op| matches!(op, Op::Subscribe(..)), Ok(Outcome::Done));
    assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
    assert_eq!(b.count(|op| matches!(op, Op::Disconnect(..))), 0, "{:?}", b.ops);
    assert_eq!(b.core.counters.busy_spent, 0);
}

// --- Security ---

#[test]
fn an_encrypted_profile_is_secured_once_before_discovery() {
    let mut b = Bench::linked(Power::Battery, &HR_ENCRYPTED);
    assert_eq!(b.last(), Some(Op::RequestSecurity(link())));
    b.run_to(2_000);
    assert_eq!(b.count(|op| matches!(op, Op::RequestSecurity(_))), 1, "{:?}", b.ops);
    b.event(RadioEvent::Pairing(PairingEvent { link: link(), step: PairingStep::Complete }));
    assert!(matches!(b.stage(), Stage::Linked { phase: Phase::Securing, .. }), "{:?}", b.stage());
    b.event(RadioEvent::Encryption { link: link(), on: Ok(true) });
    assert!(matches!(b.last(), Some(Op::Discover(_, DiscoverWhat::Service(_)))), "{:?}", b.ops);
    assert_eq!(b.core.state.phones.first().map(|l| l.link), None, "the strap's encryption is not the phone's");
}

#[test]
fn a_strap_pairing_that_fails_stops_it() {
    let failed = [
        RadioEvent::Pairing(PairingEvent { link: link(), step: PairingStep::Failed(None) }),
        RadioEvent::Pairing(PairingEvent { link: link(), step: PairingStep::TimedOut }),
        RadioEvent::Encryption { link: link(), on: Ok(false) },
    ];
    for e in failed {
        let mut b = Bench::linked(Power::Battery, &HR_ENCRYPTED);
        b.event(e);
        assert_eq!(b.stage(), Stage::Dropping { link: link(), then: Then::Stop(StopReason::PairingFailed) }, "{e:?}");
    }
}

#[test]
fn a_security_request_refused_for_good_fails_the_pairing_and_one_refused_busy_is_asked_again() {
    let mut b = Bench::new(Power::Battery, &HR_ENCRYPTED);
    b.refuse = Some(failure(FailureKind::Spent));
    b.connected();
    assert_eq!(b.stage(), Stage::Dropping { link: link(), then: Then::Stop(StopReason::PairingFailed) });

    let mut b = Bench::new(Power::Battery, &HR_ENCRYPTED);
    b.refuse = Some(failure(FailureKind::Busy));
    b.connected();
    assert!(matches!(b.stage(), Stage::Linked { phase: Phase::Securing, .. }), "{:?}", b.stage());
    b.run_to(3_000);
    assert_eq!(b.count(|op| matches!(op, Op::RequestSecurity(_))), 2, "{:?}", b.ops);
}

// --- Connecting ---

#[test]
fn an_attempt_past_its_window_is_cancelled_and_its_end_is_no_failure() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    let window = attempt_window(Power::Cable).0;
    b.run_to(u64::from(window));
    assert_eq!(b.last(), Some(Op::CancelConnect));
    assert!(matches!(b.stage(), Stage::Backoff { .. }), "{:?}", b.stage());
    assert_eq!(b.core.state.radio.initiating, None);
    let before = (b.stage(), b.core.state.peers[0].map(|p| p.machine.attempts), b.core.counters.failed);
    b.end(|op| matches!(op, Op::Connect(..)), Err(failure(FailureKind::NotConnected)));
    assert_eq!((b.stage(), b.core.state.peers[0].map(|p| p.machine.attempts), b.core.counters.failed), before);
}

#[test]
fn an_attempt_that_fails_backs_off() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    b.end(|op| matches!(op, Op::Connect(..)), Err(failure(FailureKind::Timeout)));
    assert!(matches!(b.stage(), Stage::Backoff { .. }), "{:?}", b.stage());
    assert_eq!((b.core.state.radio.initiating, b.core.state.centrals.initiating), (None, None));
    assert_eq!((b.core.counters.failed, b.core.counters.timed_out), (1, 1));
}

#[test]
fn an_attempt_the_driver_never_ends_is_ended_by_its_deadline() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    // Every cancel is refused, so the attempt is left to its deadline.
    let deadline = u64::from((CAPABILITIES.op_deadline)(OpKind::Connect).0) + 1_000;
    let mut at = 0;
    while at <= deadline {
        if b.core.state.radio.initiating.is_some() {
            b.refuse = Some(failure(FailureKind::Busy));
        }
        at += 500;
        b.run_to(at);
    }
    assert_eq!(b.core.state.centrals.initiating, None);
    assert!(b.core.counters.timed_out >= 1, "{:?}", b.core.counters);
}

#[test]
fn a_link_no_peripheral_wants_is_closed() {
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    let other = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([9, 9, 9, 9, 9, 9]) };
    let params = LinkParams { interval: Duration::from_u16(40), latency: 0, timeout: Duration::from_u16(400) };
    b.event(RadioEvent::LinkUp { link: ConnHandle::new(0x0805), role: LeConnRole::Central, peer: other, params: Some(params) });
    assert!(b.ops.iter().any(|&(_, op)| op == Op::Disconnect(ConnHandle::new(0x0805), wrist_ble::DisconnectReason::RemoteUserTerminatedConn)), "{:?}", b.ops);
}

/// A link whose end was lost, with no snapshot to say so: the chip's refusal of the hang-up for
/// want of the link ends it.
#[test]
fn a_hang_up_refused_for_want_of_the_link_ends_it() {
    let mut b = Bench::live(Power::Battery);
    b.end(|op| matches!(op, Op::UpdateParams(..)), Ok(Outcome::Done));
    b.feed(Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    b.refuse = Some(failure(FailureKind::NotConnected));
    b.feed(Input::Goals(Goals { peripherals: [None; 3], ..*b.core.goals() }));
    assert_eq!(b.count(|op| *op == Op::Disconnect(link(), wrist_ble::DisconnectReason::RemoteUserTerminatedConn)), 1, "{:?}", b.ops);
    assert!(b.core.state.peers[0].is_none(), "{:?}", b.core.state.peers[0]);
    assert!(b.core.state.centrals.link(link()).is_none());
    assert_eq!(b.core.state.radio.centrals(), 0);
    b.run_to(b.now.0 + 60_000);
    assert_eq!(b.count(|op| matches!(op, Op::Disconnect(..))), 1, "{:?}", b.ops);
}

/// The hang-up refused for want of the link ends what was asked on it.
#[test]
fn a_hang_up_refused_for_want_of_the_link_ends_its_procedure() {
    let mut b = Bench::linked(Power::Battery, &HEART_RATE);
    assert!(b.core.passed().any(|p| matches!(p.op, Op::Discover(l, _) if l == link())), "{:?}", b.ops);
    b.feed(Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    b.refuse = Some(failure(FailureKind::NotConnected));
    b.feed(Input::Goals(Goals { peripherals: [None; 3], ..*b.core.goals() }));
    assert_eq!(b.count(|op| matches!(op, Op::Disconnect(..))), 1, "{:?}", b.ops);
    assert!(b.core.passed().all(|p| p.op.link() != Some(link())), "{:?}", b.core.passed().collect::<Vec<_>>());
}

#[test]
fn an_initiation_the_chip_refuses_is_a_divergence() {
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    b.end(|op| matches!(op, Op::Connect(..)), Err(failure(FailureKind::Timeout)));
    b.refuse = Some(Failure { kind: FailureKind::Schedule(SchedKind::NoSlot), native: 0x86 });
    b.run_to(10_000);
    assert_eq!(b.core.counters.divergences, 1, "{:?}", b.core.counters);
}

/// The chip's general failure says nothing of the radio's state, so no setting is given up for it.
#[test]
fn an_initiation_refused_with_a_general_failure_is_asked_again_as_it_was() {
    for power in [Power::Battery, Power::Cable] {
        let mut b = Bench::new(power, &HEART_RATE);
        let connect = b.last();
        let advertising = b.core.state.radio.advertising;
        assert!(advertising.is_some());
        b.end(|op| matches!(op, Op::Connect(..)), Err(failure(FailureKind::Timeout)));
        for _ in 0..3 {
            let asked = b.ops.len();
            b.refuse = Some(refused(&Op::Connect(strap(), connecting()), None, BleStatus::FAILED));
            while b.refuse.is_some() {
                assert!(b.now.0 < 60_000, "{power:?}: not asked again: {:?}", b.ops);
                b.run_to(b.now.0 + 500);
            }
            assert_eq!(b.ops[asked..].iter().map(|&(_, op)| Some(op)).collect::<Vec<_>>(), [connect], "{power:?}");
        }
        b.run_to(b.now.0 + 10_000);
        assert_eq!((b.last(), b.core.state.radio.advertising), (connect, advertising), "{power:?}: {:?}", b.ops);
        assert_eq!((b.core.counters.divergences, b.core.counters.resets), (0, 0), "{power:?}");
    }
}

#[test]
fn a_retime_the_chip_refuses_is_a_divergence_and_the_link_is_kept() {
    let mut b = Bench::linked(Power::Battery, &HEART_RATE);
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Service(Some(SERVICE))));
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Characteristic(Some(MEASUREMENT))));
    b.refuse = None;
    let subscribe = b.open.iter().position(|(_, op)| matches!(op, Op::Subscribe(..))).expect("subscribing");
    let (id, _) = b.open.remove(subscribe);
    b.refuse = Some(Failure { kind: FailureKind::Schedule(SchedKind::NewIntervalFailed), native: 0x84 });
    b.feed(Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
    assert!(b.core.counters.divergences >= 1, "{:?}", b.core.counters);
    b.run_to(5_000);
    assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
}

#[test]
fn a_retime_the_peer_refuses_holds_the_link_as_it_is() {
    let mut b = Bench::live(Power::Battery);
    assert_eq!(b.last(), Some(Op::UpdateParams(link(), live())));
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    b.event(RadioEvent::Params { link: link(), result: Err(failure(FailureKind::PeerRejected)) });
    assert!(b.core.state.centrals.link(link()).is_some_and(|c| c.asks == wrist_ble::policy::Asks::Closed));
    b.run_to(120_000);
    assert_eq!(b.count(|op| matches!(op, Op::UpdateParams(l, _) if *l == link())), 1, "{:?}", b.ops);
}

#[test]
fn a_retime_that_lands_ends_its_ask_and_holds_nothing() {
    let mut b = Bench::live(Power::Battery);
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    let p = LinkParams { interval: live().interval_max(), latency: 0, timeout: live().timeout() };
    b.event(RadioEvent::Params { link: link(), result: Ok(p) });
    assert!(b.core.state.centrals.link(link()).is_some_and(|c| c.asks == wrist_ble::policy::Asks::OPEN));
    assert_eq!(b.core.pending().map(|p| p.op), None);
}

/// A strap's own request is accepted as the link runs when the link already meets it, and refused
/// when meeting it would re-time the link, or while the core's own re-time is in flight.
#[test]
fn a_peripherals_request_the_link_already_meets_is_accepted_as_it_runs() {
    let ms = |m: u32| Duration::from_u16(u16::try_from(m * 4 / 5).unwrap());
    let ask = |lo, hi, latency, timeout_ms: u16| ParamRange { interval_min: ms(lo), interval_max: ms(hi), latency, timeout: Duration::from_u16(timeout_ms / 10) };
    let answers = |b: &Bench| b.ops.iter().filter_map(|&(_, op)| if let Op::AnswerParamRequest(l, k) = op { Some((l, k)) } else { None }).collect::<Vec<_>>();

    // Asked while the core's own re-time to the live interval is still in flight: refused.
    let mut b = Bench::live(Power::Battery);
    b.event(RadioEvent::PeerParamRequest { link: link(), range: ask(400, 650, 0, 6_000) });
    assert_eq!(answers(&b).last(), Some(&(link(), None)));

    // The re-time landed: a range around it is met as the link runs; one off it is not.
    b.end(|op| matches!(op, Op::UpdateParams(..)), Ok(Outcome::Done));
    let p = LinkParams { interval: live().interval_max(), latency: 0, timeout: live().timeout() };
    b.event(RadioEvent::Params { link: link(), result: Ok(p) });
    let refused = b.core.counters.refused_peer_requests;
    b.event(RadioEvent::PeerParamRequest { link: link(), range: ask(400, 650, 0, 6_000) });
    assert_eq!(answers(&b).last(), Some(&(link(), Some(p))));
    assert_eq!(b.core.counters.refused_peer_requests, refused);
    for (range, what) in [
        (ask(15, 30, 0, 6_000), "a faster interval"),
        (ask(600, 650, 0, 6_000), "a slower interval"),
        (ParamRange { latency: 0, ..ask(400, 650, 0, 6_000) }, "the same latency, met"),
        (ParamRange { timeout: Duration::from_u16(p.timeout.as_u16() - 1), ..ask(400, 650, 0, 6_000) }, "a shorter timeout"),
    ] {
        b.event(RadioEvent::PeerParamRequest { link: link(), range });
        let met = what.ends_with("met");
        assert_eq!(answers(&b).last(), Some(&(link(), met.then_some(p))), "{what}");
    }
    assert_eq!(b.count(|op| matches!(op, Op::UpdateParams(..))), 1, "nothing re-timed: {:?}", b.ops);
    assert!(b.core.state.centrals.link(link()).is_some_and(|c| c.granted == Some(p)));
}

#[test]
fn a_range_holds_a_link_within_it_at_each_bound() {
    let p = LinkParams { interval: Duration::from_u16(400), latency: 2, timeout: Duration::from_u16(600) };
    let r = ParamRange { interval_min: Duration::from_u16(400), interval_max: Duration::from_u16(400), latency: 2, timeout: Duration::from_u16(600) };
    assert!(r.holds(&p));
    assert!(!ParamRange { interval_min: Duration::from_u16(401), interval_max: Duration::from_u16(520), ..r }.holds(&p));
    assert!(!ParamRange { interval_min: Duration::from_u16(320), interval_max: Duration::from_u16(399), ..r }.holds(&p));
    assert!(!ParamRange { latency: 1, ..r }.holds(&p));
    assert!(!ParamRange { timeout: Duration::from_u16(599), ..r }.holds(&p));
    assert!(ParamRange { latency: 4, timeout: Duration::from_u16(3_200), ..r }.holds(&p));
}

// --- Pacing (I2) ---

#[test]
fn a_strap_that_hangs_up_at_once_is_connected_at_a_bounded_rate() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    let mut at = 0;
    while at < 60_000 {
        if b.core.state.radio.initiating.is_some() {
            b.connected();
            b.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::REMOTE_USER_TERMINATED_CONN });
        }
        at += 100;
        b.run_to(at);
    }
    let connects = b.count(|op| matches!(op, Op::Connect(..)));
    let refills = usize::try_from(60_000 / CONNECT_REFILL.0).unwrap();
    // The burst, then one each refill, the last perhaps not yet due.
    assert!((usize::from(CONNECT_BUDGET) + refills - 1..=usize::from(CONNECT_BUDGET) + refills).contains(&connects), "{connects}: {:?}", b.when(|op| matches!(op, Op::Connect(..))));
}

fn rower() -> PeerAddr {
    PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([2, 0x61, 0x62, 0x63, 0x64, 0xC5]) }
}

impl Bench {
    /// A second sensor wanted beside the strap.
    fn want_rower(&mut self) {
        let mut g = *self.core.goals();
        g.peripherals[1] = Some(Want { profile: &CONCEPT2, peer: rower(), priority: 1 });
        self.feed(Input::Goals(g));
    }

    /// The attempt open, if one is, made a link that ends at once.
    fn hangs_up(&mut self) {
        let Some((_, Op::Connect(peer, _))) = self.open.iter().find(|(_, op)| op.kind() == OpKind::Connect).copied() else { return };
        let link = ConnHandle::new(0x0803);
        self.event(RadioEvent::LinkUp { link, role: LeConnRole::Central, peer, params: None });
        self.event(RadioEvent::LinkDown { link, reason: wrist_ble::Reason::REMOTE_USER_TERMINATED_CONN });
        self.open.retain(|(_, op)| op.link() != Some(link));
    }

    fn sought(&self) -> Vec<(u64, PeerAddr)> {
        self.ops.iter().filter_map(|&(at, op)| if let Op::Connect(peer, _) = op { Some((at, peer)) } else { None }).collect()
    }
}

/// The pace is the peripherals' together, each refill going to the one that has waited longest.
#[test]
fn two_that_hang_up_at_once_take_turns_at_one_pace() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    b.want_rower();
    for at in (0..60_000).step_by(100) {
        b.run_to(at);
        b.hangs_up();
    }
    let sought = b.sought();
    let refills = usize::try_from(60_000 / CONNECT_REFILL.0).unwrap();
    assert!((usize::from(CONNECT_BUDGET) + refills - 1..=usize::from(CONNECT_BUDGET) + refills).contains(&sought.len()), "{sought:?}");
    let refilled = &sought[usize::from(CONNECT_BUDGET)..];
    assert!(refilled.windows(2).all(|w| w[0].1 != w[1].1), "{refilled:?}");
}

/// An attempt cut short takes a connection though it linked nothing, whether another sensor is
/// chosen or the power source changes.
#[test]
fn attempts_cut_short_keep_the_pace() {
    for chosen in [false, true] {
        let mut b = Bench::new(Power::Cable, &HEART_RATE);
        for n in 0..60_u16 {
            let odd = n % 2 == 1;
            let peer = if chosen && odd { rower() } else { strap() };
            let power = if !chosen && odd { Power::Battery } else { Power::Cable };
            b.feed(Input::Goals(Goals { power, peripherals: [Some(Want { profile: &HEART_RATE, peer, priority: 0 }), None, None], ..*b.core.goals() }));
            b.run_to(u64::from(n) * 1_000);
        }
        let refills = usize::try_from(60_000 / CONNECT_REFILL.0).unwrap();
        assert!(b.sought().len() <= usize::from(CONNECT_BUDGET) + refills, "{chosen}: {:?}", b.sought());
    }
}

/// While the live one was tried before it, the failing one waits for a second connection.
#[test]
fn a_sensor_that_keeps_failing_leaves_the_last_connection() {
    let set_up = |b: &mut Bench| {
        b.connected();
        b.subscribed();
        b.event(RadioEvent::Params { link: link(), result: Ok(LinkParams { interval: live().interval_max(), latency: live().latency(), timeout: live().timeout() }) });
    };
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    b.want_rower();
    b.run_to(100);
    set_up(&mut b);
    for at in [200, 300, 400, 500, 600] {
        b.run_to(at);
        b.hangs_up();
    }
    b.lose();
    let refill = u64::from(CONNECT_REFILL.0);
    assert_eq!(b.sought(), [(0, strap()), (100, rower()), (200, rower()), (300, rower()), (400, rower()), (600, strap())]);
    set_up(&mut b);
    for at in (1_000..=3 * refill).step_by(1_000) {
        b.run_to(at);
        b.reading(60);
        b.hangs_up();
    }
    assert_eq!(b.sought()[6..], [(refill, rower()), (3 * refill, rower())]);
}

/// One that has stopped keeps its turn, so a retry finds a connection left by the one that failed on.
#[test]
fn a_stopped_sensor_is_sought_as_soon_as_it_is_retried() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    b.want_rower();
    b.run_to(100);
    b.hangs_up();
    let stopped = |b: &Bench| b.core.state.peers[1].is_some_and(|p| p.machine.stage.stopped().is_some());
    while !stopped(&b) {
        assert!(b.now.0 < 2 * u64::from(GIVE_UP.0));
        // The strap found and heard from, the rower never.
        if b.open.iter().any(|(_, op)| matches!(op, Op::Connect(p, _) if *p == strap())) {
            b.connected();
            b.subscribed();
        }
        if matches!(b.stage(), Stage::Live { .. }) {
            b.reading(60);
        }
        b.run_to(b.now.0 + 500);
    }
    b.lose();
    for _ in 0..100 {
        b.hangs_up();
        b.run_to(b.now.0 + 50);
    }
    let at = b.now.0;
    b.feed(Input::Retry(1));
    assert_eq!(b.sought().last(), Some(&(at, rower())), "{:?}", b.sought());
}

/// A sensor newly chosen takes the next connection, though the one it replaces was tried last.
#[test]
fn a_sensor_newly_chosen_has_waited_longest() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    b.want_rower();
    for at in (0..5_000).step_by(100) {
        b.run_to(at);
        b.hangs_up();
    }
    let (_, last) = *b.sought().last().unwrap();
    let slot = usize::from(last == rower());
    b.run_to(6_000);
    let before = b.sought().len();
    let new = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([3, 0x71, 0x72, 0x73, 0x74, 0xC5]) };
    let mut g = *b.core.goals();
    g.peripherals[slot] = g.peripherals[slot].map(|w| Want { peer: new, ..w });
    b.feed(Input::Goals(g));
    b.run_to(u64::from(CONNECT_REFILL.0) + 1_000);
    assert_eq!(b.sought()[before..].first().map(|&(_, p)| p), Some(new), "{:?}", b.sought());
}

#[test]
fn a_device_wanted_twice_is_sought_for_the_first_alone() {
    let mut b = Bench::linked(Power::Cable, &HEART_RATE);
    b.subscribed();
    b.event(RadioEvent::Params { link: link(), result: Ok(LinkParams { interval: live().interval_max(), latency: live().latency(), timeout: live().timeout() }) });
    assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
    let mut g = *b.core.goals();
    g.peripherals[1] = Some(Want { profile: &CONCEPT2, peer: strap(), priority: 1 });
    b.feed(Input::Goals(g));
    b.hangs_up();
    assert_eq!(b.sought().len(), 1, "{:?}", b.sought());
    assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
    // Let go by the first, it is the second's.
    g.peripherals[0] = None;
    b.feed(Input::Goals(g));
    b.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::CONN_TERMINATED_BY_LOCAL_HOST });
    assert_eq!(b.sought().len(), 2, "{:?}", b.sought());
}

/// A device live as the rower and then chosen as the strap too stays the rower's, and the goals
/// read back as they were set.
#[test]
fn a_device_wanted_twice_stays_with_the_one_that_has_it() {
    let mut b = Bench::live(Power::Cable);
    let hr = b.core.goals().peripherals[0];
    let rower = Some(Want { profile: &CONCEPT2, peer: strap(), priority: 1 });
    let held = |b: &Bench| b.core.state.peers.map(|p| p.map(|p| p.want.profile.kind));
    let set = |b: &mut Bench, peripherals| {
        let g = Goals { peripherals, ..*b.core.goals() };
        b.feed(Input::Goals(g));
    };
    set(&mut b, [None, rower, None]);
    b.lose();
    b.connected();
    b.event(RadioEvent::Params { link: link(), result: Ok(LinkParams { interval: live().interval_max(), latency: live().latency(), timeout: live().timeout() }) });
    assert_eq!(held(&b), [None, Some(CONCEPT2.kind), None]);
    let asked = |b: &Bench| (b.sought().len(), b.count(|op| op.kind() == OpKind::Disconnect));
    let before = asked(&b);
    set(&mut b, [hr, rower, None]);
    assert_eq!(held(&b), [None, Some(CONCEPT2.kind), None]);
    assert_eq!(asked(&b), before, "{:?}", b.ops);
    assert_eq!(b.core.goals().peripherals.map(|w| w.is_some()), [true, true, false]);
    set(&mut b, [hr, None, None]);
    b.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::CONN_TERMINATED_BY_LOCAL_HOST });
    assert_eq!(held(&b), [Some(HEART_RATE.kind), None, None]);
    // Its slot's profile changed, the one that has it lets go and the first takes it.
    set(&mut b, [None, rower, None]);
    set(&mut b, [hr, hr, None]);
    assert_eq!(held(&b).iter().flatten().count(), 1, "{:?}", held(&b));
}

/// One that has stopped does not keep the device from another that wants it.
#[test]
fn a_device_whose_slot_has_stopped_is_sought_for_another() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    let hr = b.core.goals().peripherals[0];
    let rower = Some(Want { profile: &CONCEPT2, peer: strap(), priority: 1 });
    b.feed(Input::Goals(Goals { peripherals: [None, rower, None], ..*b.core.goals() }));
    b.run_to(u64::from(GIVE_UP.0) + 1_000);
    assert_eq!(b.core.state.peers[1].unwrap().machine.stage, Stage::Stopped(StopReason::NotFound));
    b.feed(Input::Goals(Goals { peripherals: [hr, rower, None], ..*b.core.goals() }));
    assert!(matches!(b.stage(), Stage::Seeking { .. }), "{:?}", b.stage());
    // It stays stopped, and is not retried beside the one that seeks the device.
    let stopped = |b: &Bench, k: usize| b.core.state.peers[k].is_some_and(|p| p.machine.stage.stopped().is_some());
    b.feed(Input::Retry(1));
    assert!(stopped(&b, 1));
    // The link is the seeker's; once that has stopped too, neither seeks again until retried.
    b.found();
    b.feed(Input::Goals(Goals { workout: true, ..*b.core.goals() }));
    assert!(stopped(&b, 1));
    b.lose();
    b.run_to(b.now.0 + 2 * u64::from(GIVE_UP.0));
    assert!(stopped(&b, 0) && stopped(&b, 1), "{:?}", b.core.state.peers);
    b.feed(Input::Goals(Goals { power: Power::Battery, ..*b.core.goals() }));
    assert!(stopped(&b, 0) && stopped(&b, 1), "{:?}", b.core.state.peers);
    b.feed(Input::Retry(1));
    assert!(stopped(&b, 0) && !stopped(&b, 1), "{:?}", b.core.state.peers);
    b.snapshot(&[LinkStatus { link: link(), role: LeConnRole::Central, peer: strap(), encrypted: None }], false);
    assert_eq!(b.core.state.peers[1].and_then(|p| p.machine.link()), Some(link()));
}

// --- The phone first (I6) ---

fn phone_up(b: &mut Bench) {
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([7, 7, 7, 7, 7, 0xC0]) };
    let params = LinkParams { interval: Duration::from_u16(24), latency: 0, timeout: Duration::from_u16(500) };
    b.event(RadioEvent::LinkUp { link: phone_link(), role: LeConnRole::Peripheral, peer, params: Some(params) });
}

#[test]
fn no_attempt_starts_until_the_phone_has_settled() {
    let mut b = Bench { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), open: Vec::new(), ids: 1, refuse: None, next: None };
    b.feed(Input::Goals(Goals { radio_on: true, power: Power::Cable, phone: PhoneGoal { link: Power::Cable, ..Goals::OFF.phone }, ..Goals::OFF }));
    b.feed(Input::Started(b.core.state.chip.starting().expect("a start"), Ok(INFO)));
    b.now = Instant(1_000);
    phone_up(&mut b);
    b.want(&HEART_RATE);
    assert_eq!(b.count(|op| matches!(op, Op::Connect(..))), 0);
    b.run_to(10_000);
    let settled = 1_000 + u64::from(SETTLE.0);
    assert_eq!(b.when(|op| matches!(op, Op::Connect(..))).first(), Some(&settled), "{:?}", b.ops);
}

#[test]
fn no_attempt_starts_while_an_ask_of_the_phone_is_open() {
    let mut b = Bench { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), open: Vec::new(), ids: 1, refuse: None, next: None };
    b.feed(Input::Goals(Goals { radio_on: true, power: Power::Battery, ..Goals::OFF }));
    b.feed(Input::Started(b.core.state.chip.starting().expect("a start"), Ok(INFO)));
    phone_up(&mut b);
    b.event(RadioEvent::Encryption { link: phone_link(), on: Ok(true) });
    b.want(&HEART_RATE);
    // In flight past the link's own settle: no attempt.
    b.run_to(4_000);
    assert!(b.ops.iter().any(|(_, op)| matches!(op, Op::UpdateParams(l, _) if *l == phone_link())), "{:?}", b.ops);
    assert_eq!(b.count(|op| matches!(op, Op::Connect(..))), 0, "{:?}", b.ops);
    // Answered, its update yet to come, which it may never: a settle from the answer at most.
    b.event(RadioEvent::ParamsAnswered { link: phone_link(), accepted: true });
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    b.run_to(20_000);
    assert_eq!(b.when(|op| matches!(op, Op::Connect(..))).first(), Some(&(4_000 + u64::from(SETTLE.0))), "{:?}", b.ops);
}

/// The update after an accepted ask settles the link from its own time.
#[test]
fn an_accepted_asks_update_settles_the_link_from_then() {
    let mut b = Bench { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), open: Vec::new(), ids: 1, refuse: None, next: None };
    b.feed(Input::Goals(Goals { radio_on: true, power: Power::Battery, ..Goals::OFF }));
    b.feed(Input::Started(b.core.state.chip.starting().expect("a start"), Ok(INFO)));
    phone_up(&mut b);
    b.event(RadioEvent::Encryption { link: phone_link(), on: Ok(true) });
    b.want(&HEART_RATE);
    b.run_to(4_000);
    b.event(RadioEvent::ParamsAnswered { link: phone_link(), accepted: true });
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    b.now = Instant(6_000);
    let p = LinkParams { interval: Duration::from_u16(800), latency: 0, timeout: Duration::from_u16(600) };
    b.event(RadioEvent::Params { link: phone_link(), result: Ok(p) });
    b.run_to(20_000);
    assert_eq!(b.when(|op| matches!(op, Op::Connect(..))).first(), Some(&(6_000 + u64::from(SETTLE.0))), "{:?}", b.ops);
}

#[test]
fn an_ask_of_the_phone_refused_is_no_longer_open() {
    let mut b = Bench { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), open: Vec::new(), ids: 1, refuse: None, next: None };
    b.feed(Input::Goals(Goals { radio_on: true, power: Power::Battery, ..Goals::OFF }));
    b.feed(Input::Started(b.core.state.chip.starting().expect("a start"), Ok(INFO)));
    phone_up(&mut b);
    b.want(&HEART_RATE);
    b.refuse = Some(failure(FailureKind::PeerRejected));
    b.event(RadioEvent::Encryption { link: phone_link(), on: Ok(true) });
    b.run_to(2_000);
    assert!(b.ops.iter().any(|(_, op)| matches!(op, Op::UpdateParams(l, _) if *l == phone_link())), "{:?}", b.ops);
    // The ask taken again ends in a failure, not new parameters: no longer open.
    b.end(|op| matches!(op, Op::UpdateParams(l, _) if *l == phone_link()), Err(failure(FailureKind::PeerRejected)));
    b.run_to(10_000);
    assert_eq!(b.when(|op| matches!(op, Op::Connect(..))).first(), Some(&u64::from(SETTLE.0)), "{:?}", b.ops);
}

// --- Resync ---

#[test]
fn a_central_link_a_snapshot_lacks_is_down() {
    let mut b = Bench::live(Power::Battery);
    b.open.clear();
    let mismatches = b.core.counters.audit_mismatches;
    b.snapshot(&[], false);
    assert!(b.core.state.centrals.link(link()).is_none());
    assert_eq!(b.core.state.radio.centrals(), 0);
    assert!(matches!(b.stage(), Stage::Seeking { .. }), "{:?}", b.stage());
    assert_eq!(b.core.counters.audit_mismatches, mismatches + 1);
}

#[test]
fn a_central_link_a_snapshot_holds_is_kept() {
    let mut b = Bench::live(Power::Battery);
    let mismatches = b.core.counters.audit_mismatches;
    b.snapshot(&[LinkStatus { link: link(), role: LeConnRole::Central, peer: strap(), encrypted: Some(false) }], false);
    assert!(b.core.state.centrals.link(link()).is_some());
    assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
    assert_eq!(b.core.counters.audit_mismatches, mismatches);
}

/// A live strap's record, taken by a core that is still seeking it, keeps it live through a
/// snapshot that shows its link without the peer: nothing set up again, re-timed or closed.
#[test]
fn a_strap_resumed_from_its_record_stays_live() {
    let mut watch = Bench::live(Power::Battery);
    watch.run_to(5_000);
    watch.reading(70);
    watch.run_to(6_000);
    let mut record = [0; CENTRAL_RECORD];
    let n = watch.core.central_record(0, &mut record);
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    b.now = watch.now;
    let before = b.ops.len();
    let connect = |b: &Bench| b.core.pending().into_iter().chain(b.core.passed()).any(|p| p.op.kind() == OpKind::Connect);
    assert!(connect(&b));
    assert!(b.core.resume_central(b.now, 0, &record[..n]));
    assert!(!connect(&b));
    assert_eq!(b.core.state.peers[0].map(|p| p.machine.heard_at), Some(b.now));
    let mut again = [0; CENTRAL_RECORD];
    assert_eq!(b.core.central_record(0, &mut again), n);
    assert_eq!(again[..n], record[..n]);
    let unknown = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) };
    b.snapshot(&[LinkStatus { link: link(), role: LeConnRole::Central, peer: unknown, encrypted: None }], false);
    for s in 7..70 {
        b.reading(72);
        b.run_to(s * 1_000);
    }
    assert!(matches!(b.stage(), Stage::Live { link: l, .. } if l == link()), "{:?}", b.stage());
    assert_eq!(b.core.state.peers[0].and_then(|p| p.machine.last).map(|(_, r)| r.value), Some(72));
    assert_eq!(b.ops[before..].iter().filter(|(_, op)| matches!(op, Op::Connect(..) | Op::Discover(..) | Op::Subscribe(..) | Op::UpdateParams(..) | Op::Disconnect(..))).count(), 0, "{:?}", &b.ops[before..]);
}

static TWO: Profile = Profile { subscribe: &[BluetoothUuid::from_u16(0x2A37), BluetoothUuid::from_u16(0x2A38)], ..HEART_RATE };
static THREE: Profile = Profile { subscribe: &[BluetoothUuid::from_u16(0x2A37), BluetoothUuid::from_u16(0x2A38), BluetoothUuid::from_u16(0x2A39)], ..HEART_RATE };

/// A strap's record holds two characteristics, as a flight record keeps them, and resumes them;
/// a strap with more has none.
#[test]
fn a_strap_with_more_characteristics_than_a_record_holds_has_none() {
    for (profile, kept) in [(&TWO, true), (&THREE, false)] {
        let mut b = Bench::linked(Power::Battery, profile);
        b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Service(Some(SERVICE))));
        let mut at = 0x12;
        while !matches!(b.stage(), Stage::Live { .. }) {
            if b.open.iter().any(|(_, op)| matches!(op, Op::Subscribe(..))) {
                b.end(|op| matches!(op, Op::Subscribe(..)), Ok(Outcome::Done));
            } else {
                b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Characteristic(Some(CharRef { value: AttRef(at), cccd: Some(AttRef(at + 1)) }))));
                at += 2;
            }
        }
        let mut record = [0; CENTRAL_RECORD];
        let n = b.core.central_record(0, &mut record);
        assert_eq!(n, if kept { 21 } else { 0 });
        if kept {
            let mut resumed = Bench::new(Power::Battery, profile);
            assert!(!resumed.core.resume_central(resumed.now, 0, &[&record[..n], &[0; 4]].concat()));
            assert!(!resumed.core.resume_central(resumed.now, 0, &record[..n - 1]));
            assert!(resumed.core.resume_central(resumed.now, 0, &record[..n]));
            let mut again = [0; CENTRAL_RECORD];
            assert_eq!(resumed.core.central_record(0, &mut again), n);
            assert_eq!(again[..n], record[..n]);
        }
    }
}

/// A strap's readings leave its record as it was, so they take none of the flight recorder's room
/// beside their own.
#[test]
fn a_straps_readings_leave_its_record_as_it_was() {
    let mut b = Bench::live(Power::Battery);
    let mut was = [0; CENTRAL_RECORD];
    let n = b.core.central_record(0, &mut was);
    assert!(n > 0);
    for s in 1..10 {
        b.run_to(b.now.0 + 1_000);
        b.reading(60 + s);
        let mut record = [0; CENTRAL_RECORD];
        assert_eq!((b.core.central_record(0, &mut record), record), (n, was));
    }
}

/// A fixture keeps a strap's record as the core writes it but for its address, zeroed as the goals'
/// is.
#[test]
fn a_fixture_keeps_a_straps_record_without_its_address() {
    let b = Bench::live(Power::Battery);
    let mut record = [0; CENTRAL_RECORD];
    let n = b.core.central_record(0, &mut record);
    let line = |record: &[u8]| {
        let hex = record.iter().fold(String::new(), |s, b| s + &format!("{b:02X}"));
        format!("1.000 [trace] 5 C {hex} checkpoint")
    };
    let addr = strap().addr;
    let mut at = record[..n].windows(6).enumerate().filter(|(_, w)| *w == addr.raw()).map(|(i, _)| i);
    let (i, None) = (at.next().expect("the address"), at.next()) else { panic!("the address twice") };
    let was = line(&record[..n]);
    record[i..i + 6].fill(0);
    assert_eq!(wrist_ble_sim::fixture::keep(&was), Some(line(&record[..n])));
}

/// The shadow keeps each slot's link as that slot's kind.
#[test]
fn a_strap_is_kept_as_its_slots_kind() {
    let watch = Bench::live(Power::Battery);
    let mut out = [0; CENTRAL_RECORD];
    let kept = wrist_bluenrg2::shadow::kept_record(&watch.core, watch.core.goals(), 2 + MAX_PHONES, &mut out);
    let n = watch.core.central_record(0, &mut [0; CENTRAL_RECORD]);
    assert_eq!(kept, (wrist_bluenrg2::shadow::record::CENTRALS[0], n));
    assert!(n > 0);
    assert_eq!(wrist_bluenrg2::shadow::kept_record(&watch.core, watch.core.goals(), 3 + MAX_PHONES, &mut out), (wrist_bluenrg2::shadow::record::CENTRALS[1], 0));
}

/// A peripheral being set up has an empty record, which resumes nothing.
#[test]
fn a_strap_being_set_up_has_no_record_to_resume() {
    let b = Bench::linked(Power::Battery, &HEART_RATE);
    let mut record = [0; CENTRAL_RECORD];
    assert_eq!(b.core.central_record(0, &mut record), 0);
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    assert!(!b.core.resume_central(b.now, 0, &[]));
}

/// A stopped search's record leaves a core that is seeking the peripheral stopped too, and for the
/// same reason.
#[test]
fn a_stopped_search_resumed_from_its_record_stays_stopped() {
    for why in [StopReason::NotFound, StopReason::KeptDropping, StopReason::Incompatible, StopReason::PairingFailed] {
        let mut b = Bench::new(Power::Battery, &HEART_RATE);
        b.core.state.peers[0].as_mut().unwrap().machine.stage = Stage::Stopped(why);
        let mut record = [0; CENTRAL_RECORD];
        let n = b.core.central_record(0, &mut record);
        let mut b = Bench::new(Power::Battery, &HEART_RATE);
        assert!(!b.core.resume_central(b.now, 0, &[4]));
        assert!(!b.core.resume_central(b.now, 1, &record[..n]));
        assert!(b.core.resume_central(b.now, 0, &record[..n]));
        assert_eq!(b.stage(), Stage::Stopped(why));
        b.snapshot(&[], false);
        let before = b.ops.len();
        b.run_to(120_000);
        assert_eq!((b.stage(), b.ops[before..].iter().filter(|(_, op)| matches!(op, Op::Connect(..))).count()), (Stage::Stopped(why), 0));
    }
}

#[test]
fn an_initiation_a_snapshot_lacks_is_over() {
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    assert!(b.core.state.radio.initiating.is_some());
    let mismatches = b.core.counters.audit_mismatches;
    b.snapshot(&[], false);
    // Over, and started again: the strap is still sought.
    assert_eq!(b.core.counters.audit_mismatches, mismatches + 1);
    assert_eq!(b.count(|op| matches!(op, Op::Connect(..))), 2, "{:?}", b.ops);
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    b.snapshot(&[], true);
    assert_eq!(b.core.counters.audit_mismatches, mismatches);
    assert_eq!(b.count(|op| matches!(op, Op::Connect(..))), 1, "{:?}", b.ops);
}

#[test]
fn the_cores_wake_follows_the_settle_and_the_pace() {
    // Settled at 4 s: the core asks to step then, and not before.
    let mut b = Bench { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), open: Vec::new(), ids: 1, refuse: None, next: None };
    b.feed(Input::Goals(Goals { radio_on: true, power: Power::Cable, phone: PhoneGoal { link: Power::Cable, ..Goals::OFF.phone }, ..Goals::OFF }));
    b.feed(Input::Started(b.core.state.chip.starting().expect("a start"), Ok(INFO)));
    b.now = Instant(1_000);
    phone_up(&mut b);
    b.want(&HEART_RATE);
    assert!(b.next.is_some_and(|n| n <= Instant(1_000) + SETTLE), "{:?}", b.next);
}

#[test]
fn on_battery_a_connection_waits_for_the_pace_and_the_core_wakes_for_it() {
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    // Spend the burst a second apart with links that end at once; a refill counts from the burst's
    // first connection.
    let first = b.now.0;
    for _ in 0..CONNECT_BUDGET {
        b.connected();
        b.now = Instant(b.now.0 + 1_000);
        b.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::REMOTE_USER_TERMINATED_CONN });
    }
    assert_eq!(b.count(|op| matches!(op, Op::Connect(..))), usize::from(CONNECT_BUDGET));
    let refilled = first + u64::from(CONNECT_REFILL.0);
    // Only the core's own wakes from here.
    while let Some(n) = b.next.filter(|n| n.0 <= refilled) {
        assert!(n >= b.now, "the core asks to wake in the past: {n:?} at {:?}", b.now);
        b.now = n;
        b.feed(Input::Tick);
        assert!(b.next != Some(n), "the core asks to wake at {n:?} again");
    }
    assert_eq!(b.when(|op| matches!(op, Op::Connect(..))).last(), Some(&refilled), "{:?}", b.ops);
}

#[test]
fn a_security_request_that_never_ends_drops_the_link() {
    let mut b = Bench::linked(Power::Battery, &HR_ENCRYPTED);
    assert_eq!(b.last(), Some(Op::RequestSecurity(link())));
    b.run_to(u64::from((CAPABILITIES.op_deadline)(OpKind::RequestSecurity).0) + 2_000);
    assert_eq!(b.stage(), Stage::Dropping { link: link(), then: Then::Reconnect });
}

#[test]
fn a_pairing_that_completes_is_not_asked_for_again_before_its_encryption() {
    let mut b = Bench::linked(Power::Battery, &HR_ENCRYPTED);
    b.event(RadioEvent::Pairing(PairingEvent { link: link(), step: PairingStep::Complete }));
    b.run_to(5_000);
    assert_eq!(b.count(|op| matches!(op, Op::RequestSecurity(_))), 1, "{:?}", b.ops);
}

#[test]
fn a_discovery_that_never_ends_drops_the_link() {
    let mut b = Bench::linked(Power::Battery, &HEART_RATE);
    b.run_to(u64::from((CAPABILITIES.op_deadline)(OpKind::Discover).0) + 2_000);
    assert_eq!(b.stage(), Stage::Dropping { link: link(), then: Then::Reconnect });
}

/// A drop asked for just before the give-up and ended by the chip after it: the strap stops as
/// the drop ends, with no connection planned for it.
#[test]
fn a_drop_that_ends_past_the_give_up_plans_no_connection() {
    let give_up = u64::from(GIVE_UP.0);
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    b.now = Instant(give_up - 1_000);
    b.connected();
    b.now = Instant(give_up - 500);
    b.end(|op| matches!(op, Op::Discover(..)), Err(failure(FailureKind::Timeout)));
    assert_eq!(b.stage(), Stage::Dropping { link: link(), then: Then::Reconnect });
    b.run_to(give_up + 1_000);
    b.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::CONN_TERMINATED_BY_LOCAL_HOST });
    assert_eq!(b.stage(), Stage::Stopped(StopReason::KeptDropping));
    assert_eq!(b.count(|op| matches!(op, Op::Connect(..))), 1, "{:?}", b.ops);
}

// --- A link lost after a long live spell ---

/// The strap's service, but a sensor allowed to sit linked without sending, as a crank at rest.
static IDLE: Profile = Profile { silence: Silence::Idle, ..HEART_RATE };

const MIN: u64 = 60_000;

/// `profile`'s sensor live from 0, a reading every second for `reading_for` ms, then held
/// without readings until its link is lost at `lost_at`.
fn lost_after(profile: &'static Profile, workout: bool, reading_for: u64, lost_at: u64) -> Bench {
    let mut b = Bench::live_as(Power::Battery, profile);
    if workout {
        b.feed(Input::Goals(Goals { workout: true, ..*b.core.goals() }));
    }
    let mut at = 1_000;
    while at <= reading_for {
        b.run_to(at);
        b.reading(80);
        at += 1_000;
    }
    b.run_to(lost_at);
    assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
    b.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::CONN_TIMEOUT });
    b
}

fn connects_from(b: &Bench, from: u64) -> Vec<u64> {
    b.when(|op| matches!(op, Op::Connect(..))).into_iter().filter(|&at| at >= from).collect()
}

/// A heart-rate strap read for an hour, then lost: the give-up counts from its last reading, so
/// it is looked for over the whole give-up before it stops as not found.
#[test]
fn a_strap_read_for_an_hour_then_lost_is_looked_for_over_the_whole_give_up() {
    let lost = 60 * MIN + 10_000;
    let mut b = lost_after(&HEART_RATE, false, 60 * MIN, lost);
    b.run_to(60 * MIN + u64::from(GIVE_UP.0) - 1_000);
    assert!(matches!(b.stage(), Stage::Seeking { .. } | Stage::Backoff { .. }), "{:?}", b.stage());
    assert!(connects_from(&b, lost).len() >= 4, "{:?}", connects_from(&b, lost));
    b.run_to(60 * MIN + u64::from(GIVE_UP.0) + 1_000);
    assert_eq!(b.stage(), Stage::Stopped(StopReason::NotFound));
}

/// An idle sensor read once, then held linked at rest for half an hour, loses its link (it
/// sleeps): it is looked for over a whole give-up from the loss, as a strap is from its last
/// reading, then stops as not found.
#[test]
fn an_idle_sensor_lost_after_a_long_rest_is_looked_for_over_a_fresh_give_up() {
    let lost = 30 * MIN;
    let mut b = lost_after(&IDLE, false, 1_000, lost);
    assert!(matches!(b.stage(), Stage::Seeking { .. }), "{:?}", b.stage());
    assert!(b.next.is_some_and(|n| n.0 > lost), "{:?}", b.next);
    b.run_to(lost + u64::from(GIVE_UP.0) - 1_000);
    assert!(matches!(b.stage(), Stage::Seeking { .. } | Stage::Backoff { .. }), "{:?}", b.stage());
    assert!(connects_from(&b, lost).len() >= 4, "{:?}", connects_from(&b, lost));
    b.run_to(lost + u64::from(GIVE_UP.0) + 1_000);
    assert_eq!(b.stage(), Stage::Stopped(StopReason::NotFound));
}

/// In a workout the same sensor goes on to the slow search, as a strap not found does, and is
/// still being looked for when the rider sets off again 20 minutes later.
#[test]
fn an_idle_sensor_lost_in_a_workout_goes_on_to_the_slow_search() {
    let lost = 30 * MIN;
    let mut b = lost_after(&IDLE, true, 1_000, lost);
    b.run_to(lost + 20 * MIN);
    let p = b.core.state.peers[0].expect("wanted").machine;
    assert!(p.slow_until.is_some(), "{p:?}");
    assert!(matches!(p.stage, Stage::Seeking { .. } | Stage::SlowWait { .. }), "{:?}", p.stage);
}

/// Found by a workout's slow search but never read, as a crank still at rest, and held past the
/// slow search's end: its loss starts a fresh search, which a slow search follows again.
#[test]
fn an_idle_sensor_held_past_the_slow_searchs_end_is_looked_for_again() {
    let mut b = Bench::new(Power::Battery, &IDLE);
    b.feed(Input::Goals(Goals { workout: true, ..*b.core.goals() }));
    b.run_to(u64::from(GIVE_UP.0) + MIN);
    let until = b.core.state.peers[0].expect("wanted").machine.slow_until.expect("the slow search");
    b.found();
    let lost = until.0 + 5 * MIN;
    b.run_to(lost);
    b.lose();
    b.run_to(lost + u64::from(GIVE_UP.0) - 1_000);
    assert!(connects_from(&b, lost).len() >= 4, "{:?}", connects_from(&b, lost));
    b.run_to(lost + u64::from(GIVE_UP.0) + 10 * MIN);
    let p = b.core.state.peers[0].expect("wanted").machine;
    assert!(p.slow_until.is_some_and(|u| u.0 > lost + u64::from(GIVE_UP.0)), "{p:?}");
}

/// No silence would show the break, and the give-up counts from it.
#[test]
fn an_idle_sensor_whose_link_breaks_is_hung_up_and_looked_for_again() {
    let mut b = Bench::live_as(Power::Battery, &IDLE);
    b.end(|op| matches!(op, Op::UpdateParams(..)), Ok(Outcome::Done));
    let broke = 30 * MIN;
    b.run_to(broke);
    b.event(RadioEvent::LinkBroken { link: link() });
    assert_eq!(b.last(), Some(Op::Disconnect(link(), wrist_ble::DisconnectReason::RemoteUserTerminatedConn)));
    b.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::CONN_TERMINATED_BY_LOCAL_HOST });
    assert!(matches!(b.stage(), Stage::Seeking { .. }), "{:?}", b.stage());
    b.run_to(broke + u64::from(GIVE_UP.0) / 2);
    b.found();
}

#[test]
fn an_idle_sensor_whose_link_keeps_breaking_stops() {
    let mut b = Bench::live_as(Power::Battery, &IDLE);
    while b.now.0 < 20 * MIN && !matches!(b.stage(), Stage::Stopped(_)) {
        let t = b.now.0 + 2_000;
        b.run_to(t);
        if matches!(b.stage(), Stage::Live { .. }) {
            b.event(RadioEvent::LinkBroken { link: link() });
            b.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::CONN_TERMINATED_BY_LOCAL_HOST });
        }
        if matches!(b.stage(), Stage::Seeking { .. }) && b.open.iter().any(|(_, op)| matches!(op, Op::Connect(..))) {
            b.connected();
            b.subscribed();
        }
    }
    assert_eq!(b.stage(), Stage::Stopped(StopReason::KeptDropping));
}

/// The discovery under way is not waited for.
#[test]
fn a_link_that_breaks_as_it_is_set_up_is_hung_up() {
    let mut b = Bench::linked(Power::Battery, &HEART_RATE);
    b.event(RadioEvent::LinkBroken { link: ConnHandle::new(0x0805) });
    assert!(matches!(b.stage(), Stage::Linked { .. }), "another link's");
    b.event(RadioEvent::LinkBroken { link: link() });
    assert_eq!(b.stage(), Stage::Dropping { link: link(), then: Then::Reconnect });
    assert_eq!(b.last(), Some(Op::Disconnect(link(), wrist_ble::DisconnectReason::RemoteUserTerminatedConn)));
    b.end(|op| matches!(op, Op::Discover(..)), Err(failure(FailureKind::NotConnected)));
    b.lose();
    assert!(matches!(b.stage(), Stage::Seeking { .. }), "{:?}", b.stage());
}

/// An idle sensor whose link drops moments after each subscription is failing, not at rest: it
/// stops as kept dropping, as a strap that never reads does.
#[test]
fn an_idle_sensor_whose_link_keeps_dropping_stops() {
    let mut b = Bench::live_as(Power::Battery, &IDLE);
    while b.now.0 < 20 * MIN && !matches!(b.stage(), Stage::Stopped(_)) {
        let t = b.now.0 + 2_000;
        b.run_to(t);
        if matches!(b.stage(), Stage::Live { .. }) {
            b.lose();
        }
        if matches!(b.stage(), Stage::Seeking { .. }) && b.open.iter().any(|(_, op)| matches!(op, Op::Connect(..))) {
            b.connected();
            b.subscribed();
        }
    }
    assert_eq!(b.stage(), Stage::Stopped(StopReason::KeptDropping));
    assert!(b.now.0 <= u64::from(GIVE_UP.0) + MIN, "{:?}", b.now);
}

/// Links that last two minutes each: the one lost past the give-up of the last steady loss ends
/// the search there, with no attempt after it.
#[test]
fn an_idle_sensor_lost_again_past_its_give_up_stops_at_the_loss() {
    let mut b = Bench::live_as(Power::Battery, &IDLE);
    let mut lost = 10_000;
    b.run_to(lost);
    b.lose();
    while lost < u64::from(GIVE_UP.0) {
        b.found();
        lost = b.now.0 + 2 * MIN;
        b.run_to(lost);
        b.lose();
    }
    assert_eq!(b.stage(), Stage::Stopped(StopReason::KeptDropping));
    assert!(connects_from(&b, lost).is_empty(), "{:?}", connects_from(&b, lost));
}

static SERVICE_ONLY: Profile = Profile { subscribe: &[], ..HEART_RATE };

#[test]
fn a_profile_with_nothing_to_subscribe_to_is_live_once_its_service_is_found() {
    let mut b = Bench::linked(Power::Battery, &SERVICE_ONLY);
    b.end(|op| matches!(op, Op::Discover(..)), Ok(Outcome::Service(Some(SERVICE))));
    assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
    assert_eq!(b.count(|op| matches!(op, Op::Subscribe(..))), 0);
}

#[test]
fn an_initiation_a_snapshot_ends_is_no_longer_in_flight() {
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    b.snapshot(&[], false);
    let connects = b.core.pending().into_iter().chain(b.core.passed()).filter(|p| p.op.kind() == OpKind::Connect).count();
    assert_eq!(connects, 1, "the new one only: {:?}", b.core.passed().collect::<Vec<_>>());
}

#[test]
fn a_central_links_refused_update_leaves_the_phones_asks_alone() {
    for kind in [FailureKind::PeerRejected, FailureKind::Busy] {
        let mut b = Bench::live(Power::Battery);
        b.end(|op| matches!(op, Op::UpdateParams(..)), Err(failure(FailureKind::Timeout)));
        phone_up(&mut b);
        b.event(RadioEvent::Encryption { link: phone_link(), on: Ok(true) });
        b.run_to(b.now.0 + 2_000);
        let phone_asks = |b: &Bench| b.count(|op| matches!(op, Op::UpdateParams(l, _) if *l == phone_link()));
        assert_eq!(phone_asks(&b), 1, "{:?}", b.ops);
        // The phone answers with parameters of its own, outside the ask: held, not asked again.
        b.event(RadioEvent::ParamsAnswered { link: phone_link(), accepted: true });
        b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(l, _) if *l == phone_link()));
        // 7.5 ms, outside every ask of the phone.
        let p = LinkParams { interval: Duration::from_u16(6), latency: 0, timeout: Duration::from_u16(500) };
        assert!(b.core.phone_want(phone_link()).is_some_and(|w| w.interval_min().as_u16() > 6));
        b.event(RadioEvent::Params { link: phone_link(), result: Ok(p) });
        // The strap's link re-timed again, refused.
        if let Some(c) = b.core.state.centrals.links.iter_mut().flatten().next() {
            c.params = connecting();
        }
        b.refuse = Some(failure(kind));
        b.run_to(b.now.0 + 30_000);
        assert!(b.refuse.is_none() && b.ops.iter().rev().any(|(_, op)| matches!(op, Op::UpdateParams(l, _) if *l == link())), "the strap's update refused: {:?}", b.ops);
        assert_eq!(b.core.counters.reasks, 0, "{kind:?}: {:?}", b.ops);
    }
}

/// A strap's link whose re-times the chip keeps refusing is kept as it is; the phone's link, its
/// asks and the chip go on.
#[test]
fn refusals_on_a_straps_link_hold_that_link_alone() {
    let mut b = Bench::live_as(Power::Battery, &IDLE);
    let landed = LinkParams { interval: live().interval_max(), latency: live().latency(), timeout: live().timeout() };
    b.event(RadioEvent::Params { link: link(), result: Ok(landed) });
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    phone_up(&mut b);
    b.event(RadioEvent::Encryption { link: phone_link(), on: Ok(true) });
    b.run_to(b.now.0 + 2_000);
    let want = b.core.phone_want(phone_link()).expect("a want");
    b.event(RadioEvent::ParamsAnswered { link: phone_link(), accepted: true });
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    b.event(RadioEvent::Params { link: phone_link(), result: Ok(LinkParams { interval: want.interval_max(), latency: want.latency(), timeout: want.timeout() }) });
    if let Some(c) = b.core.state.centrals.links.iter_mut().flatten().find(|c| c.link == link()) {
        c.params = connecting();
    }
    let retimes = |b: &Bench| b.count(|op| matches!(op, Op::UpdateParams(l, _) if *l == link()));
    let before = retimes(&b);
    let until = b.now.0 + 600_000;
    while b.now.0 < until {
        b.refuse = Some(Failure { kind: FailureKind::Unknown, native: 0x41 });
        b.run_to(b.now.0 + 500);
    }
    assert_eq!(retimes(&b) - before, usize::from(REFUSALS), "{:?}", b.ops);
    assert_eq!(b.core.counters.resets, 0);
    assert_eq!(b.core.state.phones.first().map(|l| l.link), Some(phone_link()));
    assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
    b.refuse = None;
    b.feed(Input::IntervalNow(interval_now_ask(8, 8).expect("an ask")));
    assert_eq!(b.last(), Some(Op::UpdateParams(phone_link(), interval_now_ask(8, 8).expect("an ask"))));
}

/// Commands the chip never answers are the chip's failing, whatever link they were for: after
/// [`REFUSALS`] running on a strap's link, the chip is restarted.
#[test]
fn commands_the_chip_never_answers_on_one_link_restart_it() {
    let mut b = Bench::live_as(Power::Battery, &IDLE);
    let landed = LinkParams { interval: live().interval_max(), latency: live().latency(), timeout: live().timeout() };
    b.event(RadioEvent::Params { link: link(), result: Ok(landed) });
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    if let Some(c) = b.core.state.centrals.links.iter_mut().flatten().find(|c| c.link == link()) {
        c.params = connecting();
    }
    let retimes = |b: &Bench| b.count(|op| matches!(op, Op::UpdateParams(l, _) if *l == link()));
    let before = retimes(&b);
    while b.core.counters.resets == 0 && b.now.0 < 600_000 {
        b.refuse = Some(Failure { kind: FailureKind::Timeout, native: 0 });
        b.run_to(b.now.0 + 500);
    }
    assert_eq!(b.core.counters.resets, 1, "{:?}", b.ops);
    assert_eq!(retimes(&b) - before, usize::from(REFUSALS));
}

/// A strap that keeps asking for parameters the chip will not let the core answer is the strap's
/// doing: the chip is not restarted under the phone's link.
#[test]
fn refused_answers_to_a_straps_requests_leave_the_chip_alone() {
    let mut b = Bench::live_as(Power::Battery, &IDLE);
    let landed = LinkParams { interval: live().interval_max(), latency: live().latency(), timeout: live().timeout() };
    b.event(RadioEvent::Params { link: link(), result: Ok(landed) });
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    let range = ParamRange { interval_min: Duration::from_u16(12), interval_max: Duration::from_u16(24), latency: 0, timeout: Duration::from_u16(600) };
    for _ in 0..=REFUSALS {
        b.refuse = Some(Failure { kind: FailureKind::Unknown, native: 0x12 });
        b.event(RadioEvent::PeerParamRequest { link: link(), range });
        b.run_to(b.now.0 + 30_000);
    }
    assert_eq!(b.count(|op| matches!(op, Op::AnswerParamRequest(..))), usize::from(REFUSALS) + 1, "{:?}", b.ops);
    assert_eq!(b.core.counters.resets, 0);
}

/// A re-time the chip takes ends the refusals running: the link's count starts again.
#[test]
fn a_retime_taken_starts_the_links_refusals_again() {
    let mut b = Bench::live_as(Power::Battery, &IDLE);
    let landed = LinkParams { interval: live().interval_max(), latency: live().latency(), timeout: live().timeout() };
    b.event(RadioEvent::Params { link: link(), result: Ok(landed) });
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    let retimes = |b: &Bench| b.count(|op| matches!(op, Op::UpdateParams(l, _) if *l == link()));
    let retime = |b: &mut Bench, refuse: bool| {
        if let Some(c) = b.core.state.centrals.links.iter_mut().flatten().find(|c| c.link == link()) {
            c.params = connecting();
        }
        let before = retimes(b);
        let until = b.now.0 + 120_000;
        while retimes(b) == before && b.now.0 < until {
            b.refuse = refuse.then_some(Failure { kind: FailureKind::Unknown, native: 0x1F });
            b.run_to(b.now.0 + 500);
        }
        b.refuse = None;
        retimes(b) > before
    };
    for _ in 1..REFUSALS {
        assert!(retime(&mut b, true));
    }
    assert!(retime(&mut b, false), "taken");
    b.event(RadioEvent::Params { link: link(), result: Ok(landed) });
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    for _ in 1..REFUSALS {
        assert!(retime(&mut b, true));
    }
    assert!(retime(&mut b, false), "still open: {:?}", b.ops);
}

/// A strap whose service discovery the chip refuses on every link is dropped and sought again by
/// its own machine: the chip is not restarted under the phone's link.
#[test]
fn refused_discoveries_on_a_straps_links_leave_the_chip_alone() {
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    phone_up(&mut b);
    b.event(RadioEvent::Encryption { link: phone_link(), on: Ok(true) });
    let mut links = 0;
    while b.count(|op| matches!(op, Op::Discover(..))) <= usize::from(REFUSALS) && b.now.0 < 600_000 {
        match b.stage() {
            Stage::Seeking { .. } if b.open.iter().any(|(_, op)| matches!(op, Op::Connect(..))) => {
                links += 1;
                b.refuse = Some(Failure { kind: FailureKind::Unknown, native: 0x1F });
                b.connected();
            }
            Stage::Linked { .. } => b.refuse = Some(Failure { kind: FailureKind::Unknown, native: 0x1F }),
            Stage::Dropping { .. } => b.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::REMOTE_USER_TERMINATED_CONN }),
            _ => {}
        }
        b.run_to(b.now.0 + 500);
    }
    assert_eq!(b.count(|op| matches!(op, Op::Discover(..))), usize::from(REFUSALS) + 1, "{:?}", b.ops);
    assert_eq!(b.core.counters.refused, u32::from(REFUSALS) + 1);
    assert!(links > usize::from(REFUSALS));
    assert_eq!(b.core.counters.resets, 0);
    assert_eq!(b.core.state.phones.first().map(|l| l.link), Some(phone_link()));
}

/// A phone encrypted, its link as wanted: nothing else wakes the core when the link settles.
#[test]
fn the_core_wakes_when_the_phone_has_settled() {
    let mut b = Bench { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), open: Vec::new(), ids: 1, refuse: None, next: None };
    b.feed(Input::Goals(Goals { radio_on: true, power: Power::Battery, ..Goals::OFF }));
    b.feed(Input::Started(b.core.state.chip.starting().expect("a start"), Ok(INFO)));
    let want = b.core.phone_want(phone_link()).expect("an ask of the phone");
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([7, 7, 7, 7, 7, 0xC0]) };
    let params = LinkParams { interval: want.interval_max(), latency: want.latency(), timeout: want.timeout() };
    b.event(RadioEvent::LinkUp { link: phone_link(), role: LeConnRole::Peripheral, peer, params: Some(params) });
    b.event(RadioEvent::Encryption { link: phone_link(), on: Ok(true) });
    b.event(RadioEvent::Pairing(PairingEvent { link: phone_link(), step: PairingStep::Complete }));
    b.want(&HEART_RATE);
    let settled = b.core.state.phones.first().map(PhoneLink::settled_at).expect("linked");
    while let Some(n) = b.next.filter(|&n| n <= settled) {
        assert!(n > b.now, "the core asks to wake now, again: {n:?}");
        b.now = n;
        b.feed(Input::Tick);
    }
    assert_eq!(b.when(|op| matches!(op, Op::Connect(..))), [settled.0], "{:?}", b.ops);
}

/// The phone linked and its security request out since 6 s, unanswered, then a strap wanted, with
/// the goals a watch has: a second phone welcome, or not.
fn security_unanswered(beside: bool) -> Bench {
    let mut b = Bench { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), open: Vec::new(), ids: 1, refuse: None, next: None };
    b.feed(Input::Goals(Goals { radio_on: true, power: Power::Cable, phone: PhoneGoal { link: Power::Cable, beside, ..Goals::OFF.phone }, ..Goals::OFF }));
    b.feed(Input::Started(b.core.state.chip.starting().expect("a start"), Ok(INFO)));
    phone_up(&mut b);
    b.run_to(6_000);
    assert!(securing(&b), "{:?}", b.ops);
    b.want(&HEART_RATE);
    b
}

fn securing(b: &Bench) -> bool {
    b.core.pending().into_iter().chain(b.core.passed()).any(|p| p.op == Op::RequestSecurity(phone_link()))
}

/// The request waits on the phone alone: a strap is sought, set up, re-timed and let go beside it.
#[test]
fn a_security_request_on_the_phones_link_holds_no_strap_back() {
    for beside in [false, true] {
        let mut b = security_unanswered(beside);
        assert_eq!(b.when(|op| matches!(op, Op::Connect(..))), [6_000], "{:?}", b.ops);
        assert!(!b.core.state.centrals.settling);
        b.now = Instant(8_000);
        b.connected();
        b.subscribed();
        assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
        assert_eq!(b.when(|op| *op == Op::UpdateParams(link(), live())), [8_000], "{:?}", b.ops);
        b.event(RadioEvent::Params { link: link(), result: Ok(LinkParams { interval: live().interval_max(), latency: live().latency(), timeout: live().timeout() }) });
        b.now = Instant(9_000);
        b.feed(Input::Goals(Goals { peripherals: [None; 3], ..*b.core.goals() }));
        assert_eq!(b.when(|op| op.kind() == OpKind::Disconnect), [9_000], "{:?}", b.ops);
        assert!(securing(&b), "{:?}", b.ops);
        assert_eq!(b.count(|op| matches!(op, Op::UpdateParams(l, _) if *l == phone_link())), 0, "{:?}", b.ops);
    }
}

#[test]
fn an_attempt_beside_a_security_request_is_cancelled_at_its_windows_end() {
    let mut b = security_unanswered(true);
    let end = 6_000 + u64::from(attempt_window(Power::Cable).0);
    b.run_to(end);
    assert_eq!(b.when(|op| *op == Op::CancelConnect), [end], "{:?}", b.ops);
    assert!(matches!(b.stage(), Stage::Backoff { .. }), "{:?}", b.stage());
    assert!(securing(&b), "{:?}", b.ops);
}

/// Each ends by its own outcome or deadline, and the other goes on.
#[test]
fn a_security_request_and_an_attempt_end_apart() {
    let connecting = |b: &Bench| b.core.passed().any(|p| p.op.kind() == OpKind::Connect);
    let pairing = |step| RadioEvent::Pairing(PairingEvent { link: phone_link(), step });
    for e in [RadioEvent::Encryption { link: phone_link(), on: Ok(true) }, pairing(PairingStep::Failed(None)), pairing(PairingStep::TimedOut)] {
        let mut b = security_unanswered(true);
        b.now = Instant(7_000);
        b.event(e);
        assert!(!securing(&b) && connecting(&b), "{e:?}: {:?}", b.core);
        assert!(matches!(b.stage(), Stage::Seeking { .. }), "{e:?}: {:?}", b.stage());
        b.connected();
        assert!(matches!(b.stage(), Stage::Linked { .. }), "{e:?}: {:?}", b.stage());
    }

    let mut b = security_unanswered(true);
    b.end(|op| op.kind() == OpKind::Connect, Err(failure(FailureKind::Timeout)));
    assert!(securing(&b) && !connecting(&b), "{:?}", b.core);

    let mut b = security_unanswered(true);
    b.connected();
    b.subscribed();
    let due = b.when(|op| matches!(op, Op::RequestSecurity(_)))[0] + u64::from((CAPABILITIES.op_deadline)(OpKind::RequestSecurity).0) + 1_000;
    while b.now.0 < due {
        assert!(securing(&b), "{:?}", b.now);
        b.reading(60);
        b.run_to((b.now.0 + 1_000).min(due));
    }
    assert!(!securing(&b));
    assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
}

// --- Found in review ---

/// F1: an accepted ask whose update never comes (a phone whose link already fits sends none).
#[test]
fn an_accepted_ask_with_no_update_holds_attempts_for_a_settle_at_most() {
    let mut b = Bench { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), open: Vec::new(), ids: 1, refuse: None, next: None };
    b.feed(Input::Goals(Goals { radio_on: true, power: Power::Battery, ..Goals::OFF }));
    b.feed(Input::Started(b.core.state.chip.starting().expect("a start"), Ok(INFO)));
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([7, 7, 7, 7, 7, 0xC0]) };
    b.event(RadioEvent::LinkUp { link: phone_link(), role: LeConnRole::Peripheral, peer, params: None });
    b.event(RadioEvent::Encryption { link: phone_link(), on: Ok(true) });
    b.want(&HEART_RATE);
    b.run_to(2_000);
    b.event(RadioEvent::ParamsAnswered { link: phone_link(), accepted: true });
    b.open.retain(|(_, op)| !matches!(op, Op::UpdateParams(..)));
    b.run_to(30_000);
    assert_eq!(b.when(|op| matches!(op, Op::Connect(..))).first(), Some(&(2_000 + u64::from(SETTLE.0))), "{:?}", b.ops);
}

/// F2: a cancelled attempt's late end is not the end of the one after it.
#[test]
fn a_cancelled_attempts_late_end_leaves_the_next_attempt_alone() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    let window = u64::from(attempt_window(Power::Cable).0);
    b.run_to(window);
    assert_eq!(b.last(), Some(Op::CancelConnect));
    b.run_to(window + 5_000);
    assert_eq!(b.count(|op| matches!(op, Op::Connect(..))), 2, "{:?}", b.ops);
    let live = b.core.state.centrals.initiating;
    b.end(|op| matches!(op, Op::Connect(..)), Err(failure(FailureKind::NotConnected)));
    assert!(matches!(b.stage(), Stage::Seeking { .. }), "{:?}", b.stage());
    assert_eq!((b.core.state.centrals.initiating, b.core.state.radio.initiating.is_some()), (live, true));
}

/// F2: a cancelled attempt the driver never ends times nothing else out.
#[test]
fn a_cancelled_attempt_the_driver_never_ends_times_nothing_else_out() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    let window = u64::from(attempt_window(Power::Cable).0);
    b.run_to(window);
    assert_eq!(b.last(), Some(Op::CancelConnect));
    assert!(b.core.passed().all(|p| p.op.kind() != OpKind::Connect), "{:?}", b.core.passed().collect::<Vec<_>>());
    for t in (window..=60_000).step_by(250) {
        let seeking = matches!(b.stage(), Stage::Seeking { .. });
        let before = b.core.counters.timed_out;
        b.run_to(t);
        // A timeout here is only ever an attempt's own, after its window.
        assert!(b.core.counters.timed_out == before || !seeking, "at {t}: {:?}", b.stage());
    }
}

/// F3: a link whose `LinkUp` was lost, found by a resync, is held and closed; the driver knows
/// no peer for it.
#[test]
fn a_central_link_a_resync_finds_is_held_and_closed() {
    use wrist_bluenrg2::snapshot::UNSEEN;
    for initiating in [false, true] {
        let mut b = Bench::new(Power::Battery, &HEART_RATE);
        b.feed(Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
        let mismatches = b.core.counters.audit_mismatches;
        let timed_out = b.core.counters.timed_out;
        b.snapshot(&[LinkStatus { link: link(), role: LeConnRole::Central, peer: UNSEEN, encrypted: None }], initiating);
        assert_eq!(b.core.counters.audit_mismatches, mismatches + 1, "{initiating}");
        assert!(b.core.state.centrals.link(link()).is_some(), "{initiating}");
        assert_eq!(b.core.state.radio.centrals(), 1, "{initiating}");
        // Still initiating: that attempt goes on, its end its own.
        let connects = b.core.passed().filter(|p| p.op.kind() == OpKind::Connect).count();
        // Still initiating, that attempt goes on, its end its own; over, nothing of it is left.
        let still = (b.core.state.radio.initiating.is_some(), b.core.state.centrals.initiating.is_some(), connects);
        assert_eq!(still, if initiating { (true, true, 1) } else { (false, false, 0) }, "{initiating}");
        assert_eq!(b.core.counters.timed_out, timed_out);
        b.run_to(2_000);
        assert!(b.ops.iter().any(|&(_, op)| op == Op::Disconnect(link(), wrist_ble::DisconnectReason::RemoteUserTerminatedConn)), "{initiating}: {:?}", b.ops);
    }
}

/// F3: a link a resync finds for the address a peripheral seeks is that peripheral's.
#[test]
fn a_central_link_a_resync_finds_for_a_sought_address_is_its() {
    let mut b = Bench::new(Power::Battery, &HEART_RATE);
    b.feed(Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    b.snapshot(&[LinkStatus { link: link(), role: LeConnRole::Central, peer: strap(), encrypted: None }], false);
    assert!(matches!(b.stage(), Stage::Linked { link: l, .. } if l == link()), "{:?}", b.stage());
    assert!(matches!(b.last(), Some(Op::Discover(l, _)) if l == link()), "{:?}", b.ops);
}

/// F4: an attempt's window runs from when the chip takes it: a peripheral waiting its turn is
/// never charged a failure it was not given the chance to have.
#[test]
fn a_peripheral_waiting_its_turn_fails_only_attempts_it_made() {
    let addr = |n: u8| PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([n, 0x61, 0x62, 0x63, 0x64, 0x65]) };
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    let want = |n: u8, priority: u8| Some(Want { profile: &HEART_RATE, peer: addr(n), priority });
    let g = Goals { peripherals: [Some(Want { profile: &HEART_RATE, peer: strap(), priority: 0 }), want(2, 1), want(3, 2)], ..*b.core.goals() };
    b.feed(Input::Goals(g));
    let window = u64::from(attempt_window(Power::Cable).0);
    let mut failures = [0usize; 3];
    let mut was = [Stage::Off; 3];
    let mut at = 0;
    while at < 240_000 {
        at += 100;
        b.run_to(at);
        for k in 0..3 {
            let p = b.core.state.peers[k].expect("wanted");
            if matches!(p.machine.stage, Stage::Backoff { .. }) && matches!(was[k], Stage::Seeking { .. }) {
                failures[k] += 1;
                let made = b.when(|op| matches!(op, Op::Connect(peer, _) if *peer == p.want.peer));
                // The attempt that failed went out a whole window before.
                assert!(made.last().is_some_and(|&t| t + window <= at), "{k} failed at {at} with its attempts at {made:?}");
            }
            was[k] = p.machine.stage;
        }
    }
    for (k, f) in failures.iter().enumerate() {
        let peer = b.core.state.peers[k].expect("wanted").want.peer;
        let made = b.count(|op| matches!(op, Op::Connect(p, _) if *p == peer));
        assert!(*f <= made, "{k}: {f} failures for {made} attempts");
        assert!(made > 0, "{k} never tried");
    }
}

/// N1: a link that comes up ends its attempt as well as a `Done` would, so the attempts refused
/// before it do not hold the next one back.
#[test]
fn a_link_that_comes_up_clears_the_failures_before_it() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    b.end(|op| matches!(op, Op::Connect(..)), Err(failure(FailureKind::Timeout)));
    // Refused at submit, five times over: the chip's refusals, not the peer's failures.
    let mut at = b.now.0;
    for _ in 0..5 {
        let before = b.count(|op| matches!(op, Op::Connect(..)));
        while b.count(|op| matches!(op, Op::Connect(..))) == before {
            assert!(at < 600_000, "no connection asked again: {:?}", b.ops);
            b.refuse = Some(failure(FailureKind::Busy));
            at += 100;
            b.run_to(at);
        }
    }
    b.refuse = None;
    while b.open.iter().all(|(_, op)| op.kind() != OpKind::Connect) {
        assert!(at < 600_000, "no connection asked again: {:?}", b.ops);
        at += 100;
        b.run_to(at);
    }
    b.connected();
    // Refused once more as the link drops, the first since the link: waited for as a first.
    b.refuse = Some(failure(FailureKind::Busy));
    b.event(RadioEvent::LinkDown { link: link(), reason: wrist_ble::Reason::REMOTE_USER_TERMINATED_CONN });
    let failed = b.now.0;
    assert!(b.refuse.is_none(), "the reconnect was asked and refused");
    b.run_to(failed + 30_000);
    let again: Vec<_> = b.when(|op| matches!(op, Op::Connect(..))).into_iter().filter(|&t| t > failed).collect();
    assert!(again.first().is_some_and(|&t| t < failed + 5_000), "{again:?} after {failed}");
}

// --- Scans ---

fn bare(power: Power) -> Bench {
    let mut b = Bench { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), open: Vec::new(), ids: 1, refuse: None, next: None };
    b.feed(Input::Goals(Goals { radio_on: true, power, phone: PhoneGoal { link: power, ..Goals::OFF.phone }, ..Goals::OFF }));
    b.feed(Input::Started(b.core.state.chip.starting().expect("a start"), Ok(INFO)));
    b
}

const SCAN: ScanGoal = ScanGoal { duration: wrist_ble::Millis::secs(5), duty: wrist_ble::ScanDuty::new(160, 96).unwrap() };

fn scan_params(g: ScanGoal) -> ScanParams {
    ScanParams { duty: g.duty, active: true, duration: g.duration }
}

impl Bench {
    fn scan(&mut self, scan: Option<ScanGoal>) {
        let g = Goals { scan, ..*self.core.goals() };
        self.feed(Input::Goals(g));
    }

    fn scans(&self) -> Vec<(u64, Op)> {
        self.ops.iter().copied().filter(|(_, op)| matches!(op, Op::Scan(_))).collect()
    }
}

/// A scan wanted runs beside advertising for its time, then the core ends it, once.
#[test]
fn a_wanted_scan_runs_for_its_time_beside_advertising() {
    let mut b = bare(Power::Cable);
    b.run_to(1_000);
    assert!(b.core.state.radio.advertising.is_some());
    b.scan(Some(SCAN));
    assert_eq!(b.scans(), [(1_000, Op::Scan(Some(scan_params(SCAN))))]);
    assert_eq!(b.core.target().scan, Verdict::Fits);
    b.run_to(20_000);
    assert_eq!(b.scans(), [(1_000, Op::Scan(Some(scan_params(SCAN)))), (6_000, Op::Scan(None))], "{:?}", b.ops);
    assert!(b.core.state.radio.advertising.is_some() && b.core.state.radio.scanning.is_none());
    // The same scan wanted again after it is let go runs again.
    b.scan(None);
    b.scan(Some(SCAN));
    assert_eq!(b.scans().len(), 3, "{:?}", b.ops);
}

/// A scan still wanted at its time ends then, on battery too, and is not run again: the strap
/// picker's scan stops without the picker being left.
#[test]
fn a_scan_still_wanted_ends_at_its_time_on_battery() {
    let picker = ScanGoal { duration: wrist_ble::Millis::secs(10), ..SCAN };
    let mut b = bare(Power::Battery);
    b.run_to(1_000);
    b.scan(Some(picker));
    assert_eq!(b.scans(), [(1_000, Op::Scan(Some(scan_params(picker))))]);
    b.run_to(3_600_000);
    assert_eq!(b.scans(), [(1_000, Op::Scan(Some(scan_params(picker)))), (11_000, Op::Scan(None))], "{:?}", b.ops);
    assert_eq!(b.core.state.radio.scanning, None);
    assert_eq!(b.core.target().scan, Verdict::NotWanted);
    assert!(b.core.goals().scan.is_some(), "still wanted: only its time ended it");
}

/// The chip's own end of a scan ends it: no stop and no second start.
#[test]
fn the_chips_end_of_a_scan_ends_it() {
    let mut b = bare(Power::Cable);
    b.scan(Some(SCAN));
    b.now = Instant(3_000);
    b.event(RadioEvent::ScanDone);
    b.run_to(20_000);
    assert_eq!(b.scans().len(), 1, "{:?}", b.ops);
    assert_eq!(b.core.state.radio.scanning, None);
}

/// The chip's end of a scan the core stopped is nothing more: the next scan runs on.
#[test]
fn the_end_of_a_scan_the_core_stopped_ends_no_other() {
    let mut b = bare(Power::Cable);
    b.scan(Some(SCAN));
    b.run_to(6_000);
    assert_eq!(b.last(), Some(Op::Scan(None)));
    b.scan(None);
    b.scan(Some(SCAN));
    assert_eq!(b.last(), Some(Op::Scan(Some(scan_params(SCAN)))));
    b.event(RadioEvent::ScanDone);
    assert!(b.core.state.radio.scanning.is_some(), "the stopped scan's end took the next");
    b.run_to(9_000);
    assert_eq!(b.scans().len(), 3, "{:?}", b.ops);
}

/// A stop the chip refuses finds the scan over: no divergence, nothing quarantined, no restart.
#[test]
fn a_refused_stop_finds_the_scan_over() {
    let mut b = bare(Power::Cable);
    b.scan(Some(SCAN));
    b.refuse = Some(Failure { kind: FailureKind::ModeExclusion, native: 0x0C });
    b.run_to(6_000);
    assert_eq!(b.last(), Some(Op::Scan(None)));
    assert_eq!((b.core.counters.divergences, b.core.counters.resets), (0, 0));
    assert_eq!(b.core.state.radio.scanning, None);
    b.run_to(20_000);
    assert_eq!(b.scans().len(), 2, "{:?}", b.ops);
}

/// A scan the chip runs that the core has no record of is a mismatch, and stopped; one the core
/// records that the chip has ended is a mismatch too; one whose stop is owed its end is neither.
#[test]
fn an_unrecorded_scan_is_a_mismatch_and_stopped() {
    let mut b = bare(Power::Cable);
    b.run_to(1_000);
    let mut s = Snapshot { at: b.now, links: [None; MAX_LINKS], advertising: true, scanning: true, initiating: false, anchor: None };
    b.resync(s);
    assert_eq!(b.core.counters.audit_mismatches, 1);
    assert_eq!(b.scans(), [(1_000, Op::Scan(None))], "{:?}", b.ops);
    b.event(RadioEvent::ScanDone);
    b.scan(Some(SCAN));
    s.scanning = false;
    b.resync(s);
    assert_eq!(b.core.counters.audit_mismatches, 2);
    assert_eq!(b.core.state.radio.scanning, None);
    let mut b = bare(Power::Cable);
    b.scan(Some(SCAN));
    b.run_to(5_000);
    assert_eq!(b.last(), Some(Op::Scan(None)));
    s.scanning = true;
    b.resync(s);
    assert_eq!(b.core.counters.audit_mismatches, 0);
    assert_eq!(b.scans().len(), 2, "{:?}", b.ops);
}

/// I6: no scan starts while the phone's link settles.
#[test]
fn a_scan_waits_for_the_phone_to_settle() {
    let mut b = bare(Power::Cable);
    b.now = Instant(1_000);
    phone_up(&mut b);
    b.scan(Some(SCAN));
    assert_eq!(b.scans(), []);
    assert_eq!(b.core.target().scan, Verdict::Fits, "waiting, not refused");
    b.run_to(10_000);
    let settled = 1_000 + u64::from(SETTLE.0);
    assert_eq!(b.scans().first().map(|&(at, _)| at), Some(settled), "{:?}", b.ops);
}

/// A scan cancels an initiation, holds new ones while it runs, and they start again after it.
#[test]
fn a_scan_holds_the_initiations() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    assert!(matches!(b.last(), Some(Op::Connect(..))), "{:?}", b.ops);
    b.now = Instant(500);
    b.scan(Some(SCAN));
    assert!(b.ops.iter().any(|&(at, op)| at == 500 && op == Op::CancelConnect), "{:?}", b.ops);
    assert_eq!(b.last(), Some(Op::Scan(Some(scan_params(SCAN)))), "{:?}", b.ops);
    b.run_to(5_400);
    assert!(b.when(|op| matches!(op, Op::Connect(..))).iter().all(|&t| t < 500), "{:?}", b.ops);
    b.run_to(30_000);
    assert!(b.when(|op| matches!(op, Op::Connect(..))).iter().any(|&t| t >= 5_500), "{:?}", b.ops);
}

/// A link a resync finds encrypted is not asked to be secured again.
#[test]
fn an_encrypted_link_a_resync_finds_is_not_secured_again() {
    let mut b = Bench::new(Power::Battery, &HR_ENCRYPTED);
    b.feed(Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    b.snapshot(&[LinkStatus { link: link(), role: LeConnRole::Central, peer: strap(), encrypted: Some(true) }], false);
    assert!(matches!(b.stage(), Stage::Linked { phase: Phase::Discovering, .. }), "{:?}", b.stage());
    assert_eq!(b.count(|op| matches!(op, Op::RequestSecurity(_))), 0, "{:?}", b.ops);
}

/// The chip's period divides every link's interval, a link's the model had no room for too.
#[test]
fn a_link_the_model_would_refuse_shortens_the_period() {
    let mut b = bare(Power::Battery);
    assert_eq!(b.core.state.radio.time_base(), Some(Micros(1_027_500)));
    b.snapshot(&[LinkStatus { link: link(), role: LeConnRole::Central, peer: strap(), encrypted: None }], false);
    assert_eq!(b.core.state.radio.time_base(), Some(Micros(50_000)));
    b.lose();
    assert!(b.core.state.radio.advertising.is_some());
    assert_eq!(b.core.state.radio.time_base(), Some(Micros(50_000)), "advertising runs on in it");
}

/// Advertising a phone's link ended leaves no period for what starts next.
#[test]
fn a_phones_link_ends_the_period_advertising_had() {
    let mut b = bare(Power::Battery);
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([7; 6]) };
    b.event(RadioEvent::LinkUp { link: phone_link(), role: LeConnRole::Peripheral, peer, params: None });
    assert_eq!(b.core.state.radio.base, None);
}

/// A scan keeps the period of the advertising it began beside, so it makes way for advertising that
/// does not fit that period.
#[test]
fn a_scan_makes_way_for_advertising_it_would_have_refused() {
    let mut b = bare(Power::Cable);
    b.scan(Some(SCAN));
    let before = b.ops.len();
    b.want(&HEART_RATE);
    let ops: Vec<Op> = b.ops[before..].iter().map(|&(_, op)| op).collect();
    let [Op::Advertise(None), Op::Scan(None), Op::Advertise(Some(p)), Op::Scan(Some(_))] = ops[..] else { panic!("{ops:?}") };
    assert_eq!(p.interval.min().as_u16(), 792);
}

/// A stop the chip never took leaves the scan running: no initiation follows into it.
#[test]
fn a_stop_not_taken_leaves_the_scan_running() {
    let mut b = bare(Power::Cable);
    b.scan(Some(SCAN));
    b.want(&HEART_RATE);
    b.refuse = Some(Failure { kind: FailureKind::NotTaken, native: 0 });
    b.run_to(5_000);
    assert_eq!(b.last(), Some(Op::Scan(None)));
    assert!(b.core.state.radio.scanning.is_some(), "the chip still scans");
    assert!(b.when(|op| matches!(op, Op::Connect(..))).is_empty(), "{:?}", b.ops);
    b.run_to(8_000);
    assert_eq!(b.when(|op| *op == Op::Scan(None)).iter().filter(|&&t| t > 0).count(), 2, "the stop asked again: {:?}", b.ops);
    assert!(b.when(|op| matches!(op, Op::Connect(..))).iter().all(|&t| t >= 6_000), "{:?}", b.ops);
}

/// A stop whose end the chip reports before it answers the stop owes nothing: the next scan's
/// own end is its end.
#[test]
fn a_stops_end_before_its_answer_owes_nothing() {
    let mut b = bare(Power::Cable);
    b.scan(Some(SCAN));
    b.now = Instant(5_000);
    let out = b.core.step(b.now, Input::Tick);
    assert_eq!(out.op, Some(Op::Scan(None)));
    b.core.step(b.now, Input::Radio(RadioEvent::ScanDone));
    b.core.step(b.now, Input::Submitted(Ok(OpId(99))));
    b.core.step(b.now, Input::Radio(RadioEvent::Done(OpId(99), Ok(Outcome::Done))));
    b.scan(None);
    b.now = Instant(10_000);
    b.scan(Some(SCAN));
    assert_eq!(b.last(), Some(Op::Scan(Some(scan_params(SCAN)))));
    b.now = Instant(12_000);
    b.event(RadioEvent::ScanDone);
    assert_eq!(b.core.state.radio.scanning, None, "the chip's end of the second scan was swallowed");
}

/// An attempt a scan cancels is withdrawn: its window does not run out as a failure meanwhile.
#[test]
fn an_attempt_a_scan_cancels_is_not_failed() {
    let mut b = Bench::new(Power::Cable, &HEART_RATE);
    b.now = Instant(500);
    b.scan(Some(ScanGoal { duration: wrist_ble::Millis::secs(10), ..SCAN }));
    b.run_to(10_400);
    assert!(matches!(b.stage(), Stage::Seeking { .. }), "{:?}", b.stage());
    assert_eq!(b.core.state.peers[0].unwrap().machine.attempts, 1);
}

/// A stop refused for a reason other than there being no scan asks whether the chip scans.
#[test]
fn a_stop_refused_otherwise_asks_for_a_snapshot() {
    let mut b = bare(Power::Cable);
    b.scan(Some(SCAN));
    b.want(&HEART_RATE);
    b.now = Instant(5_000);
    let out = b.core.step(b.now, Input::Tick);
    assert_eq!(out.op, Some(Op::Scan(None)));
    let out = b.core.step(b.now, Input::Submitted(Err(Failure { kind: FailureKind::Unknown, native: 0x41 })));
    assert!(out.snapshot, "{out:?}");
    b.snapshot(&[], false);
    assert_eq!(b.core.state.radio.scanning, None);
    b.run_to(20_000);
    assert!(!b.when(|op| matches!(op, Op::Connect(..))).is_empty(), "{:?}", b.ops);
}

/// A scan the chip lost, to a restart or with events a resync found gone, is over: it is not run again.
#[test]
fn a_scan_lost_with_the_chip_or_its_events_is_not_run_again() {
    let mut b = bare(Power::Cable);
    b.scan(Some(SCAN));
    b.now = Instant(1_000);
    b.feed(Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    b.snapshot(&[], false);
    b.run_to(4_000);
    assert_eq!(b.scans().len(), 1, "{:?}", b.ops);
    assert_eq!(b.core.target().scan, Verdict::NotWanted);

    let mut b = bare(Power::Cable);
    b.scan(Some(SCAN));
    b.now = Instant(1_000);
    b.feed(Input::Radio(RadioEvent::ChipReset(wrist_ble::ResetCause::Watchdog)));
    let id = b.core.state.chip.starting().expect("a restart");
    b.feed(Input::Started(id, Ok(INFO)));
    b.run_to(4_000);
    assert_eq!(b.scans().len(), 1, "{:?}", b.ops);
}

// --- Advertising in turns beside a chosen peripheral ---

const ROUND: u64 = TO_ONE.0 as u64 + TO_ALL.0 as u64;
const REPAID: u64 = CONNECT_REFILL.0 as u64;

fn directed(op: &Op) -> bool {
    matches!(op, Op::Advertise(Some(AdvParams { admits: Some(Admits::One(_)), .. })))
}

impl Bench {
    /// Live, re-timed, and its connection repaid.
    fn repaid(power: Power) -> Self {
        let mut b = Self::live(power);
        b.end(|op| matches!(op, Op::UpdateParams(..)), Ok(Outcome::Done));
        b.read_to(REPAID);
        b
    }

    fn workout(&mut self, on: bool) {
        self.feed(Input::Goals(Goals { workout: on, ..*self.core.goals() }));
    }

    /// A bonded phone links, encrypts and leaves; when it left.
    fn phone_visits(&mut self) -> u64 {
        let phone = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([7, 9, 9, 9, 9, 0x40]) };
        self.feed(Input::Bonds { kept: 1 });
        self.event(RadioEvent::LinkUp { link: phone_link(), role: LeConnRole::Peripheral, peer: phone, params: None });
        self.event(RadioEvent::Encryption { link: phone_link(), on: Ok(true) });
        self.run_to(self.now.0 + 5_000);
        self.ops.clear();
        self.open.clear();
        self.event(RadioEvent::LinkDown { link: phone_link(), reason: wrist_ble::Reason::REMOTE_USER_TERMINATED_CONN });
        self.now.0
    }

    /// Runs to `ms`, the strap sending readings while it is live.
    fn read_to(&mut self, ms: u64) {
        while self.now.0 < ms {
            self.run_to(ms.min(self.now.0 + 1_000));
            if let Stage::Live { .. } = self.stage() {
                self.reading(60);
            }
        }
    }
}

/// From `left` on, the turns start on time at an interval of `slots`, and nothing else is asked.
fn takes_turns(b: &mut Bench, left: u64, slots: u16) {
    b.read_to(left + 3 * ROUND - 1);
    let started: Vec<(u64, bool)> = b.ops.iter().filter_map(|(at, op)| match op {
        Op::Advertise(Some(a)) => {
            assert_eq!((a.interval.min().as_u16(), a.bonded_only()), (slots, true));
            Some((at - left, directed(op)))
        }
        _ => None,
    }).collect();
    let one = u64::from(TO_ONE.0);
    assert_eq!(started, [(0, true), (one, false), (ROUND, true), (ROUND + one, false), (2 * ROUND, true), (2 * ROUND + one, false)]);
    assert_eq!(b.count(|op| !matches!(op, Op::Advertise(_))), 0, "{:?}", b.ops);
    assert_eq!((b.core.counters.refused, b.core.counters.divergences), (0, 0));
}

#[test]
fn a_stopped_peripheral_leaves_the_turns_as_with_none_chosen() {
    for (power, slots) in [(Power::Cable, MENU.advertising[0]), (Power::Battery, MENU.advertising[2])].map(|(p, c)| (p, c.params.min().as_u16())) {
        for workout in [false, true] {
            let mut b = Bench::new(power, &HEART_RATE);
            while !matches!(b.stage(), Stage::Stopped(_)) {
                assert!(b.now.0 < 2 * u64::from(GIVE_UP.0), "{:?}", b.stage());
                b.run_to(b.now.0 + 1_000);
            }
            b.workout(workout);
            let left = b.phone_visits();
            takes_turns(&mut b, left, slots);
        }
    }
}

#[test]
fn a_live_peripheral_keeps_its_link_through_the_turns() {
    for (power, slots) in [(Power::Cable, 792), (Power::Battery, 1_592)] {
        let mut b = Bench::repaid(power);
        let left = b.phone_visits();
        takes_turns(&mut b, left, slots);
        assert!(matches!(b.stage(), Stage::Live { .. }), "{:?}", b.stage());
    }
}

/// A link that keeps dropping is not worked beside: the turns wait for its connection to be repaid.
#[test]
fn a_link_just_made_waits_for_the_turns() {
    let mut b = Bench::repaid(Power::Battery);
    let left = b.phone_visits();
    b.read_to(left + ROUND + 4_000);
    b.ops.clear();
    b.lose();
    let repaid = b.now.0 + REPAID;
    b.found_quietly();
    b.subscribed();
    b.end(|op| matches!(op, Op::UpdateParams(..)), Ok(Outcome::Done));
    b.read_to(repaid - 1);
    assert_eq!((b.count(directed), b.core.takes_turns(b.now), b.next), (0, false, Some(Instant(repaid))), "{:?}", b.ops);
    b.read_to(repaid + ROUND);
    assert!(b.core.takes_turns(b.now) && b.count(directed) > 0, "{:?}", b.ops);
}

/// Each turn starts advertising anew, which a workout's readings are spared.
#[test]
fn a_workout_takes_no_turns_beside_a_live_peripheral() {
    let mut b = Bench::repaid(Power::Battery);
    b.workout(true);
    let left = b.phone_visits();
    b.read_to(left + 3 * ROUND);
    assert_eq!(b.count(directed), 0, "{:?}", b.ops);
    b.workout(false);
    b.read_to(left + 4 * ROUND);
    assert!(b.count(directed) > 0);
    b.workout(true);
    assert!(!b.core.state.radio.advertising.is_some_and(|a| matches!(a.admits, Some(Admits::One(_)))));
}

/// The step that ends the phone's turn seeks the peripheral too.
#[test]
fn a_link_lost_in_a_turn_ends_the_turns_until_it_is_live() {
    for power in [Power::Cable, Power::Battery] {
        let mut b = Bench::repaid(power);
        let left = b.phone_visits();
        b.read_to(left + ROUND + 4_000);
        assert!(b.core.takes_turns(b.now) && b.last().is_some_and(|op| directed(&op)));
        b.ops.clear();
        b.lose();
        let now = b.now.0;
        let at = |i: usize| b.ops.get(i).copied();
        assert_eq!(at(0), Some((now, Op::Advertise(None))));
        assert!(matches!(at(1), Some((t, Op::Advertise(Some(a)))) if t == now && a.filters()), "{:?}", b.ops);
        assert!(matches!(at(2), Some((t, Op::Connect(p, _))) if t == now && p == strap()), "{:?}", b.ops);
        b.run_to(now + 3 * ROUND);
        b.found_quietly();
        assert_eq!(b.count(directed), 0, "{:?}", b.ops);
        b.subscribed();
        b.read_to(b.now.0 + 6 * REPAID);
        assert!(b.count(directed) > 0, "{:?}", b.ops);
    }
}

impl Bench {
    /// Links at the next attempt to connect, and is left with nothing set up for a while.
    fn found_quietly(&mut self) {
        while !self.open.iter().any(|(_, op)| matches!(op, Op::Connect(..))) {
            self.run_to(self.now.0 + 500);
        }
        self.connected();
        let up = self.now.0;
        self.run_to(up + 5_000);
        assert!(matches!(self.stage(), Stage::Linked { .. }), "{:?}", self.stage());
    }
}

#[test]
fn directed_advertising_refused_beside_a_live_peripheral_leaves_its_link() {
    for kind in [FailureKind::Busy, FailureKind::ModeExclusion, FailureKind::Schedule(SchedKind::LengthFailed), FailureKind::Unknown] {
        let mut b = Bench::repaid(Power::Battery);
        let left = b.phone_visits();
        b.read_to(left + ROUND - 1);
        b.now = Instant(left + ROUND);
        let id = OpId(u16::MAX);
        assert_eq!(b.core.step(b.now, Input::Tick).op, Some(Op::Advertise(None)));
        b.core.step(b.now, Input::Submitted(Ok(id)));
        assert!(b.core.step(b.now, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done)))).op.is_some_and(|op| directed(&op)));
        b.ops.clear();
        b.feed(Input::Submitted(Err(failure(kind))));
        b.read_to(left + 4 * ROUND);
        assert_eq!(b.count(directed), 0, "{kind:?}: {:?}", b.ops);
        assert!(b.core.state.radio.advertising.is_some_and(|a| a.filters()), "{kind:?}");
        assert!(matches!(b.stage(), Stage::Live { .. }), "{kind:?}: {:?}", b.stage());
        assert_eq!((b.count(|op| !matches!(op, Op::Advertise(_))), b.core.counters.resets), (0, 0), "{kind:?}: {:?}", b.ops);
    }
}
