//! A change of plan as single operations, in an order the driver's [`Schedule`] admits at every
//! step and that keeps the watch reachable.

use crate::{Activities, AdvParams, Change, ConnParams, Instant, Millis, OpKind, ScanParams, Schedule, MAX_LINKS};

use crate::policy::goals::MAX_PERIPHERALS;
use crate::policy::invariants::REACHABLE_GAP;
use crate::policy::plan::{fingerprint, Refused};

/// The most steps one transition takes: an initiation cancelled, advertising and a scan stopped
/// and started, each peripheral's link opened in two, and every link no peripheral holds closed.
pub const MAX_STEPS: usize = 5 + 2 * MAX_PERIPHERALS + MAX_LINKS;

/// Orderings tried before a transition is given up as having none.
pub const SEARCH_BUDGET: u32 = 4_096;

/// What the planner wants running, with the parameters asked rather than those granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Plan {
    pub advertising: Option<AdvParams>,
    pub scanning: Option<ScanParams>,
    /// Each wanted peripheral's central link.
    pub links: [Option<ConnParams>; MAX_PERIPHERALS],
}

/// A peripheral's central link: the slot the chip gave it, and what it asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Link {
    pub slot: u8,
    pub params: ConnParams,
}

/// What runs: the activities as the chip admitted them, and whose each central slot is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Placed {
    pub activities: Activities,
    pub links: [Option<Link>; MAX_PERIPHERALS],
    /// The peripheral the initiation in [`Activities::initiating`] is for; `None` with one
    /// running is an initiation no peripheral wants, which a transition cancels first.
    pub initiating: Option<usize>,
}

impl Placed {
    /// `activities` with no link of a peripheral's among them.
    #[must_use]
    pub const fn unlinked(activities: Activities) -> Self {
        Self { activities, links: [None; MAX_PERIPHERALS], initiating: None }
    }

    /// The plan this already is.
    #[must_use]
    pub fn plan(&self) -> Plan {
        Plan { advertising: self.activities.advertising, scanning: self.activities.scanning, links: self.links.map(|l| l.map(|l| l.params)) }
    }
}

/// The steps, in the order to take them, each with the peripheral whose link it opens, closes or
/// re-times.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Path {
    steps: [Option<Change>; MAX_STEPS],
    whose: [Option<u8>; MAX_STEPS],
}

impl Path {
    pub const EMPTY: Self = Self { steps: [None; MAX_STEPS], whose: [None; MAX_STEPS] };

    #[must_use]
    pub fn first(&self) -> Option<Change> {
        self.steps[0]
    }

    /// The peripheral the first step is for, if it is for one.
    #[must_use]
    pub fn first_for(&self) -> Option<usize> {
        self.whose[0].map(usize::from)
    }

    pub fn iter(&self) -> impl Iterator<Item = Change> + '_ {
        self.steps.iter().map_while(|s| *s)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.iter().count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.steps[0].is_none()
    }

    fn push(&mut self, c: Change, whose: Option<usize>) {
        if let Some(i) = self.steps.iter().position(Option::is_none) {
            self.steps[i] = Some(c);
            self.whose[i] = whose.and_then(|w| u8::try_from(w).ok());
        }
    }

    fn pop(&mut self) {
        if let Some(i) = self.steps.iter().rposition(Option::is_some) {
            self.steps[i] = None;
            self.whose[i] = None;
        }
    }
}

/// What a transition must respect besides the schedule.
#[derive(Clone, Copy)]
pub struct Rules<'a> {
    pub schedule: &'a dyn Schedule,
    /// Starts the chip refused: none is taken from the state it was refused in while that stands.
    pub refused: &'a Refused,
    pub now: Instant,
    /// The latest each step's operation ends, which a gap in advertising lasts through.
    pub deadline: fn(OpKind) -> Millis,
    /// No phone link: the transition may leave the watch without connectable advertising for at
    /// most [`REACHABLE_GAP`] in all (I1).
    pub reachable: bool,
    /// The phone's link is settling, so no central link starts.
    pub settling: bool,
}

/// Steps from `from` to `to`, each admitted beside the state before it, with no quarantined start
/// and the gap I1 allows, and what runs after them; `None` if no ordering within
/// [`SEARCH_BUDGET`] has them all.
#[must_use]
pub fn transition(from: &Placed, to: &Plan, rules: &Rules<'_>) -> Option<(Path, Placed)> {
    let (steps, n) = steps(from, to, rules.schedule);
    let steps = &steps[..n];
    if rules.settling && steps.iter().flatten().any(|s| matches!(s.change, Change::Initiate(Some(_)))) {
        return None;
    }
    let mut search = Search { rules, steps, path: Path::EMPTY, budget: SEARCH_BUDGET };
    let end = search.from([false; MAX_STEPS], from, 0)?;
    Some((search.path, end))
}

/// One step, and the steps it must follow.
#[derive(Clone, Copy, Debug)]
struct Step {
    change: Change,
    after: [Option<usize>; 2],
    /// The peripheral whose link this opens, closes or re-times.
    link: Option<usize>,
}

/// The steps a transition is made of, in the order tried first: stops, advertising's start,
/// re-times, opens, the scan's start.
fn steps(from: &Placed, to: &Plan, schedule: &dyn Schedule) -> ([Option<Step>; MAX_STEPS], usize) {
    let mut out = [None; MAX_STEPS];
    let mut n = 0;
    let mut add = |change: Change, after: [Option<usize>; 2], link: Option<usize>| {
        out[n] = Some(Step { change, after, link });
        n += 1;
        n - 1
    };
    let running = from.activities.initiating.is_some();
    let advertising = from.activities.advertising != to.advertising;
    let start_adv = to.advertising.filter(|_| advertising);
    let blocks = |p| schedule.admit(&from.activities, &Change::Advertise(Some(p))).is_err();
    // An initiation whose link is still wanted is left to connect, unless the chip will not start
    // advertising beside it.
    let kept = from.initiating.filter(|&i| running && from.links[i].is_none() && to.links.get(i).copied().flatten().is_some() && !start_adv.is_some_and(blocks));
    let cancel = (running && kept.is_none()).then(|| add(Change::Initiate(None), [None; 2], from.initiating));
    // A central link no peripheral holds is closed: the safe baseline has none.
    for (slot, c) in from.activities.central.iter().enumerate() {
        let held = from.links.iter().flatten().any(|l| usize::from(l.slot) == slot);
        if let (Some(_), false, Ok(slot)) = (c, held, u8::try_from(slot)) {
            add(Change::Close { slot }, [None; 2], None);
        }
    }
    for (i, (had, want)) in from.links.iter().zip(&to.links).enumerate() {
        if let (Some(l), None) = (had, want) {
            add(Change::Close { slot: l.slot }, [None; 2], Some(i));
        }
    }
    let stop_adv = (advertising && from.activities.advertising.is_some()).then(|| add(Change::Advertise(None), [None; 2], None));
    let scanning = from.activities.scanning != to.scanning;
    let stop_scan = (scanning && from.activities.scanning.is_some()).then(|| add(Change::Scan(None), [None; 2], None));
    let started = start_adv.map(|p| add(Change::Advertise(Some(p)), [stop_adv, None], None));
    for (i, (had, want)) in from.links.iter().zip(&to.links).enumerate() {
        match (had, want) {
            (Some(l), Some(p)) if l.params != *p => {
                add(Change::Retime { slot: l.slot, params: *p }, [None; 2], Some(i));
            }
            (None, Some(_)) if kept == Some(i) => {
                add(Change::Connected, [None; 2], Some(i));
            }
            (None, Some(p)) => {
                // Opened before advertising starts, it would be cancelled by the next plan to start it.
                let open = add(Change::Initiate(Some(*p)), [cancel, started], Some(i));
                add(Change::Connected, [Some(open), None], Some(i));
            }
            _ => {}
        }
    }
    if let (true, Some(p)) = (scanning, to.scanning) {
        add(Change::Scan(Some(p)), [stop_scan, None], None);
    }
    (out, n)
}

/// A stop leads towards the safe baseline, so it is never quarantined: a refused one is the
/// baseline refused.
const fn stops(c: &Change) -> bool {
    matches!(c, Change::Advertise(None) | Change::Scan(None) | Change::Initiate(None) | Change::Close { .. })
}

/// The operation whose deadline a step can last, for the gap it leaves: `Connected` waits as long
/// as the attempt.
const fn kind(c: &Change) -> Option<OpKind> {
    match c {
        Change::Advertise(_) => Some(OpKind::Advertise),
        Change::Scan(_) => Some(OpKind::Scan),
        Change::Initiate(Some(_)) | Change::Connected => Some(OpKind::Connect),
        Change::Initiate(None) => Some(OpKind::CancelConnect),
        Change::Retime { .. } => Some(OpKind::UpdateParams),
        Change::Close { .. } => Some(OpKind::Disconnect),
        Change::PeripheralUp | Change::PeripheralDown => None,
    }
}

fn connectable(a: &Activities) -> bool {
    a.advertising.is_some_and(|a| a.connectable())
}

struct Search<'a, 'r> {
    rules: &'a Rules<'r>,
    steps: &'a [Option<Step>],
    path: Path,
    budget: u32,
}

impl Search<'_, '_> {
    /// Depth first from `at`, with `done` the steps taken and `gap` the time unreachable so far.
    fn from(&mut self, done: [bool; MAX_STEPS], at: &Placed, gap: u32) -> Option<Placed> {
        if done[..self.steps.len()].iter().all(|&d| d) {
            return Some(*at);
        }
        for (k, step) in self.steps.iter().enumerate() {
            let Some(step) = step else { continue };
            if done[k] || step.after.iter().flatten().any(|&a| !done[a]) {
                continue;
            }
            if self.budget == 0 {
                return None;
            }
            self.budget -= 1;
            let Some((next, gap)) = self.take(at, step, gap) else { continue };
            self.path.push(step.change, step.link);
            let mut then = done;
            then[k] = true;
            if let Some(end) = self.from(then, &next, gap) {
                return Some(end);
            }
            self.path.pop();
        }
        None
    }

    /// `step` taken from `at`, if the rules allow it there.
    fn take(&self, at: &Placed, step: &Step, gap: u32) -> Option<(Placed, u32)> {
        let r = self.rules;
        let change = step.change;
        let admitted = r.schedule.admit(&at.activities, &change).ok()?;
        if !stops(&change) && r.refused.contains(fingerprint(&at.activities, &change), r.now) {
            return None;
        }
        let activities = at.activities.with(&change, &admitted).ok()?;
        let gap = if r.reachable && !connectable(&at.activities) { gap + kind(&change).map_or(0, |k| (r.deadline)(k).0) } else { gap };
        if gap > REACHABLE_GAP.0 {
            return None;
        }
        let mut links = at.links;
        let mut initiating = at.initiating;
        if let Some(i) = step.link {
            links[i] = match change {
                Change::Connected => {
                    let slot = at.activities.central.iter().position(Option::is_none)?;
                    Some(Link { slot: u8::try_from(slot).ok()?, params: at.activities.initiating? })
                }
                Change::Retime { slot, params } => Some(Link { slot, params }),
                Change::Close { .. } => None,
                _ => links[i],
            };
        }
        // An initiation a path opens connects within it.
        if matches!(change, Change::Initiate(None) | Change::Connected) {
            initiating = None;
        }
        Some((Placed { activities, links, initiating }, gap))
    }
}
