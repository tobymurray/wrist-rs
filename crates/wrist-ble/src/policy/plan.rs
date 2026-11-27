//! The planner's interface: goals in, the radio's target out, chosen only from configurations the
//! driver's [`Schedule`] admits.

use core::hash::{Hash, Hasher};

use crate::{Activities, AdvParams, Capabilities, Change, ConnParams, Instant, Op, OpId, Schedule};

use crate::policy::transition::{transition, Link, Path, Placed, Plan, Rules};

use crate::policy::chip::Chip;
use crate::policy::peripheral::{Stage, StopReason};
use crate::policy::phone::Phone;

use crate::policy::goals::{Goals, Power, MAX_PERIPHERALS};
use crate::policy::State;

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
    pub advertising: &'static [Choice<AdvParams>],
    /// A central link while it connects and discovers.
    pub connecting: &'static [Choice<ConnParams>],
    /// A central link once it delivers readings.
    pub live: &'static [Choice<ConnParams>],
    /// What this device asks of the phone's link, as its peripheral.
    pub phone: &'static [Choice<ConnParams>],
}

pub struct PlanInput<'a> {
    pub goals: &'a Goals,
    pub state: &'a State,
    pub caps: &'a Capabilities,
    pub schedule: &'a dyn Schedule,
    pub menu: &'a Menu,
    pub refused: &'a Refused,
    pub now: Instant,
}

/// A pure function from goals and what is running to the target.
pub trait Planner {
    fn plan(&self, input: &PlanInput<'_>) -> Target;
}

/// Plans each wanted peripheral's central link from its machine's stage, and the phone's
/// advertising as the first menu option a [`transition`] reaches beside them.
///
/// When no transition reaches that, the plan gives way, in this order:
/// 1. an initiation still waiting for its peer is cancelled, so that advertising can start, and
///    started again beside it on the next plan;
/// 2. links are kept at the interval they have rather than re-timed;
/// 3. in a workout, the phone gives way: advertising stops, shown as busy with a peripheral;
/// 4. peripherals give way, the least important first, each told it is busy; outside a workout
///    the watch stays reachable before any peripheral is kept (DESIGN §9.2, question 5).
#[derive(Clone, Copy, Debug, Default)]
pub struct TransitionPlanner;

impl Planner for TransitionPlanner {
    fn plan(&self, i: &PlanInput<'_>) -> Target {
        let (g, s) = (i.goals, i.state);
        let mut target = Target { activities: s.radio, path: Path::EMPTY, phone: Verdict::NotWanted, peripherals: [Verdict::NotWanted; MAX_PERIPHERALS] };
        for (v, w) in target.peripherals.iter_mut().zip(&g.peripherals) {
            if w.is_some() {
                *v = Verdict::Fits;
            }
        }
        if !g.radio_on || !matches!(s.chip.state, Chip::Ready(_)) {
            return target;
        }
        let (from, held) = placed(s);
        let rules = Rules { schedule: i.schedule, refused: i.refused, deadline: i.caps.op_deadline, reachable: true, settling: s.centrals.settling };
        let mut links = wanted(i, &from, held);
        let mut chosen = s.peers.map(|p| p.is_some_and(|p| match p.machine.stage {
            Stage::Off => false,
            Stage::Stopped(r) => matches!(r, StopReason::RadioBusy(_)),
            _ => true,
        }));
        let advertises = !matches!(s.phone, Phone::Up(_)) && g.phone.discoverable;
        let conflict = if advertises { Conflict::Phone } else { Conflict::Refused };
        let mut cancelled = false;
        let mut kept = false;
        let mut hidden = false;
        // Each round gives up one thing; there are this many to give up at most.
        for _ in 0..GIVE_WAY_ROUNDS {
            if let Some((found, phone)) = attempt(i, &from, &links, chosen, &rules, hidden) {
                target.path = found.0;
                target.activities = found.1.activities;
                target.phone = phone;
                return target;
            }
            if let Some(k) = from.initiating.filter(|&k| !cancelled && links[k].is_some()) {
                cancelled = true;
                links[k] = None;
                continue;
            }
            if !kept && retimes(&from, &links) {
                kept = true;
                for (want, have) in links.iter_mut().zip(&from.links) {
                    if let (Some(w), Some(h)) = (want.as_mut(), have) {
                        *w = h.params;
                    }
                }
                continue;
            }
            if g.workout && advertises && !hidden && links.iter().any(Option::is_some) {
                hidden = true;
                continue;
            }
            hidden = false;
            match least_wanted(g, &links, chosen).filter(|&k| links[k].is_some() || chosen[k]) {
                Some(k) => {
                    links[k] = None;
                    chosen[k] = false;
                    target.peripherals[k] = Verdict::Busy(conflict);
                }
                None => break,
            }
        }
        // Not even reachability alone.
        target.activities.advertising = None;
        target.phone = if matches!(s.phone, Phone::Up(_)) {
            Verdict::Fits
        } else if g.phone.discoverable {
            Verdict::Busy(Conflict::Refused)
        } else {
            Verdict::NotWanted
        };
        target
    }
}

/// The planner's rounds of giving way: the cancel, the kept intervals, and the phone and each
/// peripheral twice over, once with advertising and once without.
const GIVE_WAY_ROUNDS: usize = 3 + 2 * MAX_PERIPHERALS;

/// What runs, with each peripheral's link and initiation placed, and whether the peer refused to
/// have each link re-timed.
fn placed(s: &State) -> (Placed, [bool; MAX_PERIPHERALS]) {
    let mut from = Placed::unlinked(s.radio);
    let mut held = [false; MAX_PERIPHERALS];
    for (k, p) in s.peers.iter().enumerate() {
        let Some(c) = p.and_then(|p| p.machine.link()).and_then(|l| s.centrals.link(l)) else { continue };
        from.links[k] = Some(Link { slot: c.slot, params: c.params });
        held[k] = c.held;
    }
    from.initiating = s.centrals.initiating.and_then(|(k, addr)| {
        let p = s.peers.get(k).copied().flatten()?;
        (p.want.peer == addr && matches!(p.machine.stage, Stage::Seeking { .. }) && s.radio.initiating.is_some()).then_some(k)
    });
    (from, held)
}

/// Each peripheral's link as its stage needs it: one opened at the connecting interval while it
/// is sought (or busy, to judge whether it would now fit), kept as it is while it is set up,
/// re-timed to the live interval once it delivers, and none otherwise. While the phone's link
/// settles no link is opened but the one already being.
fn wanted(input: &PlanInput<'_>, from: &Placed, held: [bool; MAX_PERIPHERALS]) -> [Option<ConnParams>; MAX_PERIPHERALS] {
    let state = input.state;
    let power = input.goals.power;
    let pick = |menu: &[Choice<ConnParams>]| menu.iter().find(|c| c.when.power.is_none_or(|p| p == power)).map(|c| c.params);
    let mut out = [None; MAX_PERIPHERALS];
    for (slot, peer) in state.peers.iter().enumerate() {
        let Some(peer) = peer else { continue };
        let have = from.links[slot];
        out[slot] = match peer.machine.stage {
            Stage::Seeking { .. } | Stage::Stopped(StopReason::RadioBusy(_)) => match have {
                Some(link) => Some(link.params),
                None if state.centrals.settling && from.initiating != Some(slot) => None,
                None => pick(input.menu.connecting),
            },
            Stage::Linked { .. } => have.map(|link| link.params),
            Stage::Live { .. } => have.map(|link| if held[slot] { link.params } else { pick(input.menu.live).unwrap_or(link.params) }),
            _ => None,
        };
    }
    out
}

/// The transition to `links` with the phone's advertising beside them, and the phone's verdict;
/// `hidden` plans no advertising, the phone giving way to a workout's peripherals. Advertising
/// is chosen to fit beside a central link while any peripheral is `chosen`, linked or not, so
/// that it is not re-timed each time one is sought (DESIGN §9.2, question 7).
#[allow(clippy::too_many_arguments, reason = "the plan's parts, each its own")]
fn attempt(
    i: &PlanInput<'_>,
    from: &Placed,
    links: &[Option<ConnParams>; MAX_PERIPHERALS],
    chosen: [bool; MAX_PERIPHERALS],
    rules: &Rules<'_>,
    hidden: bool,
) -> Option<((Path, Placed), Verdict)> {
    let (g, s) = (i.goals, i.state);
    let to = |advertising| Plan { advertising, scanning: from.activities.scanning, links: *links };
    let phone = matches!(s.phone, Phone::Up(_));
    if phone || !g.phone.discoverable || hidden {
        // Stopping is the safe baseline, which is never quarantined.
        let verdict = match (phone, hidden) {
            (true, _) => Verdict::Fits,
            (false, true) => Verdict::Busy(Conflict::Peripheral),
            (false, false) => Verdict::NotWanted,
        };
        return transition(from, &to(None), &Rules { reachable: false, ..*rules }).map(|f| (f, verdict));
    }
    // Links no peripheral holds are closed on the way, so advertising need not fit beside them.
    let beside_central = links.iter().any(Option::is_some) || chosen.iter().any(|&c| c);
    i.menu.advertising.iter().filter(|c| c.when.matches(g.power, beside_central, false)).find_map(|c| transition(from, &to(Some(c.params)), rules)).map(|f| (f, Verdict::Fits))
}

/// Whether `links` re-times a link that runs.
fn retimes(from: &Placed, links: &[Option<ConnParams>; MAX_PERIPHERALS]) -> bool {
    from.links.iter().zip(links).any(|(have, want)| matches!((have, want), (Some(h), Some(w)) if h.params != *w))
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
/// setting it would have replaced.
#[must_use]
pub fn fingerprint(current: &Activities, change: &Change) -> Fingerprint {
    let mut base = *current;
    match change {
        Change::Advertise(_) => base.advertising = None,
        Change::Scan(_) => base.scanning = None,
        _ => {}
    }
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

/// Refused configurations the planner may not choose again until they are forgotten.
pub const REFUSED_CAPACITY: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    set: [Option<Fingerprint>; REFUSED_CAPACITY],
}

impl Refused {
    pub const EMPTY: Self = Self { set: [None; REFUSED_CAPACITY] };

    /// False when full: the caller escalates rather than forget a refusal.
    pub fn insert(&mut self, f: Fingerprint) -> bool {
        if self.contains(f) {
            return true;
        }
        match self.set.iter_mut().find(|s| s.is_none()) {
            Some(slot) => {
                *slot = Some(f);
                true
            }
            None => false,
        }
    }

    #[must_use]
    pub fn contains(&self, f: Fingerprint) -> bool {
        self.set.contains(&Some(f))
    }

    pub fn clear(&mut self) {
        *self = Self::EMPTY;
    }
}
