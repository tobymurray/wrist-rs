//! The planner's central half: which links it plans for the peripherals, and how it gives way.

mod common;

use common::*;
use wrist_ble::policy::goals::{Goals, PhoneGoal, Want};
use wrist_ble::policy::peripheral::{Peripheral, Stage, StopReason};
use wrist_ble::policy::plan::{fingerprint, Choice, Conflict, Menu, PlanInput, Planner, Refused, Target, TransitionPlanner, Verdict, When};
use wrist_ble::policy::profile::HEART_RATE;
use wrist_ble::policy::{CentralLink, State};
use wrist_ble::{
    Activities, AddrKind, AdvInterval, AdvParams, Admitted, BdAddr, CentralSlot, Change, ConnHandle, ConnParams, Duration, Instant, Micros, PeerAddr, SchedKind,
    Schedule,
};

const ALONE_EVERY: AdvInterval = AdvInterval { min: Duration::from_u16(1_592), max: Duration::from_u16(1_592) };
const BESIDE_EVERY: AdvInterval = AdvInterval { min: Duration::from_u16(3_992), max: Duration::from_u16(3_992) };
const ALONE: AdvParams = ALONE_EVERY.admitting(wrist_ble::Admits::Anyone);
const BESIDE: AdvParams = BESIDE_EVERY.admitting(wrist_ble::Admits::Anyone);
const CONNECTING: ConnParams = ConnParams::new(40, 40, 0, 400, 4).unwrap();
const LIVE: ConnParams = ConnParams::new(400, 400, 0, 600, 4).unwrap();

const fn any() -> When {
    When { power: None, beside_central: None, idle: None }
}

static ADVERTISING: [Choice<AdvInterval>; 2] = [
    Choice { params: ALONE_EVERY, when: When { power: None, beside_central: Some(false), idle: None }, cost_ua: 10 },
    Choice { params: BESIDE_EVERY, when: any(), cost_ua: 5 },
];
static CONNECTING_MENU: [Choice<ConnParams>; 1] = [Choice { params: CONNECTING, when: any(), cost_ua: 60 }];
const LIVE_CABLE: ConnParams = ConnParams::new(200, 200, 0, 600, 4).unwrap();
static LIVE_MENU: [Choice<ConnParams>; 2] = [
    Choice { params: LIVE_CABLE, when: When { power: Some(wrist_ble::policy::goals::Power::Cable), beside_central: None, idle: None }, cost_ua: 14 },
    Choice { params: LIVE, when: any(), cost_ua: 7 },
];
static MENU: Menu = Menu { advertising: &ADVERTISING, connecting: &CONNECTING_MENU, live: &LIVE_MENU, phone: &[] };

/// Admits everything the chip's exclusions allow, giving each link the slot it asks for, but for
/// the limits set.
#[derive(Default)]
struct Slots {
    /// At most this many central links and initiations together.
    centrals: Option<usize>,
    /// No advertising beside a central link or an initiation.
    alone: bool,
}

impl Schedule for Slots {
    fn admit(&self, a: &Activities, c: &Change) -> Result<Admitted, SchedKind> {
        let busy = a.centrals() + usize::from(a.initiating.is_some());
        match *c {
            Change::Advertise(Some(_)) if a.initiating.is_some() => Err(SchedKind::Excluded(wrist_ble::Exclusion::NoAdvertiseWhileInitiating)),
            Change::Initiate(Some(_)) if self.centrals.is_some_and(|n| a.centrals() >= n || a.initiating.is_some()) => Err(SchedKind::NoSlot),
            Change::Advertise(Some(_)) if self.alone && busy > 0 => Err(SchedKind::LengthFailed),
            Change::Initiate(Some(_)) if self.alone && a.advertising.is_some() => Err(SchedKind::LengthFailed),
            Change::Connected => {
                let p = a.initiating.ok_or(SchedKind::NoSlot)?;
                Ok(Admitted { slot: Some(slot(p)), latency_scale: 1 })
            }
            Change::Retime { params, .. } => Ok(Admitted { slot: Some(slot(params)), latency_scale: 1 }),
            _ => Ok(Admitted::AS_ASKED),
        }
    }
}

fn slot(p: ConnParams) -> CentralSlot {
    CentralSlot { interval: p.interval_max(), latency: p.latency(), ce_len: p.ce_len(), offset: Micros(0) }
}

fn second() -> PeerAddr {
    PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([2, 2, 2, 2, 2, 2]) }
}

fn machine(stage: Stage) -> Peripheral {
    let mut m = Peripheral::default();
    m.stage = stage;
    m
}

fn seeking() -> Stage {
    Stage::Seeking { since: t(0), quick: 0 }
}

/// The radio ready, the phone discoverable, and a strap in `stage`.
fn with_strap(stage: Stage) -> State {
    with_peer(ready(t(0)), &HEART_RATE, machine(stage))
}

fn goals_for(state: &State) -> Goals {
    Goals { radio_on: true, peripherals: state.peers.map(|p| p.map(|p| p.want)), ..Goals::OFF }
}

fn plan_with(state: &State, goals: &Goals, schedule: &Slots, refused: &Refused) -> Target {
    TransitionPlanner.plan(&PlanInput { goals, state, caps: CAPS, schedule, menu: &MENU, refused, now: t(0), scan: None })
}

fn plan(state: &State, schedule: &Slots) -> Target {
    plan_with(state, &goals_for(state), schedule, &Refused::EMPTY)
}

fn steps(t: &Target) -> Vec<Change> {
    t.path.iter().collect()
}

/// The strap's link up in slot 0 with `params`.
fn linked(mut state: State, params: ConnParams) -> State {
    let link = ConnHandle::new(0x0802);
    state.radio.central[0] = Some(slot(params));
    state.centrals.links[0] = Some(CentralLink { link, peer: peer(), slot: 0, params, granted: None, asks: wrist_ble::policy::Asks::OPEN });
    state
}

/// The strap's initiation running, for it or for `addr`.
fn initiating(mut state: State, addr: PeerAddr) -> State {
    state.radio.initiating = Some(CONNECTING);
    state.centrals.initiating = Some(wrist_ble::policy::Initiation { slot: 0, peer: addr });
    state
}

#[test]
fn a_sought_strap_is_connected_beside_advertising_that_fits_it() {
    let t = plan(&with_strap(seeking()), &Slots::default());
    assert_eq!(steps(&t), [Change::Advertise(Some(BESIDE)), Change::Initiate(Some(CONNECTING)), Change::Connected]);
    assert_eq!(t.path.first_for(), None);
    assert_eq!((t.phone, t.peripherals[0]), (Verdict::Fits, Verdict::Fits));
}

#[test]
fn advertising_fits_beside_a_central_while_a_strap_is_chosen_and_not_once_it_has_stopped() {
    let cases = [
        (seeking(), BESIDE),
        (Stage::Backoff { until: t(5_000) }, BESIDE),
        (Stage::Stopped(StopReason::RadioBusy(Conflict::Phone)), BESIDE),
        (Stage::Stopped(StopReason::NotFound), ALONE),
        (Stage::Off, ALONE),
    ];
    for (stage, adv) in cases {
        let t = plan(&with_strap(stage), &Slots::default());
        assert_eq!(t.activities.advertising, Some(adv), "{stage:?}");
    }
}

#[test]
fn a_strap_setting_up_keeps_its_link_and_one_delivering_is_retimed() {
    let mut s = linked(with_strap(Stage::Linked { link: ConnHandle::new(0x0802), phase: wrist_ble::policy::peripheral::Phase::Discovering, quick: 0, linked_before: false }), CONNECTING);
    s.radio.advertising = Some(BESIDE);
    assert_eq!(steps(&plan(&s, &Slots::default())), []);
    let mut s = linked(with_strap(Stage::Live { link: ConnHandle::new(0x0802), since: t(0) }), CONNECTING);
    s.radio.advertising = Some(BESIDE);
    let t = plan(&s, &Slots::default());
    assert_eq!(steps(&t), [Change::Retime { slot: 0, params: LIVE }]);
    assert_eq!(t.path.first_for(), Some(0));
    // Held at what it has once its peer refused an update.
    if let Some(c) = s.centrals.links[0].as_mut() {
        c.asks = wrist_ble::policy::Asks::Closed;
    }
    assert_eq!(steps(&plan(&s, &Slots::default())), []);
}

#[test]
fn a_retime_the_chip_refused_is_given_up_for_the_interval_the_link_has() {
    let mut s = linked(with_strap(Stage::Live { link: ConnHandle::new(0x0802), since: t(0) }), CONNECTING);
    s.radio.advertising = Some(BESIDE);
    let mut refused = Refused::EMPTY;
    assert!(refused.insert(fingerprint(&s.radio, &Change::Retime { slot: 0, params: LIVE })));
    let t = plan_with(&s, &goals_for(&s), &Slots::default(), &refused);
    assert_eq!(steps(&t), []);
    assert_eq!((t.phone, t.peripherals[0]), (Verdict::Fits, Verdict::Fits));
}

#[test]
fn no_link_starts_while_the_phone_settles_but_one_under_way_connects() {
    let mut s = with_strap(seeking());
    s.radio.advertising = Some(BESIDE);
    s.centrals.settling = true;
    let t = plan(&s, &Slots::default());
    assert_eq!(steps(&t), []);
    assert_eq!(t.peripherals[0], Verdict::Fits);
    let s = initiating(s, peer());
    assert_eq!(steps(&plan(&s, &Slots::default())), [Change::Connected]);
}

#[test]
fn an_initiation_that_keeps_advertising_from_starting_is_cancelled() {
    // Advertising stopped, the strap's initiation running: waiting for it would leave the watch
    // unreachable for the attempt's deadline, so it is cancelled, advertising starts and the
    // attempt is placed again.
    let s = initiating(with_strap(seeking()), peer());
    let target = plan(&s, &Slots::default());
    let again = [Change::Initiate(Some(CONNECTING)), Change::Connected];
    assert_eq!(steps(&target), [&[Change::Initiate(None), Change::Advertise(Some(BESIDE))][..], &again].concat());
    assert_eq!((target.phone, target.peripherals[0]), (Verdict::Fits, Verdict::Fits));
    // Where the attempt does not fit beside the advertising, it waits for the next plan.
    let target = plan(&s, &Slots { alone: true, ..Slots::default() });
    assert_eq!(steps(&target), [Change::Initiate(None), Change::Advertise(Some(BESIDE))]);
    assert_eq!((target.phone, target.peripherals[0]), (Verdict::Fits, Verdict::Fits));
    // With the phone linked there is no advertising to wait for.
    let mut s = s;
    phone_up(&mut s, t(0));
    assert_eq!(steps(&plan(&s, &Slots::default())), [Change::Connected]);
}

#[test]
fn an_initiation_for_no_one_sought_is_cancelled() {
    let mut s = with_strap(seeking());
    phone_up(&mut s, t(0));
    for s in [initiating(s, second()), initiating(with_peer(s, &HEART_RATE, machine(Stage::Backoff { until: t(5_000) })), peer())] {
        let t = plan(&s, &Slots::default());
        assert_eq!(t.path.first(), Some(Change::Initiate(None)), "{:?}", steps(&t));
    }
}

fn two_straps(priorities: [u8; 2]) -> (State, Goals) {
    let mut s = with_strap(seeking());
    s.peers[1] = Some(wrist_ble::policy::Peer { want: Want { profile: &HEART_RATE, peer: second(), priority: priorities[1] }, machine: machine(seeking()) });
    if let Some(p) = s.peers[0].as_mut() {
        p.want.priority = priorities[0];
    }
    let g = goals_for(&s);
    (s, g)
}

#[test]
fn the_least_important_peripheral_gives_way_first() {
    let one = Slots { centrals: Some(1), alone: false };
    for (priorities, busy) in [([0, 1], 1), ([1, 0], 0), ([0, 0], 1)] {
        let (s, g) = two_straps(priorities);
        let t = plan_with(&s, &g, &one, &Refused::EMPTY);
        let kept = 1 - busy;
        assert_eq!(t.peripherals[busy], Verdict::Busy(Conflict::Phone), "{priorities:?}");
        assert_eq!(t.peripherals[kept], Verdict::Fits, "{priorities:?}");
        assert_eq!(t.path.iter().filter(|c| matches!(c, Change::Initiate(Some(_)))).count(), 1, "{priorities:?}");
    }
}

#[test]
fn outside_a_workout_the_phone_is_kept_and_in_one_the_peripheral() {
    let alone = Slots { centrals: None, alone: true };
    let s = with_strap(seeking());
    let g = goals_for(&s);
    let t = plan_with(&s, &g, &alone, &Refused::EMPTY);
    assert_eq!((t.phone, t.peripherals[0]), (Verdict::Fits, Verdict::Busy(Conflict::Phone)));
    assert_eq!(t.activities.advertising, Some(ALONE));
    let t = plan_with(&s, &Goals { workout: true, ..g }, &alone, &Refused::EMPTY);
    assert_eq!((t.phone, t.peripherals[0]), (Verdict::Busy(Conflict::Peripheral), Verdict::Fits));
    assert_eq!(t.activities.advertising, None);
    assert!(t.path.iter().any(|c| matches!(c, Change::Initiate(Some(_)))), "{:?}", steps(&t));
}

#[test]
fn with_the_phone_linked_a_peripheral_that_cannot_fit_is_refused_not_the_phones() {
    let mut s = with_strap(seeking());
    phone_up(&mut s, t(0));
    let t = plan(&s, &Slots { centrals: Some(0), alone: false });
    assert_eq!((t.phone, t.peripherals[0]), (Verdict::Fits, Verdict::Busy(Conflict::Refused)));
    // Nor a second phone's, were one wanted beside the first.
    let g = goals_for(&s);
    let beside = Goals { phone: PhoneGoal { beside: true, ..g.phone }, ..g };
    let t = plan_with(&s, &beside, &Slots { centrals: Some(0), alone: false }, &Refused::EMPTY);
    assert_eq!((t.phone, t.peripherals[0]), (Verdict::Fits, Verdict::Busy(Conflict::Refused)));
}

#[test]
fn with_nothing_admitted_the_phone_is_refused_and_the_plan_gives_up_in_bounded_rounds() {
    struct Nothing;
    impl Schedule for Nothing {
        fn admit(&self, _: &Activities, c: &Change) -> Result<Admitted, SchedKind> {
            match c {
                Change::Advertise(Some(_)) | Change::Initiate(Some(_)) => Err(SchedKind::NoSlot),
                _ => Ok(Admitted::AS_ASKED),
            }
        }
    }
    let (s, g) = two_straps([0, 1]);
    let t = TransitionPlanner.plan(&PlanInput { goals: &Goals { workout: true, ..g }, state: &s, caps: CAPS, schedule: &Nothing, menu: &MENU, refused: &Refused::EMPTY, now: t(0), scan: None });
    assert_eq!(t.phone, Verdict::Busy(Conflict::Refused));
    assert_eq!(t.peripherals, [Verdict::Busy(Conflict::Phone), Verdict::Busy(Conflict::Phone), Verdict::NotWanted]);
    assert_eq!(t.activities.advertising, None);
}

#[test]
fn the_live_interval_is_the_menus_for_the_power_source() {
    let mut s = linked(with_strap(Stage::Live { link: ConnHandle::new(0x0802), since: t(0) }), CONNECTING);
    s.radio.advertising = Some(BESIDE);
    let battery = plan(&s, &Slots::default());
    assert_eq!(steps(&battery), [Change::Retime { slot: 0, params: LIVE }]);
    let cable = plan_with(&s, &Goals { power: wrist_ble::policy::goals::Power::Cable, ..goals_for(&s) }, &Slots::default(), &Refused::EMPTY);
    assert!(steps(&cable).contains(&Change::Retime { slot: 0, params: LIVE_CABLE }), "{:?}", steps(&cable));
}

/// A strap between attempts holds no link, but is chosen: advertising that cannot fit beside a
/// central link has it give way.
#[test]
fn a_chosen_strap_with_no_link_gives_way_too() {
    struct NotBeside;
    impl Schedule for NotBeside {
        fn admit(&self, _: &Activities, c: &Change) -> Result<Admitted, SchedKind> {
            match c {
                Change::Advertise(Some(a)) if *a == BESIDE => Err(SchedKind::NoSlot),
                _ => Ok(Admitted::AS_ASKED),
            }
        }
    }
    let s = with_strap(Stage::Backoff { until: t(5_000) });
    let t = TransitionPlanner.plan(&PlanInput { goals: &goals_for(&s), state: &s, caps: CAPS, schedule: &NotBeside, menu: &MENU, refused: &Refused::EMPTY, now: t(0), scan: None });
    assert_eq!((t.phone, t.peripherals[0], t.activities.advertising), (Verdict::Fits, Verdict::Busy(Conflict::Phone), Some(ALONE)));
}

#[test]
fn an_initiation_cancelled_to_no_avail_still_gives_way() {
    struct NoAdvertising;
    impl Schedule for NoAdvertising {
        fn admit(&self, _: &Activities, c: &Change) -> Result<Admitted, SchedKind> {
            match c {
                Change::Advertise(Some(_)) => Err(SchedKind::NoSlot),
                _ => Ok(Admitted::AS_ASKED),
            }
        }
    }
    let s = initiating(with_strap(seeking()), peer());
    let t = TransitionPlanner.plan(&PlanInput { goals: &goals_for(&s), state: &s, caps: CAPS, schedule: &NoAdvertising, menu: &MENU, refused: &Refused::EMPTY, now: t(0), scan: None });
    assert_eq!((t.phone, t.peripherals[0]), (Verdict::Busy(Conflict::Refused), Verdict::Busy(Conflict::Phone)));
}

fn t(ms: u64) -> Instant {
    Instant(ms)
}

/// Beside a phone's link the watch is reached already, so advertising for a second may stop and
/// start again however long the chip takes; with no phone linked that gap is not allowed.
#[test]
fn beside_a_phones_link_advertising_may_stop_to_change() {
    fn slow(k: wrist_ble::OpKind) -> wrist_ble::Millis {
        wrist_ble::Millis((CAPS.op_deadline)(k).0 + wrist_ble::policy::invariants::REACHABLE_GAP.0)
    }
    let caps = wrist_ble::Capabilities { op_deadline: slow, ..*CAPS };
    let odd = AdvParams { interval_min: Duration::from_u16(800), interval_max: Duration::from_u16(800), ..ALONE };
    let plan = |s: &State| {
        let g = Goals { radio_on: true, phone: PhoneGoal { beside: true, ..Goals::OFF.phone }, ..Goals::OFF };
        TransitionPlanner.plan(&PlanInput { goals: &g, state: s, caps: &caps, schedule: &Slots::default(), menu: &MENU, refused: &Refused::EMPTY, now: t(0), scan: None })
    };
    let mut s = ready(t(0));
    s.radio.advertising = Some(odd);
    assert!(!steps(&plan(&s)).iter().any(|c| matches!(c, Change::Advertise(Some(_)))), "{:?}", steps(&plan(&s)));
    phone_up(&mut s, t(0));
    let wanted = plan(&s);
    assert!(matches!(steps(&wanted)[..], [Change::Advertise(None), Change::Advertise(Some(a))] if a != odd), "{:?}", steps(&wanted));
    assert_eq!(wanted.phone, Verdict::Fits);
}
