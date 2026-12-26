//! The planner's interface: goals in, the radio's target out, chosen only from configurations the
//! driver's [`Schedule`] admits.

use core::hash::{Hash, Hasher};

use crate::{Activities, Admits, AdvInterval, Capabilities, Change, ConnParams, Instant, Millis, Op, OpId, PeerAddr, ScanParams, Schedule};

use crate::policy::transition::{transition, Link, Path, Placed, Plan, Rules};

use crate::policy::chip::Chip;
use crate::policy::peripheral::Stage;
use crate::policy::phone::PhoneLink;

use crate::policy::goals::{Goals, Power, MAX_PERIPHERALS};
use crate::policy::{Asks, State};

/// What the planner decided for one goal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Verdict {
    NotWanted,
    Fits,
    Busy(Conflict),
}

/// What the radio is busy with instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Conflict {
    Phone,
    Peripheral,
    Scan,
    Transfer,
    /// Every option the model admits has been refused by the chip.
    Refused,
    Capacity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlanHealth {
    Ok,
    Infeasible(Conflict),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// What runs once [`Self::path`] has been taken.
    pub activities: Activities,
    /// The steps to the target from what runs now, each admitted beside the one before.
    pub path: Path,
    pub phone: Verdict,
    pub peripherals: [Verdict; MAX_PERIPHERALS],
    pub scan: Verdict,
}

/// One option on the driver's menu, with the conditions it is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice<P> {
    pub params: P,
    pub when: When,
    /// Estimated average current above the floor, in µA.
    pub cost_ua: u16,
}

/// `None` matches either.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct When {
    pub power: Option<Power>,
    pub beside_central: Option<bool>,
    pub idle: Option<bool>,
}

impl When {
    #[must_use]
    pub fn matches(&self, power: Power, beside_central: bool, idle: bool) -> bool {
        self.power.is_none_or(|p| p == power)
            && self.beside_central.is_none_or(|b| b == beside_central)
            && self.idle.is_none_or(|i| i == idle)
    }
}

/// The driver's options for each activity, most preferred first.
#[derive(Clone, Copy, Debug)]
pub struct Menu {
    pub advertising: &'static [Choice<AdvInterval>],
    /// A central link while it connects and discovers.
    pub connecting: &'static [Choice<ConnParams>],
    /// A central link once it delivers readings.
    pub live: &'static [Choice<ConnParams>],
    /// What this device asks of the phone's link, as its peripheral.
    pub phone: &'static [Choice<ConnParams>],
}

/// The first of `menu`'s links for `power`.
pub(crate) fn pick(menu: &[Choice<ConnParams>], power: Power) -> Option<ConnParams> {
    menu.iter().find(|c| c.when.power.is_none_or(|p| p == power)).map(|c| c.params)
}

pub struct PlanInput<'a> {
    pub goals: &'a Goals,
    pub state: &'a State,
    pub caps: &'a Capabilities,
    pub schedule: &'a dyn Schedule,
    pub menu: &'a Menu,
    pub refused: &'a Refused,
    pub now: Instant,
    /// The scan the goals want run now.
    pub scan: Option<ScanParams>,
    /// The phone whose turn it is, which advertising takes in place of every bonded central; `None`
    /// unless [`crate::policy::engine::Core::takes_turns`].
    pub alone: Option<PeerAddr>,
}

/// A pure function from goals and what is running to the target.
pub trait Planner {
    fn plan(&self, input: &PlanInput<'_>) -> Target;
}

/// Plans each wanted peripheral's central link from its machine's stage, and the phones'
/// advertising as the first menu option a [`transition`] reaches beside them, for whoever
/// [`crate::policy::pairing::Pairing::admits`] says, or [`PlanInput::alone`] of them: with no
/// phone linked, and beside one's link while the goals want a second, the chip has room for its
/// link and no pairing is under way or waited for.
///
/// A scan wanted runs beside them, in place of any initiation, and does not start while the
/// phone's link settles.
///
/// When no transition reaches that, the plan gives way, in this order:
/// 1. beside a phone's link, advertising, since the watch is reached already;
/// 2. links are kept at the interval they have rather than re-timed;
/// 3. the scan, told it is busy;
/// 4. in a workout, the phone gives way: advertising stops, shown as busy with a peripheral;
/// 5. peripherals give way, the least important first, each told it is busy; outside a workout
///    the watch stays reachable before any peripheral is kept.
#[derive(Clone, Copy, Debug, Default)]
pub struct TransitionPlanner;

impl Planner for TransitionPlanner {
    fn plan(&self, i: &PlanInput<'_>) -> Target {
        let (g, s) = (i.goals, i.state);
        let mut target = Target {
            activities: s.radio,
            path: Path::EMPTY,
            phone: Verdict::NotWanted,
            peripherals: [Verdict::NotWanted; MAX_PERIPHERALS],
            scan: if i.scan.is_some() { Verdict::Fits } else { Verdict::NotWanted },
        };
        for (v, w) in target.peripherals.iter_mut().zip(&g.peripherals) {
            if w.is_some() {
                *v = Verdict::Fits;
            }
        }
        if !g.radio_on || !matches!(s.chip.state, Chip::Ready(_)) {
            return target;
        }
        let (from, held) = placed(s);
        let rules = Rules { schedule: i.schedule, refused: i.refused, now: i.now, deadline: i.caps.op_deadline, reachable: true, settling: s.centrals.settling };
        let mut links = wanted(i, &from, held);
        let mut scan = i.scan.filter(|_| s.radio.scanning.is_some() || !s.centrals.settling);
        let mut chosen = s.peers.map(|p| p.is_some_and(|p| !matches!(p.machine.stage, Stage::Off | Stage::Stopped(_))));
        let advertises = advertises(i).is_some();
        let conflict = if advertises && !s.phones.any() { Conflict::Phone } else { Conflict::Refused };
        let found = |target: &mut Target, links: &[Option<ConnParams>; MAX_PERIPHERALS], scan: Option<ScanParams>, chosen: [bool; MAX_PERIPHERALS], hidden: bool| {
            let Some(((path, end), phone)) = attempt(i, &from, (links, scan), chosen, &rules, hidden) else { return false };
            target.path = path;
            target.activities = end.activities;
            target.phone = phone;
            true
        };
        if found(&mut target, &links, scan, chosen, false) {
            return target;
        }
        // 1. Advertising beside a phone's link.
        let hidden = advertises && s.phones.any();
        if hidden && found(&mut target, &links, scan, chosen, true) {
            return target;
        }
        // 2. Links kept at the interval they have.
        let kept = keep(&from, links);
        if kept != links {
            links = kept;
            if found(&mut target, &links, scan, chosen, hidden) {
                return target;
            }
        }
        // 3. The scan.
        if scan.take().is_some() {
            target.scan = Verdict::Busy(if links.iter().any(Option::is_some) { Conflict::Peripheral } else { conflict });
            if found(&mut target, &links, scan, chosen, hidden) {
                return target;
            }
        }
        // 4 and 5. In a workout the phone, then each peripheral, the least important first.
        for _ in 0..MAX_PERIPHERALS {
            if g.workout && advertises && links.iter().any(Option::is_some) && found(&mut target, &links, scan, chosen, true) {
                return target;
            }
            let Some(k) = least_wanted(g, &links, chosen) else { break };
            links[k] = None;
            chosen[k] = false;
            target.peripherals[k] = Verdict::Busy(conflict);
            if found(&mut target, &links, scan, chosen, hidden) {
                return target;
            }
        }
        // Not even reachability alone.
        target.activities.advertising = None;
        target.phone = if s.phones.any() {
            Verdict::Fits
        } else if g.phone.discoverable {
            Verdict::Busy(Conflict::Refused)
        } else {
            Verdict::NotWanted
        };
        target
    }
}

/// Whom advertising for a phone takes, if the goals want it and pairing takes anyone.
fn advertises(i: &PlanInput<'_>) -> Option<Admits> {
    let (g, s) = (i.goals.phone, i.state);
    let beside = g.beside && !s.pairing.one_phone(i.now) && !s.phones.links().any(PhoneLink::is_pairing);
    s.pairing.admits(i.now).filter(|_| g.discoverable && (beside || !s.phones.any()))
}

/// What runs, with each peripheral's link and initiation placed, and whether the peer refused to
/// have each link re-timed.
fn placed(s: &State) -> (Placed, [bool; MAX_PERIPHERALS]) {
    let mut from = Placed::unlinked(s.radio);
    let mut held = [false; MAX_PERIPHERALS];
    for (k, p) in s.peers.iter().enumerate() {
        let Some(c) = p.and_then(|p| p.machine.link()).and_then(|l| s.centrals.link(l)) else { continue };
        from.links[k] = Some(Link { slot: c.slot, params: c.params });
        held[k] = c.asks == Asks::Closed;
    }
    from.initiating = s.centrals.initiating.and_then(|i| {
        let p = s.peers.get(i.slot).copied().flatten()?;
        (p.want.peer == i.peer && matches!(p.machine.stage, Stage::Seeking { .. }) && s.radio.initiating.is_some()).then_some(i.slot)
    });
    (from, held)
}

/// Each peripheral's link as its stage needs it: opened at the connecting interval while sought
/// or busy, kept while set up, the live interval once it delivers; none opens while the phone's
/// link settles, nor one whose connections are spent, and none opens or stays opening while a
/// scan is wanted.
fn wanted(input: &PlanInput<'_>, from: &Placed, held: [bool; MAX_PERIPHERALS]) -> [Option<ConnParams>; MAX_PERIPHERALS] {
    let state = input.state;
    let power = input.goals.power;
    let pick = |menu| pick(menu, power);
    let mut out = [None; MAX_PERIPHERALS];
    for (slot, peer) in state.peers.iter().enumerate() {
        let Some(peer) = peer else { continue };
        let have = from.links[slot];
        out[slot] = match peer.machine.stage {
            Stage::Seeking { .. } | Stage::Busy(_) => match have {
                Some(link) => Some(link.params),
                None if input.scan.is_some() || ((state.centrals.settling || state.centrals.paced[slot]) && from.initiating != Some(slot)) => None,
                None => pick(input.menu.connecting),
            },
            Stage::Linked { .. } => have.map(|link| link.params),
            Stage::Live { .. } => have.map(|link| if held[slot] { link.params } else { pick(input.menu.live).unwrap_or(link.params) }),
            _ => None,
        };
    }
    out
}

/// The transition to `links` and `scan` with the phone's advertising beside them, and the phone's verdict;
/// `hidden` plans no advertising, and advertising fits beside a central link while any
/// peripheral is `chosen`, linked or not, so that it is not re-timed at each attempt.
#[allow(clippy::too_many_arguments, reason = "the plan's parts, each its own")]
fn attempt(
    i: &PlanInput<'_>,
    from: &Placed,
    (links, scanning): (&[Option<ConnParams>; MAX_PERIPHERALS], Option<ScanParams>),
    chosen: [bool; MAX_PERIPHERALS],
    rules: &Rules<'_>,
    hidden: bool,
) -> Option<((Path, Placed), Verdict)> {
    let (g, s) = (i.goals, i.state);
    let to = |advertising| Plan { advertising, scanning, links: *links };
    let phone = s.phones.any();
    let (Some(admits), false) = (advertises(i), hidden) else {
        // Stopping is the safe baseline, which is never quarantined.
        let verdict = match (phone, hidden) {
            (true, _) => Verdict::Fits,
            (false, true) => Verdict::Busy(Conflict::Peripheral),
            (false, false) => Verdict::NotWanted,
        };
        return transition(from, &to(None), &Rules { reachable: false, ..*rules }).map(|f| (f, verdict));
    };
    // Links no peripheral holds are closed on the way, so advertising need not fit beside them.
    let beside_central = links.iter().any(Option::is_some) || chosen.iter().any(|&c| c);
    // The wearer waits on a window they opened, so it advertises as on the cable, battery or not.
    let power = if s.pairing.until(i.now).is_some() { Power::Cable } else { g.power };
    let rules = Rules { reachable: !phone, ..*rules };
    let reach = |admits| i.menu.advertising.iter().filter(|c| c.when.matches(power, beside_central, false)).find_map(|c| transition(from, &to(Some(c.params.admitting(admits))), &rules));
    i.alone.and_then(|p| reach(Admits::One(p))).or_else(|| reach(admits)).map(|f| (f, Verdict::Fits))
}

/// `links` with each link that runs kept at the interval it has.
fn keep(from: &Placed, mut links: [Option<ConnParams>; MAX_PERIPHERALS]) -> [Option<ConnParams>; MAX_PERIPHERALS] {
    for (want, have) in links.iter_mut().zip(&from.links) {
        if let (Some(w), Some(h)) = (want.as_mut(), have) {
            *w = h.params;
        }
    }
    links
}

/// The peripheral to give up first: the least important, the last of equals.
fn least_wanted(g: &Goals, links: &[Option<ConnParams>; MAX_PERIPHERALS], chosen: [bool; MAX_PERIPHERALS]) -> Option<usize> {
    (0..MAX_PERIPHERALS).filter(|&k| links[k].is_some() || chosen[k]).max_by_key(|&k| (g.peripherals[k].map_or(u8::MAX, |w| w.priority), k))
}

/// An operation in flight, until its terminal event or its deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    pub id: OpId,
    pub op: Op,
    pub deadline: Instant,
}

/// A refused configuration: the activities and the change the chip would not take.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Fingerprint(pub u64);

/// What a change replaces is left out, so that one refused setting is not tried again from each
/// setting it would have replaced; so is the time base, which a refusal may show to be other than
/// recorded.
#[must_use]
pub fn fingerprint(current: &Activities, change: &Change) -> Fingerprint {
    let mut base = *current;
    match change {
        Change::Advertise(_) => base.advertising = None,
        Change::Scan(_) => base.scanning = None,
        _ => {}
    }
    base.base = None;
    let mut h = Fnv(Fnv::OFFSET);
    base.hash(&mut h);
    change.hash(&mut h);
    Fingerprint(h.finish())
}

/// 64-bit FNV-1a.
struct Fnv(u64);

impl Fnv {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
}

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(Fnv::PRIME);
        }
    }
}

/// Refused configurations kept at once.
pub const REFUSED_CAPACITY: usize = 32;

/// A refused configuration is not chosen again for this long, doubled each time it is refused
/// again up to [`REFUSED_AT_MOST`]: a refusal may be of what the chip was doing just then.
pub const REFUSED_FOR: Millis = Millis::mins(1);
pub const REFUSED_AT_MOST: Millis = Millis(REFUSED_FOR.0 << 6);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Refusal {
    of: Fingerprint,
    until: Instant,
    wait: Millis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    set: [Option<Refusal>; REFUSED_CAPACITY],
}

impl Refused {
    pub const EMPTY: Self = Self { set: [None; REFUSED_CAPACITY] };

    /// False when full of refusals that still stand: the caller escalates rather than forget one.
    pub fn insert(&mut self, f: Fingerprint, now: Instant) -> bool {
        let before = self.set.iter().flatten().find(|r| r.of == f).map(|r| r.wait);
        self.remove(f);
        let wait = before.map_or(REFUSED_FOR, |w| Millis((w.0 * 2).min(REFUSED_AT_MOST.0)));
        let free = self.set.iter().position(Option::is_none).or_else(|| self.set.iter().position(|r| r.is_some_and(|r| r.until <= now)));
        let Some(i) = free else { return false };
        self.set[i] = Some(Refusal { of: f, until: now + wait, wait });
        true
    }

    /// The chip took `f`.
    pub fn remove(&mut self, f: Fingerprint) {
        for r in &mut self.set {
            r.take_if(|r| r.of == f);
        }
    }

    #[must_use]
    pub fn contains(&self, f: Fingerprint, now: Instant) -> bool {
        self.set.iter().flatten().any(|r| r.of == f && now < r.until)
    }

    /// When the next refusal stops standing.
    #[must_use]
    pub fn next(&self, now: Instant) -> Option<Instant> {
        self.set.iter().flatten().map(|r| r.until).filter(|&t| t > now).min()
    }

    pub fn clear(&mut self) {
        *self = Self::EMPTY;
    }
}
