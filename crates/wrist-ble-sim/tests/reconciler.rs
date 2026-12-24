//! The reconciler's rules for what goes out past an operation on air, asking the phone,
//! and a chip that keeps saying busy.

use wrist_ble::{
    AddrKind, BdAddr, ConnHandle, Duration, Failure, FailureKind, Instant, LeConnRole, LinkParams, Op, OpId, Outcome, PeerAddr,
    RadioEvent, Snapshot, Reason, MAX_LINKS,
};
use wrist_ble::Lost;
use wrist_ble::policy::engine::{Core, Input, Omitted, Outputs, ASKS_PER_WANT, BUSY_BUDGET};
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power};
use wrist_ble::policy::phone::SETTLE;
use wrist_bluenrg2::INFO;
use wrist_bluenrg2::shadow::menu::{interval_now_ask, MENU};
use wrist_bluenrg2::{Scheduler, CAPABILITIES};

fn link() -> ConnHandle {
    ConnHandle::new(0x801)
}

/// A second phone's link.
fn other() -> ConnHandle {
    ConnHandle::new(0x802)
}

/// What `BlueZ` opens a link with: 30 ms, no latency.
const OPENED: LinkParams = LinkParams { interval: Duration::from_u16(24), latency: 0, timeout: Duration::from_u16(500) };
/// The battery ask, as a phone that takes it reports it.
const BATTERY: LinkParams = LinkParams { interval: Duration::from_u16(156), latency: 4, timeout: Duration::from_u16(600) };
/// A phone's own parameters after it moves off the watch's ask, or answers with its own.
const OWN: LinkParams = LinkParams { interval: Duration::from_u16(36), latency: 0, timeout: Duration::from_u16(500) };
/// What macOS opens a link with (`fixtures/traces/mac-*.log`).
const MAC: LinkParams = LinkParams { interval: Duration::from_u16(24), latency: 0, timeout: Duration::from_u16(72) };
/// What Android 17 opens a link with (`fixtures/traces/android17-*.log`).
const ANDROID_17: LinkParams = LinkParams { interval: Duration::from_u16(15), latency: 0, timeout: Duration::from_u16(500) };
/// Where Android 17 moves that link by itself.
const ANDROID_17_OWN: LinkParams = LinkParams { interval: Duration::from_u16(39), latency: 0, timeout: Duration::from_u16(500) };

fn phone() -> PeerAddr {
    PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([9, 9, 9, 9, 9, 0xC0]) }
}

/// A core driven by hand: every operation is answered as the test says.
struct Bench {
    core: Core<'static>,
    now: Instant,
    id: u16,
    /// The operation last asked for, not yet answered.
    asked: Option<Op>,
}

impl Bench {
    /// The radio on with `goals`, up, and advertising.
    fn new(goals: Goals) -> Self {
        let mut b = Self { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), id: 0, asked: None };
        b.feed(Input::Goals(goals));
        let start = b.core.state.chip.starting().expect("a start");
        b.feed(Input::Started(start, Ok(INFO)));
        let id = b.accept();
        b.feed(Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
        b
    }

    fn feed(&mut self, input: Input) -> Outputs {
        let out = self.core.step(self.now, input);
        if out.op.is_some() {
            self.asked = out.op;
        }
        out
    }

    fn at(&mut self, ms: u64, input: Input) -> Outputs {
        self.now = Instant(ms);
        self.feed(input)
    }

    /// The operation asked for, accepted.
    fn accept(&mut self) -> OpId {
        assert!(self.asked.take().is_some(), "nothing asked for");
        self.id += 1;
        let id = OpId(self.id);
        self.feed(Input::Submitted(Ok(id)));
        id
    }

    fn refuse(&mut self, kind: FailureKind) -> Outputs {
        assert!(self.asked.take().is_some(), "nothing asked for");
        self.feed(Input::Submitted(Err(Failure { kind, native: 0x0C })))
    }

    /// Ticks until `until`, at the times the core asks to run; the operations asked for meanwhile,
    /// each accepted.
    fn run_to(&mut self, until: u64) -> Vec<Op> {
        let mut ops = Vec::new();
        loop {
            if let Some(op) = self.asked {
                ops.push(op);
                self.accept();
            }
            let next = self.core.step(self.now, Input::Tick).next.map_or(until, |t| t.0.min(until));
            if next <= self.now.0 && next == until {
                break;
            }
            self.at(next.max(self.now.0 + 1).min(until), Input::Tick);
            if self.now.0 >= until {
                if let Some(op) = self.asked {
                    ops.push(op);
                    self.accept();
                }
                break;
            }
        }
        ops
    }

    /// Ticks at the times the core asks to run until it asks for something, or `until`.
    fn tick_until_asked(&mut self, until: u64) {
        while self.asked.is_none() && self.now.0 < until {
            let next = self.core.step(self.now, Input::Tick).next.map_or(until, |t| t.0.clamp(self.now.0 + 1, until));
            self.at(next, Input::Tick);
        }
    }

    fn phone_up(&mut self, ms: u64) {
        self.phone_up_at(ms, OPENED);
    }

    fn phone_up_at(&mut self, ms: u64, params: LinkParams) {
        self.at(ms, Input::Radio(RadioEvent::LinkUp { link: link(), role: LeConnRole::Peripheral, peer: phone(), params: Some(params) }));
    }

    fn encrypted(&mut self, ms: u64) -> Outputs {
        self.at(ms, Input::Radio(RadioEvent::Encryption { link: link(), on: Ok(true) }))
    }

    fn params(&mut self, ms: u64, p: LinkParams) -> Outputs {
        self.at(ms, Input::Radio(RadioEvent::Params { link: link(), result: Ok(p) }))
    }

    /// The central's acceptance of the ask on air, then its update to `p`.
    fn granted(&mut self, ms: u64, p: LinkParams) -> Outputs {
        self.at(ms, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: true }));
        self.params(ms, p)
    }
}

fn battery() -> Goals {
    Goals { radio_on: true, power: Power::Battery, ..Goals::OFF }
}

fn cable() -> Goals {
    Goals { radio_on: true, power: Power::Cable, phone: PhoneGoal { link: Power::Cable, ..Goals::OFF.phone }, ..Goals::OFF }
}

fn asks(ops: &[Op]) -> usize {
    ops.iter().filter(|op| matches!(op, Op::UpdateParams(..))).count()
}

/// An encrypted battery link, asked for the battery's parameters once.
fn asked_on_battery() -> Bench {
    let mut b = Bench::new(battery());
    b.phone_up(1_000);
    let out = b.at(1_300, Input::Radio(RadioEvent::Encryption { link: link(), on: Ok(true) }));
    assert!(matches!(out.op, Some(Op::UpdateParams(l, _)) if l == link()), "{out:?}");
    b
}

/// The chip's two key-missing outcomes reach the user: the phone to forget this device, or its
/// bond lost.
#[test]
fn a_missing_key_is_told() {
    use wrist_ble::{PairingEvent, PairingStep};
    use wrist_ble::policy::engine::Tell;
    for (step, tell) in [(PairingStep::LocalKeyMissing, Tell::OldKey(phone())), (PairingStep::PeerKeyMissing, Tell::BondLost(phone()))] {
        let mut b = Bench::new(battery());
        b.phone_up(1_000);
        let out = b.at(1_200, Input::Radio(RadioEvent::Pairing(PairingEvent { link: link(), step })));
        assert_eq!(out.tell, [Some(tell), None], "{step:?}");
    }
}

/// The chip completes a pairing for kept keys too, before the encryption rather than after it
/// (HARDWARE.md, `GAP_PAIRING_COMPLETE`).
#[test]
fn a_new_pairing_and_kept_keys_are_told_apart() {
    use wrist_ble::{PairingEvent, PairingStep};
    use wrist_ble::policy::engine::Tell;
    let encrypted = Input::Radio(RadioEvent::Encryption { link: link(), on: Ok(true) });
    let complete = Input::Radio(RadioEvent::Pairing(PairingEvent { link: link(), step: PairingStep::Complete }));
    for (order, told) in [([complete, encrypted], [Some(Tell::KeptKeys(phone())), None]), ([encrypted, complete], [None, Some(Tell::Paired(phone()))])] {
        let mut b = Bench::new(battery());
        b.phone_up(1_000);
        let tells = [b.at(1_300, order[0]).tell, b.at(1_303, order[1]).tell];
        assert_eq!(tells, told.map(|t| [t, None]));
    }
}

/// The core's rules for leaving an ask out, as the shadow reads them: no link, a link not yet open
/// to asks or pairing, a link that already fits, and an ask already made that may not go again yet.
#[test]
fn an_ask_is_left_out_by_the_cores_rules() {
    use wrist_ble::{ConnParams, PairingEvent, PairingStep};
    use wrist_ble::policy::engine::Omitted;
    let fits = ConnParams::new(OPENED.interval.as_u16(), OPENED.interval.as_u16(), OPENED.latency, OPENED.timeout.as_u16(), 4).unwrap();
    let other = ConnParams::new(OPENED.interval.as_u16(), OPENED.interval.as_u16(), OPENED.latency + 1, OPENED.timeout.as_u16(), 4).unwrap();
    let mut b = Bench::new(battery());
    assert_eq!(b.core.omits_ask(link(), &fits), None, "no link");
    b.phone_up(1_000);
    assert_eq!(b.core.omits_ask(link(), &other), Some(Omitted::NotOpen));
    b.encrypted(1_100);
    assert_eq!((b.core.omits_ask(link(), &fits), b.core.omits_ask(link(), &other)), (Some(Omitted::Fits), None));
    b.at(1_200, Input::Radio(RadioEvent::Pairing(PairingEvent { link: link(), step: PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(1)) })));
    assert_eq!(b.core.omits_ask(link(), &other), Some(Omitted::NotOpen), "pairing");
    let mut b = Bench::new(cable());
    b.phone_up(1_000);
    b.encrypted(1_100);
    let now = interval_now_ask(6, 6).unwrap();
    assert_eq!(b.at(1_150, Input::IntervalNow(now)).op, Some(Op::UpdateParams(link(), now)));
    b.accept();
    let driver = ConnParams::new(6, 6, 0, 500, 1).unwrap();
    assert_eq!(b.core.omits_ask(link(), &driver), Some(Omitted::Asked), "the core's own ask, made");
    b.at(1_180, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: false }));
    assert_eq!(b.core.omits_ask(link(), &driver), Some(Omitted::Asked), "refused, the same ask again");
    let mut b = Bench::new(cable());
    b.phone_up(1_000);
    b.encrypted(1_100);
    assert!(b.at(1_150, Input::IntervalNow(now)).op.is_some());
    b.refuse(FailureKind::ModeExclusion);
    assert_eq!(b.at(1_160, Input::IntervalNow(interval_now_ask(8, 8).unwrap())).op, None, "backing off");
    assert_eq!(b.core.omits_ask(link(), &driver), None, "a want since replaced");
    let mut b = Bench::new(battery());
    b.phone_up(1_000);
    let Some(Op::UpdateParams(_, menu)) = b.encrypted(1_100).op else { panic!("the menu's ask") };
    b.accept();
    b.at(1_180, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: false }));
    assert_eq!(b.core.omits_ask(link(), &menu), None, "the menu's ask, which only the console's is excused");
}

/// An ask refused before it reached the air is asked again once the backoff ends.
#[test]
fn an_ask_refused_at_submit_is_asked_again_after_the_backoff() {
    let mut b = asked_on_battery();
    b.refuse(FailureKind::NoResources);
    let out = b.at(1_301, Input::Tick);
    assert_eq!(out.op, None);
    let out = b.at(2_300, Input::Tick);
    assert!(matches!(out.op, Some(Op::UpdateParams(l, _)) if l == link()), "{out:?}");
}

/// An ask refused busy waits for the central to answer the one before, however long that takes;
/// an update completing meanwhile, the central's own or a failed one, is no answer.
#[test]
fn an_ask_refused_busy_waits_for_the_centrals_answer() {
    let mut b = asked_on_battery();
    b.refuse(FailureKind::Busy);
    for t in [2_300, 5_000, 20_000] {
        assert_eq!(b.at(t, Input::Tick).op, None, "at {t} ms");
    }
    let params = LinkParams { interval: Duration::from_u16(24), latency: 0, timeout: Duration::from_u16(500) };
    let failed = Err(Failure { kind: FailureKind::PeerRejected, native: 0x3B });
    for result in [Ok(params), failed] {
        let out = b.at(20_500, Input::Radio(RadioEvent::Params { link: link(), result }));
        assert_eq!(out.op, None, "{result:?}");
    }
    let out = b.at(21_000, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: false }));
    assert!(matches!(out.op, Some(Op::UpdateParams(l, _)) if l == link()), "{out:?}");
}

/// The chip's timeout ends the ask at once, as timed out, not at the core's own deadline.
#[test]
fn the_chips_timeout_ends_the_ask_as_timed_out() {
    let mut b = asked_on_battery();
    b.accept();
    b.at(30_500, Input::Tick);
    assert!(b.core.pending().is_some(), "on air until the chip says");
    b.at(31_000, Input::Radio(RadioEvent::ParamsUnanswered { link: link() }));
    assert!(b.core.pending().is_none());
    assert_eq!((b.core.counters.timed_out, b.core.counters.update_failures), (1, 0));
}

/// The chip's timeout on another link ends nothing of the phone's.
#[test]
fn the_chips_timeout_on_another_link_leaves_the_phones_ask() {
    let mut b = asked_on_battery();
    b.accept();
    b.at(31_000, Input::Radio(RadioEvent::ParamsUnanswered { link: ConnHandle::new(0x802) }));
    assert!(b.core.pending().is_some());
    assert_eq!(b.core.counters.timed_out, 0);
}

/// The chip refuses any ask of a link after giving up on one there (HARDWARE.md): the core asks
/// it nothing more, the console's ask included, until a new link.
#[test]
fn after_the_chips_timeout_the_link_is_asked_nothing_more() {
    let mut b = asked_on_battery();
    b.accept();
    b.at(31_000, Input::Radio(RadioEvent::ParamsUnanswered { link: link() }));
    assert_eq!(b.run_to(600_000), []);
    let now = interval_now_ask(8, 8).unwrap();
    assert_eq!(b.at(600_001, Input::IntervalNow(now)).op, None);
    assert_eq!(b.core.omits_ask(link(), &now), Some(Omitted::Closed));
    b.at(600_100, Input::Radio(RadioEvent::LinkDown { link: link(), reason: Reason::REMOTE_USER_TERMINATED_CONN }));
    b.run_to(601_000);
    b.phone_up(602_000);
    b.encrypted(602_100);
    b.tick_until_asked(610_000);
    assert!(matches!(b.asked, Some(Op::UpdateParams(l, _)) if l == link()), "a new link is asked");
}

/// The chip still refuses the link's asks after a resync that finds it up: lost events do not
/// reopen it.
#[test]
fn a_resync_keeps_the_link_closed_to_asks_after_the_chips_timeout() {
    let mut b = asked_on_battery();
    b.accept();
    b.at(31_000, Input::Radio(RadioEvent::ParamsUnanswered { link: link() }));
    assert!(b.at(32_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip))).snapshot);
    let mut links = [None; MAX_LINKS];
    links[0] = Some(wrist_ble::LinkStatus { link: link(), role: LeConnRole::Peripheral, peer: phone(), encrypted: Some(true) });
    assert_eq!(b.at(32_001, Input::Snapshot(Ok(Snapshot { at: Instant(32_001), links, advertising: false, scanning: false, initiating: false, anchor: None }))).op, None);
    assert_eq!(b.run_to(600_000), []);
    assert_eq!(b.core.omits_ask(link(), &interval_now_ask(8, 8).unwrap()), Some(Omitted::Closed));
}

/// A resync that finds another link in the phone's place asks it.
#[test]
fn a_resync_onto_another_link_asks_it_after_the_chips_timeout_on_the_last() {
    let mut b = asked_on_battery();
    b.accept();
    b.at(31_000, Input::Radio(RadioEvent::ParamsUnanswered { link: link() }));
    assert!(b.at(32_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip))).snapshot);
    let other = ConnHandle::new(0x802);
    let mut links = [None; MAX_LINKS];
    links[0] = Some(wrist_ble::LinkStatus { link: other, role: LeConnRole::Peripheral, peer: phone(), encrypted: Some(true) });
    b.at(32_001, Input::Snapshot(Ok(Snapshot { at: Instant(32_001), links, advertising: false, scanning: false, initiating: false, anchor: None })));
    b.tick_until_asked(120_000);
    assert!(matches!(b.asked, Some(Op::UpdateParams(l, _)) if l == other), "{:?}", b.asked);
}

/// An ask refused busy waits for the one before, whose end in the chip's timeout closes the link
/// to asks: the held one is not asked either.
#[test]
fn an_ask_refused_busy_is_not_asked_once_the_chip_gives_up_on_the_one_before() {
    let mut b = asked_on_battery();
    b.refuse(FailureKind::Busy);
    let out = b.at(29_000, Input::Radio(RadioEvent::ParamsUnanswered { link: link() }));
    assert_eq!(out.op, None);
    assert_eq!(b.run_to(120_000), []);
}

/// The chip refuses every ask of a link once it has given up on one there (HARDWARE.md): the first
/// such refusal closes the link to asks, its timeout seen or not.
#[test]
fn a_refusal_for_good_closes_the_link_at_once() {
    let mut b = asked_on_battery();
    assert!(b.asked.take().is_some());
    b.feed(Input::Submitted(Err(Failure { kind: FailureKind::Spent, native: 0x42 })));
    assert_eq!(b.run_to(600_000), []);
    assert_eq!(b.core.omits_ask(link(), &interval_now_ask(8, 8).unwrap()), Some(Omitted::Closed));
}

/// The same refusal ending an ask the chip took, as a replay of the watch's trace may see it.
#[test]
fn a_refusal_for_good_after_the_ask_was_taken_closes_the_link() {
    let mut b = asked_on_battery();
    let id = b.accept();
    b.at(1_400, Input::Radio(RadioEvent::Done(id, Err(Failure { kind: FailureKind::Spent, native: 0x42 }))));
    assert_eq!(b.run_to(600_000), []);
    assert_eq!(b.core.omits_ask(link(), &interval_now_ask(8, 8).unwrap()), Some(Omitted::Closed));
}

/// Any other refusal after an expired ask is one of the link's refusals running: it is asked again.
#[test]
fn another_refusal_after_an_expired_ask_leaves_the_link_open() {
    let mut b = asked_on_battery();
    b.accept();
    b.tick_until_asked(60_000);
    assert!(b.asked.take().is_some());
    assert_eq!(b.core.counters.timed_out, 1);
    b.feed(Input::Submitted(Err(Failure { kind: FailureKind::Unknown, native: 0x41 })));
    b.tick_until_asked(120_000);
    assert!(matches!(b.asked, Some(Op::UpdateParams(l, _)) if l == link()), "{:?}", b.asked);
}

/// The central's answer ends the ask; a refusal counts as a failed update.
#[test]
fn the_centrals_answer_ends_the_ask() {
    for accepted in [false, true] {
        let mut b = asked_on_battery();
        b.accept();
        b.at(1_400, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted }));
        assert_eq!(b.core.counters.update_failures, u32::from(!accepted), "accepted {accepted}");
        assert!(b.core.pending().is_none(), "accepted {accepted}");
    }
}

/// An update the central makes before it answers is its own: the ask stays on air until the answer.
#[test]
fn the_centrals_own_update_leaves_the_ask_on_air() {
    let mut b = asked_on_battery();
    b.accept();
    b.params(1_400, OWN);
    assert!(b.core.pending().is_some());
    b.at(1_500, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: true }));
    assert!(b.core.pending().is_none());
}

/// The central's answer ends only the ask: a security request on air stays.
#[test]
fn the_centrals_answer_ends_nothing_but_the_ask() {
    let mut b = Bench::new(battery());
    b.phone_up(1_000);
    let out = b.at(6_100, Input::Tick);
    assert_eq!(out.op, Some(Op::RequestSecurity(link())));
    b.accept();
    b.at(6_200, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: false }));
    assert!(securing(&b), "the security request still on air");
}

/// A failed update counts once; an update of another link is not the phone's.
#[test]
fn a_failed_update_counts_and_another_links_update_is_not_the_phones() {
    let mut b = asked_on_battery();
    b.accept();
    b.granted(1_400, BATTERY);
    let other = wrist_ble::ConnHandle::new(0x0802);
    b.at(2_000, Input::Radio(RadioEvent::Params { link: other, result: Ok(OWN) }));
    let ops = b.run_to(2_000 + u64::from(SETTLE.0) + 10);
    assert_eq!(asks(&ops), 0, "the phone's link still fits: {ops:?}");
    let before = b.core.counters.update_failures;
    b.at(9_000, Input::Radio(RadioEvent::Params { link: link(), result: Err(Failure { kind: FailureKind::PeerRejected, native: 0x3B }) }));
    assert_eq!(b.core.counters.update_failures, before + 1);
}

/// An accepted ask clears the backoff of a refusal before it, so a later refusal waits a second again.
#[test]
fn an_accepted_ask_clears_the_backoff() {
    let mut b = asked_on_battery();
    b.refuse(FailureKind::NoResources);
    let first = (2_000..10_000).step_by(100).find(|&t| b.at(t, Input::Tick).op.is_some()).expect("asked again");
    b.accept();
    b.granted(first + 100, BATTERY);
    let plugged = first + 200;
    assert!(b.at(plugged, Input::Goals(cable())).op.is_some(), "the cable's want asked at once");
    b.refuse(FailureKind::NoResources);
    let next = (plugged + 100..plugged + 10_000).step_by(100).find(|&t| b.at(t, Input::Tick).op.is_some()).expect("asked again");
    assert_eq!(next - plugged, 1_000, "a second's backoff, not two");
}

/// A busy ask goes again as soon as the central accepts the one before, before its update lands.
#[test]
fn an_ask_refused_busy_goes_when_the_central_accepts_the_one_before() {
    let mut b = asked_on_battery();
    b.refuse(FailureKind::Busy);
    assert_eq!(b.at(2_300, Input::Tick).op, None);
    let out = b.at(2_400, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: true }));
    assert!(matches!(out.op, Some(Op::UpdateParams(l, _)) if l == link()), "{out:?}");
}

/// An ask the chip never took is not held for an answer: it backs off as any refusal does.
#[test]
fn an_ask_the_chip_never_took_is_not_held() {
    let mut b = asked_on_battery();
    b.refuse(FailureKind::NotTaken);
    let out = b.at(2_300, Input::Tick);
    assert!(matches!(out.op, Some(Op::UpdateParams(l, _)) if l == link()), "{out:?}");
}

/// A busy ask whose central never answers is asked again at the operation's deadline.
#[test]
fn an_ask_refused_busy_is_asked_again_if_the_central_never_answers() {
    let mut b = asked_on_battery();
    b.refuse(FailureKind::Busy);
    let due = Instant(1_300) + (CAPABILITIES.op_deadline)(wrist_ble::OpKind::UpdateParams);
    assert_eq!(b.at(due.0 - 1, Input::Tick).op, None);
    let out = b.at(due.0, Input::Tick);
    assert!(matches!(out.op, Some(Op::UpdateParams(l, _)) if l == link()), "{out:?}");
}

/// Refusals at submit count against the want's asks: no more than [`ASKS_PER_WANT`].
#[test]
fn asks_refused_at_submit_are_bounded() {
    let mut b = asked_on_battery();
    let mut asked = 1;
    b.refuse(FailureKind::NoResources);
    for t in (2_000..200_000).step_by(1_000) {
        let out = b.at(t, Input::Tick);
        if out.op.is_some() {
            asked += 1;
            b.refuse(FailureKind::NoResources);
        }
    }
    assert_eq!(asked, usize::from(ASKS_PER_WANT));
}

/// A phone whose own update moves a link that fitted the want off it is asked
/// again once it has settled, and at most [`ASKS_PER_WANT`] times for one want.
#[test]
fn a_phone_that_moves_off_a_fitting_link_is_asked_again_within_the_budget() {
    let mut b = asked_on_battery();
    b.accept();
    let mut at = 1_500;
    let mut total = 1;
    for _ in 0..5 {
        b.granted(at, BATTERY);
        b.params(at + 2_000, OWN);
        let ops = b.run_to(at + 2_000 + u64::from(SETTLE.0) + 10);
        total += asks(&ops);
        at += 20_000;
        b.run_to(at - 1);
    }
    assert_eq!(total, usize::from(ASKS_PER_WANT));
    assert_eq!(b.core.counters.reasks, u32::from(ASKS_PER_WANT) - 1);
}

/// The re-ask waits for the phone's own update to settle.
#[test]
fn the_ask_again_waits_for_the_phone_to_settle() {
    let mut b = asked_on_battery();
    b.accept();
    b.granted(1_500, BATTERY);
    b.params(3_000, OWN);
    assert_eq!(asks(&b.run_to(3_000 + u64::from(SETTLE.0) - 1)), 0);
    assert_eq!(asks(&b.run_to(3_000 + u64::from(SETTLE.0) + 1)), 1);
}

#[test]
fn a_link_that_has_the_ask_already_is_not_asked() {
    let mut b = Bench::new(cable());
    b.phone_up(1_000);
    b.encrypted(1_300);
    assert_eq!(asks(&b.run_to(120_000)), 0);
}

#[test]
fn a_link_with_another_supervision_timeout_is_asked() {
    let mut b = Bench::new(cable());
    b.phone_up_at(1_000, MAC);
    let out = b.encrypted(1_300);
    assert!(matches!(out.op, Some(Op::UpdateParams(l, _)) if l == link()), "{out:?}");
}

/// A link that fitted before any ask and then moved off by the phone's own update is asked once
/// that has settled.
#[test]
fn a_link_the_phone_moves_off_the_want_by_itself_is_asked() {
    let mut b = Bench::new(cable());
    b.phone_up_at(1_000, ANDROID_17);
    assert_eq!(b.encrypted(1_170).op, None);
    b.params(1_320, ANDROID_17_OWN);
    assert_eq!(asks(&b.run_to(1_320 + u64::from(SETTLE.0) - 1)), 0);
    assert_eq!(asks(&b.run_to(1_320 + u64::from(SETTLE.0) + 1)), 1);
    assert_eq!(b.core.counters.reasks, 0);
}

/// macOS answers an ask with its own parameters (`fixtures/traces/mac-cable.log`).
#[test]
fn a_phone_that_answers_the_ask_with_its_own_is_not_asked_again() {
    let mut b = asked_on_battery();
    b.accept();
    b.granted(1_500, OWN);
    assert_eq!(asks(&b.run_to(120_000)), 0);
}

/// The rebond a lost bond needs goes out beside the security request waiting on it, and nothing
/// asks for parameters before the link is encrypted.
#[test]
fn a_rebond_goes_out_beside_a_security_request() {
    let mut b = Bench::new(battery());
    b.phone_up(1_000);
    assert_eq!(b.at(2_600, Input::Tick).op, None);
    let out = b.at(6_000, Input::Tick);
    assert_eq!(out.op, Some(Op::RequestSecurity(link())), "{out:?}");
    b.accept();
    let out = b.at(6_100, Input::Radio(RadioEvent::BondLost));
    assert_eq!(out.op, Some(Op::AllowRebond(link())), "{out:?}");
    let id = b.accept();
    assert_eq!(b.at(6_101, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done)))).op, None);
    let out = b.at(6_400, Input::Radio(RadioEvent::Encryption { link: link(), on: Ok(true) }));
    assert!(matches!(out.op, Some(Op::UpdateParams(l, _)) if l == link()), "{out:?}");
}

fn stop_advertising() -> Goals {
    Goals { phone: PhoneGoal { discoverable: false, ..battery().phone }, ..battery() }
}

/// I2: a chip that says busy to everything, or takes nothing, is restarted once its budget is
/// spent, not retried for ever.
#[test]
fn a_chip_that_stays_busy_is_restarted() {
    for kind in [FailureKind::Busy, FailureKind::NotTaken] {
        let mut b = Bench::new(battery());
        let out = b.at(1_000, Input::Goals(stop_advertising()));
        assert_eq!(out.op, Some(Op::Advertise(None)), "{out:?}");
        let mut refusals = 0;
        let mut restarted = None;
        while b.now.0 < 600_000 && restarted.is_none() {
            if b.asked.is_some() {
                b.refuse(kind);
                refusals += 1;
            }
            let next = b.core.step(b.now, Input::Tick).next.expect("a wake");
            let out = b.at(next.0, Input::Tick);
            if matches!(out.chip, Some(wrist_ble::policy::chip::Action::Start(_))) {
                restarted = Some(b.now);
            }
        }
        assert_eq!(refusals, usize::from(BUSY_BUDGET), "{kind:?}");
        assert_eq!(b.core.counters.busy_spent, 1, "{kind:?}");
        assert_eq!(b.core.tally.restarts.rows[0], Some((wrist_ble::policy::tally::Restart::Busy, 1)), "{kind:?}");
        assert!(restarted.is_some_and(|t| t.0 < 150_000), "{kind:?}: {restarted:?}");
    }
}

/// An occasional busy refusal, one every 15 minutes, never restarts the chip.
#[test]
fn an_occasional_busy_refusal_is_only_retried() {
    let mut b = Bench::new(battery());
    for i in 0..40u64 {
        let t = 1_000 + i * 900_000;
        let goals = if i % 2 == 0 { stop_advertising() } else { battery() };
        let out = b.at(t, Input::Goals(goals));
        assert!(matches!(out.op, Some(Op::Advertise(_))), "{i}: {out:?}");
        b.refuse(FailureKind::Busy);
        let out = b.at(t + 1_000, Input::Tick);
        assert!(matches!(out.op, Some(Op::Advertise(_))), "{i}: {out:?}");
        let id = b.accept();
        b.at(t + 1_001, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
    }
    assert_eq!(b.core.counters.busy_spent, 0);
}

/// A snapshot cannot show the same handle ended and made again behind lost events: what was known
/// of the encrypted link's parameters is let go, and it is judged afresh.
#[test]
fn a_link_a_resync_finds_again_is_judged_afresh() {
    let mut b = Bench::new(Goals { radio_on: true, power: Power::Cable, phone: PhoneGoal { link: Power::Cable, ..Goals::OFF.phone }, ..Goals::OFF });
    b.phone_up(1_000);
    let out = b.at(1_300, Input::Radio(RadioEvent::Encryption { link: link(), on: Ok(true) }));
    assert_eq!(out.op, None, "30 ms fits the cable's ask: {out:?}");
    let out = b.at(2_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    assert!(out.snapshot);
    let mut links = [None; MAX_LINKS];
    links[0] = Some(wrist_ble::LinkStatus { link: link(), role: LeConnRole::Peripheral, peer: phone(), encrypted: Some(true) });
    let snap = Snapshot { at: Instant(2_001), links, advertising: false, scanning: false, initiating: false, anchor: None };
    let out = b.at(2_001, Input::Snapshot(Ok(snap)));
    assert!(matches!(out.op, Some(Op::UpdateParams(l, _)) if l == link()), "{out:?}");
}

/// A chip that answers nothing but busy is restarted whoever is connected, ending the phone's link.
#[test]
fn a_chip_that_stays_busy_is_restarted_under_the_phones_link() {
    let mut b = asked_on_battery();
    b.refuse(FailureKind::Busy);
    let mut restarted = 0;
    for i in 1..u16::from(BUSY_BUDGET) {
        // A new want each time (the console's ask), so each is asked at once and refused busy.
        let now = wrist_bluenrg2::shadow::menu::interval_now_ask(8 + i, 8 + i).unwrap();
        let t = 2_000 + u64::from(i) * 40_000;
        let out = b.at(t, Input::IntervalNow(now));
        let out = if out.op.is_some() { out } else { b.at(t + 33_000, Input::Tick) };
        assert!(matches!(out.op, Some(Op::UpdateParams(..))), "{i}: {out:?}");
        let out = b.refuse(FailureKind::Busy);
        restarted += usize::from(matches!(out.chip, Some(wrist_ble::policy::chip::Action::Start(_))));
    }
    assert_eq!(restarted, 1, "{:?}", b.core.counters);
    assert_eq!(b.core.counters.busy_spent, 1);
    assert_eq!(b.core.state.phones.first().map(|l| l.link), None);
}

/// Busy refusals slower than the refill stay within the budget.
#[test]
fn a_busy_refusal_every_nine_minutes_keeps_its_refills() {
    let mut b = Bench::new(battery());
    for i in 0..40u64 {
        let t = 1_000 + i * 540_000;
        let goals = if i % 2 == 0 { stop_advertising() } else { battery() };
        let out = b.at(t, Input::Goals(goals));
        assert!(matches!(out.op, Some(Op::Advertise(_))), "{i}: {out:?}");
        b.refuse(FailureKind::Busy);
        let out = b.at(t + 1_000, Input::Tick);
        assert!(matches!(out.op, Some(Op::Advertise(_))), "{i}: {out:?}");
        let id = b.accept();
        b.at(t + 1_001, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
    }
    assert_eq!(b.core.counters.busy_spent, 0);
}

/// A chip restarted for another cause starts with the whole budget, whatever the last one spent.
#[test]
fn a_restarted_chip_has_the_whole_busy_budget() {
    let mut b = Bench::new(battery());
    b.at(1_000, Input::Goals(stop_advertising()));
    for _ in 1..BUSY_BUDGET {
        b.refuse(FailureKind::Busy);
        let next = b.core.step(b.now, Input::Tick).next.expect("a retry");
        b.at(next.0, Input::Tick);
    }
    assert_eq!(b.core.counters.busy_spent, 0);
    let out = b.at(b.now.0 + 1, Input::Radio(RadioEvent::ChipReset(wrist_ble::ResetCause::Watchdog)));
    let Some(wrist_ble::policy::chip::Action::Start(start)) = out.chip else { panic!("{out:?}") };
    b.at(b.now.0 + 1, Input::Started(start, Ok(INFO)));
    let id = b.accept();
    b.at(b.now.0 + 1, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
    let out = b.at(b.now.0 + 1_000, Input::Goals(battery()));
    assert!(matches!(out.op, Some(Op::Advertise(_))), "{out:?}");
    b.refuse(FailureKind::Busy);
    assert_eq!(b.core.counters.busy_spent, 0);
}

/// `n` busy refusals from `ms`, each retried after its backoff, then the retry accepted.
fn busy(b: &mut Bench, ms: u64, goals: Goals, n: u32) {
    let out = b.at(ms, Input::Goals(goals));
    assert!(out.op.is_some(), "{out:?}");
    for _ in 0..n {
        b.refuse(FailureKind::Busy);
        let next = b.core.step(b.now, Input::Tick).next.expect("a retry");
        b.at(next.0, Input::Tick);
    }
    let id = b.accept();
    b.at(b.now.0 + 1, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
}

/// A token given back starts the next one's period where its own ended, not when it was taken.
#[test]
fn a_token_given_back_is_not_given_back_again() {
    let mut b = Bench::new(battery());
    busy(&mut b, 1_000, stop_advertising(), 6);
    busy(&mut b, 660_000, battery(), 1);
    b.at(720_000, Input::Goals(stop_advertising()));
    b.refuse(FailureKind::Busy);
    assert_eq!(b.core.counters.busy_spent, 1);
}

/// A full bucket earns nothing while it stays full.
#[test]
fn a_full_bucket_earns_no_credit() {
    let mut b = Bench::new(battery());
    busy(&mut b, 1_000, stop_advertising(), 1);
    busy(&mut b, 900_000, battery(), 6);
    b.at(1_260_000, Input::Goals(stop_advertising()));
    b.refuse(FailureKind::Busy);
    assert_eq!(b.core.counters.busy_spent, 1);
}

/// The console's ask is held to the link up when it came, so a link that connects later is not
/// asked it.
#[test]
fn the_consoles_ask_with_no_link_is_ignored() {
    let mut b = Bench::new(cable());
    let now = interval_now_ask(6, 6).unwrap();
    assert_eq!(b.at(500, Input::IntervalNow(now)).op, None);
    b.phone_up(1_000);
    b.encrypted(1_300);
    assert_eq!(asks(&b.run_to(60_000)), 0, "30 ms fits the cable's ask");
    assert_eq!(b.core.phone_want(link()), Some(MENU.phone[0].params));
}

/// The console's ask waits for encryption as the menu's does.
#[test]
fn the_consoles_ask_waits_for_encryption() {
    let mut b = Bench::new(cable());
    b.phone_up(1_000);
    let now = interval_now_ask(6, 6).unwrap();
    assert_eq!(b.at(1_100, Input::IntervalNow(now)).op, None);
    assert_eq!(asks(&b.run_to(4_000)), 0);
    assert_eq!(b.encrypted(4_100).op, Some(Op::UpdateParams(link(), now)));
}

/// The console's ask is made only where the link doesn't fit it, and, repeated or not, no more
/// than [`ASKS_PER_WANT`] times on one link.
#[test]
fn the_consoles_ask_is_made_only_where_the_link_does_not_fit_it() {
    let mut b = Bench::new(cable());
    b.phone_up(1_000);
    b.encrypted(1_300);
    assert_eq!(b.at(2_000, Input::IntervalNow(interval_now_ask(20, 30).unwrap())).op, None, "30 ms fits 20 to 30");
    let now = interval_now_ask(12, 12).unwrap();
    assert_eq!(b.at(3_000, Input::IntervalNow(now)).op, Some(Op::UpdateParams(link(), now)));
    b.accept();
    let granted = LinkParams { interval: Duration::from_u16(12), latency: 0, timeout: Duration::from_u16(500) };
    let mut at = 3_200;
    let mut total = 1;
    for _ in 0..5 {
        b.granted(at, granted);
        assert_eq!(b.at(at + 100, Input::IntervalNow(now)).op, None, "fits");
        b.params(at + 2_000, OWN);
        assert_eq!(b.at(at + 2_100, Input::IntervalNow(now)).op, None, "the same ask, not yet settled");
        total += asks(&b.run_to(at + 2_000 + u64::from(SETTLE.0) + 10));
        at += 20_000;
        b.run_to(at - 1);
    }
    assert_eq!(total, usize::from(ASKS_PER_WANT));
}

/// The console's ask lasts until its link ends or the menu's own ask changes.
#[test]
fn the_consoles_ask_ends_with_its_link_or_the_menus_ask() {
    let mut b = Bench::new(cable());
    b.phone_up(1_000);
    b.encrypted(1_300);
    let now = interval_now_ask(12, 12).unwrap();
    b.at(2_000, Input::IntervalNow(now));
    b.accept();
    b.at(3_000, Input::Goals(Goals { power: Power::Battery, ..cable() }));
    assert_eq!(b.core.phone_want(link()), Some(now), "a transfer on the battery");
    b.at(4_000, Input::Goals(battery()));
    assert_eq!(b.core.phone_want(link()), Some(MENU.phone[1].params), "the battery");
    b.at(5_000, Input::IntervalNow(now));
    assert_eq!(b.core.phone_want(link()), Some(now));
    b.at(6_000, Input::Radio(RadioEvent::LinkDown { link: link(), reason: Reason::REMOTE_USER_TERMINATED_CONN }));
    assert_eq!(b.core.phone_want(link()), Some(MENU.phone[1].params), "the link ended");
    b.phone_up(7_000);
    assert_eq!(b.core.phone_want(link()), Some(MENU.phone[1].params), "nor the next link");
}

/// A snapshot can't show that the link on the phone's handle is the one the console asked for, so
/// a resync ends the ask, whatever it finds of the link's encryption.
#[test]
fn the_consoles_ask_ends_with_a_resync() {
    let resync = |b: &mut Bench, ms: u64, encrypted: bool| {
        b.at(ms, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
        let mut links = [None; MAX_LINKS];
        links[0] = Some(wrist_ble::LinkStatus { link: link(), role: LeConnRole::Peripheral, peer: phone(), encrypted: Some(encrypted) });
        b.at(ms + 1, Input::Snapshot(Ok(Snapshot { at: Instant(ms + 1), links, advertising: false, scanning: false, initiating: false, anchor: None })))
    };
    let mut b = Bench::new(cable());
    b.phone_up(1_000);
    b.encrypted(1_300);
    let now = interval_now_ask(12, 12).unwrap();
    for (at, encrypted) in [(2_000, true), (5_000, false)] {
        b.at(at, Input::IntervalNow(now));
        assert_eq!(b.core.phone_want(link()), Some(now));
        resync(&mut b, at + 1_000, encrypted);
        assert_eq!(b.core.phone_want(link()), Some(MENU.phone[0].params), "found encrypted: {encrypted}");
    }
}

fn pending(b: &Bench) -> Option<Op> {
    b.core.pending().map(|p| p.op)
}

fn securing(b: &Bench) -> bool {
    b.core.passed().any(|p| p.op == Op::RequestSecurity(link()))
}

/// A central's link ends a connection on air, and nothing else.
#[test]
fn a_central_link_ends_only_a_connection() {
    let mut b = asked_on_battery();
    b.accept();
    let strap = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    b.at(1_400, Input::Radio(RadioEvent::LinkUp { link: ConnHandle::new(0x802), role: LeConnRole::Central, peer: strap, params: Some(OPENED) }));
    assert!(matches!(pending(&b), Some(Op::UpdateParams(..))), "{:?}", pending(&b));
}

/// The link's security events end its security request, and leave its parameter ask on air.
#[test]
fn security_events_end_the_security_request_alone() {
    use wrist_ble::{PairingEvent, PairingStep};
    let mut b = asked_on_battery();
    b.accept();
    b.at(1_400, Input::Radio(RadioEvent::Encryption { link: link(), on: Ok(true) }));
    b.at(1_500, Input::Radio(RadioEvent::Pairing(PairingEvent { link: link(), step: PairingStep::Complete })));
    assert!(matches!(pending(&b), Some(Op::UpdateParams(..))), "{:?}", pending(&b));
    for end in [RadioEvent::Encryption { link: link(), on: Ok(true) }, RadioEvent::Pairing(PairingEvent { link: link(), step: PairingStep::Complete })] {
        let mut b = Bench::new(battery());
        b.phone_up(1_000);
        assert_eq!(b.at(6_000, Input::Tick).op, Some(Op::RequestSecurity(link())));
        b.accept();
        assert!(securing(&b));
        b.at(6_500, Input::Radio(end));
        assert!(!securing(&b), "{end:?}");
    }
}

/// A security request waits behind its own link's parameter ask.
#[test]
fn a_security_request_waits_for_its_links_ask() {
    let mut b = asked_on_battery();
    let id = b.accept();
    let mut links = [None; MAX_LINKS];
    links[0] = Some(wrist_ble::LinkStatus { link: link(), role: LeConnRole::Peripheral, peer: phone(), encrypted: Some(false) });
    let s = Snapshot { at: Instant(2_000), links, advertising: false, scanning: false, initiating: false, anchor: None };
    b.at(2_000, Input::Snapshot(Ok(s)));
    assert_eq!(b.at(7_000, Input::Tick).op, None);
    assert!(matches!(pending(&b), Some(Op::UpdateParams(..))));
    let out = b.at(7_100, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
    assert_eq!(out.op, Some(Op::RequestSecurity(link())), "{out:?}");
}

#[test]
fn link_losses_and_unknown_events_are_counted() {
    let mut b = Bench::new(battery());
    b.phone_up(1_000);
    b.at(2_000, Input::Radio(RadioEvent::LinkDown { link: link(), reason: Reason::CONN_TERMINATED_DUE_TO_MIC_FAILURE }));
    let c = b.core.counters;
    assert_eq!((c.mic_failures, c.instant_passed), (1, 0));
    b.phone_up(3_000);
    b.at(4_000, Input::Radio(RadioEvent::LinkDown { link: link(), reason: Reason::INSTANT_PASSED }));
    let c = b.core.counters;
    assert_eq!((c.mic_failures, c.instant_passed), (1, 1));
    b.at(5_000, Input::Radio(RadioEvent::Unknown { raw_code: 0x0C99 }));
    assert_eq!(b.core.counters.unknown_events, 1);
}

#[test]
fn failed_operations_are_counted_and_their_timeouts_apart() {
    let mut b = asked_on_battery();
    let id = b.accept();
    b.at(1_400, Input::Radio(RadioEvent::Done(id, Err(Failure { kind: FailureKind::Timeout, native: 0 }))));
    let c = b.core.counters;
    assert_eq!((c.failed, c.timed_out), (1, 1));
    let mut b = Bench::new(battery());
    assert_eq!(b.at(1_000, Input::Goals(stop_advertising())).op, Some(Op::Advertise(None)));
    let id = b.accept();
    b.at(1_100, Input::Radio(RadioEvent::Done(id, Err(Failure { kind: FailureKind::NoResources, native: 0x07 }))));
    let c = b.core.counters;
    assert_eq!((c.failed, c.timed_out, c.submitted), (1, 0, 2));
}

/// An operation past its deadline has a grace for the driver to report it, then the core ends it.
#[test]
fn an_operation_past_its_deadline_is_ended_after_its_grace() {
    let mut b = asked_on_battery();
    b.accept();
    let deadline = b.core.pending().unwrap().deadline;
    b.at(deadline.0 + 999, Input::Tick);
    assert!(pending(&b).is_some());
    assert_eq!(b.core.counters.timed_out, 0);
    b.at(deadline.0 + 1_000, Input::Tick);
    assert_eq!(pending(&b), None);
    assert_eq!(b.core.counters.timed_out, 1);
}

/// A snapshot puts right the record it disagrees with, and counts a disagreement on advertising.
#[test]
fn a_snapshot_puts_the_record_right_and_counts_it() {
    let scan = wrist_ble::ScanParams { duty: wrist_ble::ScanDuty::new(160, 160).unwrap(), active: false, duration: wrist_ble::Millis::secs(5) };
    let snapshot = |scanning| Snapshot { at: Instant(0), links: [None; MAX_LINKS], advertising: true, scanning, initiating: false, anchor: None };
    let mut b = Bench::new(battery());
    b.core.state.radio.scanning = Some(scan);
    b.at(1_000, Input::Snapshot(Ok(snapshot(true))));
    assert_eq!((b.core.state.radio.scanning, b.core.counters.audit_mismatches), (Some(scan), 0));
    b.at(2_000, Input::Snapshot(Ok(snapshot(false))));
    assert_eq!(b.core.state.radio.scanning, None);
    let before = b.core.counters.audit_mismatches;
    b.at(3_000, Input::Snapshot(Ok(Snapshot { advertising: false, ..snapshot(false) })));
    assert_eq!(b.core.counters.audit_mismatches, before + 1);
}

/// A stop the chip took is a stop at once; one that then fails is asked again.
#[test]
fn a_stop_taken_ends_advertising_and_one_that_fails_is_asked_again() {
    let mut b = Bench::new(battery());
    assert_eq!(b.at(1_000, Input::Goals(stop_advertising())).op, Some(Op::Advertise(None)));
    let id = b.accept();
    assert_eq!(b.core.state.radio.advertising, None);
    b.at(1_000, Input::Radio(RadioEvent::Done(id, Err(Failure { kind: FailureKind::Unknown, native: 0x1F }))));
    assert!(b.run_to(10_000).contains(&Op::Advertise(None)));
}

/// The drift is timed from when the radio left the plan, and ends when it is back.
#[test]
fn drift_runs_while_the_radio_is_off_the_plan() {
    let mut b = Bench::new(battery());
    assert_eq!(b.at(1_000, Input::Goals(stop_advertising())).op, Some(Op::Advertise(None)));
    let id = b.accept();
    b.at(1_000, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
    assert_eq!(b.core.state.drift_since, None);
    assert!(matches!(b.at(2_000, Input::Goals(battery())).op, Some(Op::Advertise(Some(_)))));
    let id = b.accept();
    assert_eq!(wrist_ble::policy::status::status(&b.core.state, Instant(5_000)).drift, wrist_ble::Millis::secs(3));
    b.at(5_000, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
    assert_eq!(b.core.state.drift_since, None);
}

/// After a tick, the core's next wake is later than now: a wake at or before it would spin.
fn tick(b: &mut Bench, ms: u64) -> Outputs {
    let out = b.at(ms, Input::Tick);
    assert!(out.next.is_none_or(|t| t > b.now), "a wake at {:?} named at {:?}", out.next, b.now);
    out
}

/// The core wakes when a busy ask may go again, and asks then.
#[test]
fn the_core_wakes_when_a_busy_ask_may_go_again() {
    let mut b = asked_on_battery();
    b.refuse(FailureKind::Busy);
    let due = Instant(1_300) + (CAPABILITIES.op_deadline)(wrist_ble::OpKind::UpdateParams);
    assert_eq!(tick(&mut b, 1_400).next, Some(due));
    assert_eq!(tick(&mut b, due.0 - 1).op, None);
    assert!(matches!(tick(&mut b, due.0).op, Some(Op::UpdateParams(l, _)) if l == link()));
}

/// The core wakes when a phone that moved off the ask has settled, and asks then.
#[test]
fn the_core_wakes_when_the_phone_has_settled_off_the_ask() {
    let mut b = asked_on_battery();
    b.accept();
    b.granted(1_500, BATTERY);
    b.params(3_000, OWN);
    let due = Instant(3_000) + SETTLE;
    assert_eq!(tick(&mut b, 3_001).next, Some(due));
    assert!(matches!(tick(&mut b, due.0).op, Some(Op::UpdateParams(l, _)) if l == link()));
}

/// A link judged to fit and moved off it within the same millisecond is asked once it settles.
#[test]
fn a_link_moved_off_the_want_as_it_is_judged_is_asked() {
    let mut b = Bench::new(cable());
    b.phone_up_at(1_000, ANDROID_17);
    assert_eq!(b.encrypted(1_170).op, None);
    b.params(1_170, ANDROID_17_OWN);
    assert_eq!(asks(&b.run_to(1_170 + u64::from(SETTLE.0) + 1)), 1);
}

/// No wake is named for an ask that cannot go: its budget spent, or the link pairing again.
#[test]
fn no_wake_is_named_for_an_ask_that_cannot_go() {
    let mut b = asked_on_battery();
    let mut next = b.refuse(FailureKind::Busy).next;
    let mut asked = 1;
    while let Some(due) = next.filter(|t| t.0 < 200_000) {
        next = tick(&mut b, due.0).next;
        if b.asked.is_some() {
            asked += 1;
            next = b.refuse(FailureKind::Busy).next;
        }
    }
    assert_eq!(asked, usize::from(ASKS_PER_WANT));

    let mut b = asked_on_battery();
    b.accept();
    b.granted(1_500, BATTERY);
    b.params(3_000, OWN);
    b.at(3_500, Input::Radio(RadioEvent::Pairing(wrist_ble::PairingEvent { link: link(), step: wrist_ble::PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(123_456)) })));
    for ms in [3_000 + u64::from(SETTLE.0), 7_000, 8_000] {
        assert_eq!(tick(&mut b, ms).op, None);
    }

    let mut b = asked_on_battery();
    b.accept();
    let mut at = 1_500;
    for _ in 0..ASKS_PER_WANT {
        b.granted(at, BATTERY);
        b.params(at + 2_000, OWN);
        b.run_to(at + 2_000 + u64::from(SETTLE.0) + 10);
        at += 20_000;
    }
    b.granted(at, BATTERY);
    b.params(at + 2_000, OWN);
    assert_eq!(tick(&mut b, at + 2_001).next, None);
}

/// One phone's parameter ask on air, and a rebond's answer gone out past it to another that
/// answered the watch's security request by pairing.
fn answer_passed() -> (Bench, OpId) {
    let mut b = asked_on_battery();
    b.accept();
    b.at(1_300, Input::Radio(RadioEvent::LinkUp { link: other(), role: LeConnRole::Peripheral, peer: PeerAddr { kind: AddrKind::PUBLIC, ..phone() }, params: Some(OPENED) }));
    let out = b.at(6_300, Input::Tick);
    assert_eq!(out.op, Some(Op::RequestSecurity(other())), "{out:?}");
    b.accept();
    let out = b.at(6_350, Input::Radio(RadioEvent::BondLost));
    assert_eq!(out.op, Some(Op::AllowRebond(other())), "{out:?}");
    let id = b.accept();
    assert_eq!(b.core.passed().map(|p| p.op).collect::<Vec<_>>(), [Op::RequestSecurity(other()), Op::AllowRebond(other())]);
    assert!(matches!(pending(&b), Some(Op::UpdateParams(..))), "{:?}", pending(&b));
    let kept = format!("{:?}", b.core);
    assert!(kept.contains("passed: [Some((Pending") && kept.contains("AllowRebond"), "{kept}");
    (b, id)
}

/// How many rebonds the core follows beside the operation on air.
fn rebonds(b: &Bench) -> usize {
    b.core.passed().filter(|p| p.op == Op::AllowRebond(other())).count()
}

/// Answers go out past the operation on air only while there is room to follow them; the rest
/// wait for one to end.
#[test]
fn answers_past_an_operation_wait_for_room_to_follow_them() {
    let (mut b, _) = answer_passed();
    let mut ids = Vec::new();
    for h in 2..20u16 {
        let out = b.at(6_400, Input::Radio(RadioEvent::PeerParamRequest { link: ConnHandle::new(h), range: wrist_ble::ParamRange { interval_min: Duration::from_u16(6), interval_max: Duration::from_u16(6), latency: 0, timeout: Duration::from_u16(500) } }));
        if out.op.is_none() {
            break;
        }
        ids.push(b.accept());
    }
    let room = ids.len() + 2;
    assert_eq!(b.core.passed().count(), room);
    assert_eq!(b.at(6_500, Input::Tick).op, None, "no room");
    let out = b.at(6_600, Input::Radio(RadioEvent::Done(ids[0], Ok(Outcome::Done))));
    assert!(matches!(out.op, Some(Op::AnswerParamRequest(..))), "{out:?}");
}

/// Room is wanted even with nothing holding the radio.
#[test]
fn a_security_request_waits_for_room_to_follow_it() {
    let other = other();
    let mut b = asked_on_battery();
    let ask = b.accept();
    b.at(2_000, Input::Radio(RadioEvent::LinkUp { link: other, role: LeConnRole::Peripheral, peer: PeerAddr { kind: AddrKind::PUBLIC, ..phone() }, params: Some(OPENED) }));
    let range = wrist_ble::ParamRange { interval_min: Duration::from_u16(6), interval_max: Duration::from_u16(6), latency: 0, timeout: Duration::from_u16(500) };
    let mut ids = Vec::new();
    while b.at(6_900, Input::Radio(RadioEvent::PeerParamRequest { link: ConnHandle::new(0x10), range })).op.is_some() {
        ids.push(b.accept());
        assert!(ids.len() < 20, "room without end");
    }
    let answered = b.at(6_950, Input::Radio(RadioEvent::Done(ids.remove(0), Ok(Outcome::Done))));
    assert!(matches!(answered.op, Some(Op::AnswerParamRequest(..))), "{answered:?}");
    b.accept();
    b.at(7_000, Input::Tick);
    assert_eq!(b.at(7_100, Input::Radio(RadioEvent::Done(ask, Ok(Outcome::Done)))).op, None, "no room");
    let out = b.at(7_200, Input::Radio(RadioEvent::Done(ids[0], Ok(Outcome::Done))));
    assert_eq!(out.op, Some(Op::RequestSecurity(other)), "{out:?}");
}

/// An answer that passed the operation on air is followed to its outcome: its failure counts.
#[test]
fn an_answer_that_passed_is_followed_to_its_outcome() {
    let (mut b, id) = answer_passed();
    let failed = b.core.counters.failed;
    b.at(6_400, Input::Radio(RadioEvent::Done(id, Err(Failure { kind: FailureKind::Spent, native: 0x5A }))));
    assert_eq!(b.core.counters.failed, failed + 1);
    assert_eq!(rebonds(&b), 0);
    assert!(matches!(pending(&b), Some(Op::UpdateParams(..))), "the ask on air is not its outcome's");
    let (mut b, id) = answer_passed();
    b.at(6_400, Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
    assert_eq!((b.core.counters.failed, rebonds(&b)), (failed, 0));
}

/// One that never ends is ended at its deadline and a second's grace, which the core wakes for.
#[test]
fn an_answer_that_passed_and_never_ends_times_out() {
    let (mut b, _) = answer_passed();
    let due = Instant(6_350) + (CAPABILITIES.op_deadline)(wrist_ble::OpKind::AllowRebond) + wrist_ble::Millis(1_000);
    let next = b.core.step(b.now, Input::Tick).next.expect("a wake");
    assert!(next <= due, "{next:?} after {due:?}");
    b.at(due.0 - 1, Input::Tick);
    assert_eq!((rebonds(&b), b.core.counters.timed_out), (1, 0));
    b.at(due.0, Input::Tick);
    assert_eq!((rebonds(&b), b.core.counters.timed_out), (0, 1));
}

/// Its link going ends it, as the link's end and not a failure.
#[test]
fn an_answer_that_passed_ends_with_its_link() {
    let (mut b, id) = answer_passed();
    b.at(6_400, Input::Radio(RadioEvent::LinkDown { link: other(), reason: Reason::CONN_TIMEOUT }));
    assert_eq!(rebonds(&b), 0);
    let failed = b.core.counters.failed;
    b.at(6_500, Input::Radio(RadioEvent::Done(id, Err(Failure { kind: FailureKind::NotConnected, native: 0x02 }))));
    assert_eq!(b.core.counters.failed, failed, "ended already");
}

/// A phone link whose parameters a resync let go is asked again after each refusal, within the
/// want's budget; one whose parameters are known is not.
#[test]
fn a_refusal_while_the_parameters_are_unknown_is_asked_again() {
    let refuse = |b: &mut Bench| {
        let t = b.now.0 + 100;
        b.at(t, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: false }))
    };
    let mut b = Bench::new(cable());
    b.phone_up(1_000);
    assert_eq!(b.encrypted(1_300).op, None, "30 ms fits the cable's ask");
    assert!(b.at(2_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip))).snapshot);
    let mut links = [None; MAX_LINKS];
    links[0] = Some(wrist_ble::LinkStatus { link: link(), role: LeConnRole::Peripheral, peer: phone(), encrypted: Some(true) });
    let out = b.at(2_001, Input::Snapshot(Ok(Snapshot { at: Instant(2_001), links, advertising: false, scanning: false, initiating: false, anchor: None })));
    assert!(matches!(out.op, Some(Op::UpdateParams(..))), "{out:?}");
    let mut asked = 0;
    for _ in 0..10 {
        if b.asked.is_none() {
            let to = b.now.0 + 40_000;
            b.tick_until_asked(to);
        }
        if b.asked.is_none() {
            break;
        }
        asked += 1;
        b.accept();
        refuse(&mut b);
    }
    assert_eq!(asked, usize::from(ASKS_PER_WANT));
    assert_eq!(b.core.counters.reasks, u32::from(ASKS_PER_WANT) - 1);
    assert_eq!(b.core.phone_params(link()), None);

    let mut b = asked_on_battery();
    b.accept();
    refuse(&mut b);
    let to = b.now.0 + 60_000;
    assert_eq!(asks(&b.run_to(to)), 0, "the phone said no to what it has");
}

/// A refusal the phone's own fitting update then answers is over: when the phone moves off, it is
/// asked again only after the settle.
#[test]
fn a_fit_after_a_refusal_waits_the_settle_when_the_phone_moves_off() {
    let mut b = Bench::new(cable());
    b.phone_up(1_000);
    assert_eq!(b.encrypted(1_300).op, None);
    assert!(b.at(2_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip))).snapshot);
    let mut links = [None; MAX_LINKS];
    links[0] = Some(wrist_ble::LinkStatus { link: link(), role: LeConnRole::Peripheral, peer: phone(), encrypted: Some(true) });
    let out = b.at(2_001, Input::Snapshot(Ok(Snapshot { at: Instant(2_001), links, advertising: false, scanning: false, initiating: false, anchor: None })));
    assert!(matches!(out.op, Some(Op::UpdateParams(..))), "{out:?}");
    b.accept();
    b.at(2_100, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: false }));
    b.params(2_200, OPENED);
    b.params(2_500, OWN);
    b.tick_until_asked(20_000);
    assert!(matches!(b.asked, Some(Op::UpdateParams(..))), "never asked again");
    assert!(b.now.0 >= 2_500 + u64::from(SETTLE.0), "asked at {} before the phone settled", b.now.0);
}

/// The first ask after the phone moves off at 5 s, by 60 s.
fn reasked_after_move(b: &mut Bench) -> Option<u64> {
    b.params(5_000, OWN);
    b.tick_until_asked(60_000);
    b.asked.map(|_| b.now.0)
}

fn settled(at: Option<u64>) -> bool {
    at.is_none_or(|t| t >= 5_000 + u64::from(SETTLE.0))
}

/// A refusal belongs to the want it answered: a new want the link already fits starts clear, by
/// either way a refusal comes.
#[test]
fn a_refusal_ends_with_its_want() {
    let mut b = asked_on_battery();
    b.refuse(FailureKind::NoResources);
    b.at(1_400, Input::Goals(cable()));
    assert_eq!(b.at(2_400, Input::Tick).op, None, "the cable's want fits");
    assert!(settled(reasked_after_move(&mut b)));

    let mut b = Bench::new(battery());
    b.phone_up_at(1_000, BATTERY);
    assert_eq!(b.encrypted(1_300).op, None);
    assert!(b.at(2_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip))).snapshot);
    let mut links = [None; MAX_LINKS];
    links[0] = Some(wrist_ble::LinkStatus { link: link(), role: LeConnRole::Peripheral, peer: phone(), encrypted: Some(true) });
    b.at(2_001, Input::Snapshot(Ok(Snapshot { at: Instant(2_001), links, advertising: false, scanning: false, initiating: false, anchor: None })));
    b.accept();
    b.at(2_100, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: false }));
    b.params(2_200, OPENED);
    b.at(2_300, Input::Goals(cable()));
    assert_eq!(b.at(3_200, Input::Tick).op, None, "the cable's want fits");
    assert!(settled(reasked_after_move(&mut b)));
}

/// A refusal that comes once the link fits the ask leaves a move off to the settle; one before the
/// fit, held busy, is asked again then too.
#[test]
fn a_refusal_after_a_fit_waits_the_settle() {
    let mut b = asked_on_battery();
    b.params(1_350, BATTERY);
    b.refuse(FailureKind::NoResources);
    assert!(settled(reasked_after_move(&mut b)));

    let mut b = asked_on_battery();
    b.params(1_350, BATTERY);
    b.refuse(FailureKind::Busy);
    b.at(2_100, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: true }));
    let at = reasked_after_move(&mut b);
    assert!(at.is_some() && settled(at), "{at:?}");

    let mut b = asked_on_battery();
    b.refuse(FailureKind::Busy);
    b.params(2_000, BATTERY);
    b.at(2_100, Input::Radio(RadioEvent::ParamsAnswered { link: link(), accepted: true }));
    let at = reasked_after_move(&mut b);
    assert!(at.is_some() && settled(at), "{at:?}");
}

/// An ask of the phone that ends without the central's answer, failed on air or past its deadline,
/// is asked again after the backoff, as one refused at submit is.
#[test]
fn a_phone_ask_that_fails_or_times_out_is_asked_again_after_the_backoff() {
    for failure in [Some(FailureKind::PeerRejected), Some(FailureKind::Timeout), None] {
        let mut b = asked_on_battery();
        let id = b.accept();
        let ended = if let Some(kind) = failure {
            b.at(2_000, Input::Radio(RadioEvent::Done(id, Err(Failure { kind, native: 0 }))));
            2_000
        } else {
            let deadline = b.core.pending().unwrap().deadline.0 + 1_000;
            b.at(deadline, Input::Tick);
            deadline
        };
        assert_eq!(pending(&b), None, "{failure:?}");
        b.tick_until_asked(ended + 10_000);
        assert!(matches!(b.asked, Some(Op::UpdateParams(l, _)) if l == link()), "{failure:?}: {:?}", b.asked);
        assert_eq!(b.now.0 - ended, 1_000, "{failure:?}: after a second's backoff");
    }
}

/// An operation that ends with an event clears its kind's backoff there, as a `Done` would: a
/// hang-up refused once, then ended by its link's end, leaves the next one refused a second's
/// wait, not two.
#[test]
fn a_hang_up_ended_by_its_links_end_clears_its_backoff() {
    use wrist_ble::DisconnectReason;
    let stranger = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    let mut b = Bench::new(cable());
    let mut ended = 1_000;
    for (n, raw) in [0x10, 0x11].into_iter().enumerate() {
        let l = ConnHandle::new(raw);
        let out = b.at(ended, Input::Radio(RadioEvent::LinkUp { link: l, role: LeConnRole::Central, peer: stranger, params: Some(OPENED) }));
        assert_eq!(out.op, Some(Op::Disconnect(l, DisconnectReason::RemoteUserTerminatedConn)), "an orphan is closed");
        let refused = b.now.0;
        b.refuse(FailureKind::NoResources);
        b.tick_until_asked(refused + 10_000);
        assert_eq!((b.asked, b.now.0 - refused), (Some(Op::Disconnect(l, DisconnectReason::RemoteUserTerminatedConn)), 1_000), "link {n}");
        b.accept();
        ended = b.now.0 + 100;
        b.at(ended, Input::Radio(RadioEvent::LinkDown { link: l, reason: Reason::REMOTE_USER_TERMINATED_CONN }));
        ended += 5_000;
    }
}

/// A hang-up whose peer has gone ends only when the link's supervision timeout runs out (Core Vol 6
/// Part B §4.5.2): the core waits it out rather than end it as timed out.
#[test]
fn a_disconnect_waits_out_a_20s_supervision_timeout() {
    use wrist_ble::DisconnectReason;
    let stranger = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    let l = ConnHandle::new(0x10);
    let slow = LinkParams { timeout: Duration::from_u16(2_000), ..OPENED };
    let mut b = Bench::new(cable());
    let out = b.at(1_000, Input::Radio(RadioEvent::LinkUp { link: l, role: LeConnRole::Central, peer: stranger, params: Some(slow) }));
    assert_eq!(out.op, Some(Op::Disconnect(l, DisconnectReason::RemoteUserTerminatedConn)));
    b.accept();
    b.at(21_000, Input::Tick);
    assert_eq!((pending(&b), b.core.counters.timed_out), (Some(Op::Disconnect(l, DisconnectReason::RemoteUserTerminatedConn)), 0));
    b.at(21_000, Input::Radio(RadioEvent::LinkDown { link: l, reason: Reason::CONN_TIMEOUT }));
    assert_eq!((pending(&b), b.core.counters.timed_out), (None, 0));
}

/// A hang-up whose peer never answers times out only past the longest supervision timeout and
/// connection interval.
#[test]
fn a_hang_up_never_answered_times_out_past_the_longest_supervision_timeout() {
    use wrist_ble::DisconnectReason;
    let stranger = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    let l = ConnHandle::new(0x10);
    let mut b = Bench::new(cable());
    let out = b.at(1_000, Input::Radio(RadioEvent::LinkUp { link: l, role: LeConnRole::Central, peer: stranger, params: Some(OPENED) }));
    assert_eq!(out.op, Some(Op::Disconnect(l, DisconnectReason::RemoteUserTerminatedConn)));
    b.accept();
    b.at(37_000, Input::Tick);
    assert_eq!(b.core.counters.timed_out, 0);
    b.at(40_000, Input::Tick);
    assert_eq!(b.core.counters.timed_out, 1);
}

/// A security request asked again while the first waits beside another link's operation waits for
/// it, and the one outcome answers both.
#[test]
fn a_security_request_asked_again_is_answered_by_the_first_ones_outcome() {
    use wrist_ble::{LinkStatus, PairingEvent, PairingStep};
    let stranger = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    let orphan = ConnHandle::new(0x10);
    let mut links = [None; MAX_LINKS];
    links[0] = Some(LinkStatus { link: link(), role: LeConnRole::Peripheral, peer: phone(), encrypted: Some(false) });
    links[1] = Some(LinkStatus { link: orphan, role: LeConnRole::Central, peer: stranger, encrypted: Some(false) });
    let mut b = Bench::new(cable());
    b.phone_up(1_000);
    b.at(1_500, Input::Radio(RadioEvent::LinkUp { link: orphan, role: LeConnRole::Central, peer: stranger, params: Some(OPENED) }));
    b.accept();
    assert_eq!(b.at(6_000, Input::Tick).op, Some(Op::RequestSecurity(link())));
    b.accept();
    b.at(7_000, Input::Snapshot(Ok(Snapshot { at: Instant(7_000), links, advertising: false, scanning: false, initiating: false, anchor: None })));
    assert_eq!(b.run_to(12_900), []);
    let mut after = Vec::new();
    for (ms, input) in [
        (13_000, Input::Radio(RadioEvent::Pairing(PairingEvent { link: link(), step: PairingStep::Complete }))),
        (13_100, Input::Radio(RadioEvent::Encryption { link: link(), on: Ok(true) })),
        (14_000, Input::Radio(RadioEvent::LinkDown { link: orphan, reason: Reason::REMOTE_USER_TERMINATED_CONN })),
    ] {
        if let Some(op) = b.at(ms, input).op {
            after.push(op);
            b.accept();
        }
    }
    after.extend(b.run_to(40_000));
    assert!(!after.contains(&Op::RequestSecurity(link())), "a security request after the pairing completed: {after:?}");
}

/// A security request asked again while the first is in flight waits in the queue, and the
/// first one's outcome, pairing or encryption first, answers it too.
#[test]
fn a_security_request_queued_behind_its_own_is_answered_by_that_ones_outcome() {
    use wrist_ble::{LinkStatus, PairingEvent, PairingStep};
    let paired = RadioEvent::Pairing(PairingEvent { link: link(), step: PairingStep::Complete });
    let encrypted = RadioEvent::Encryption { link: link(), on: Ok(true) };
    for outcome in [[paired, encrypted], [encrypted, paired]] {
        let mut links = [None; MAX_LINKS];
        links[0] = Some(LinkStatus { link: link(), role: LeConnRole::Peripheral, peer: phone(), encrypted: Some(false) });
        let mut b = Bench::new(cable());
        b.phone_up(1_000);
        assert_eq!(b.run_to(6_000), [Op::RequestSecurity(link())]);
        b.at(7_000, Input::Snapshot(Ok(Snapshot { at: Instant(7_000), links, advertising: false, scanning: false, initiating: false, anchor: None })));
        assert_eq!(b.run_to(12_900), []);
        let mut after = Vec::new();
        for (ms, e) in [(13_000, outcome[0]), (13_100, outcome[1])] {
            if let Some(op) = b.at(ms, Input::Radio(e)).op {
                after.push(op);
                b.accept();
            }
        }
        after.extend(b.run_to(40_000));
        assert!(!after.contains(&Op::RequestSecurity(link())), "{after:?}");
    }
}
