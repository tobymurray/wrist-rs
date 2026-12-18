//! The core in one step: inputs in, at most one operation out, with the time it must next run.

use crate::{
    Activities, Admitted, Capabilities, Cccd, CentralSlot, Change, CharRef, ChipInfo, ConnHandle, ConnParams, DisconnectReason, DiscoverWhat, Failure,
    FailureKind, Fault, Instant, LeConnRole, LinkParams, Micros, Millis, Op, OpId, OpKind, Outcome, PairingStep, PeerAddr, RadioEvent, ResetCause,
    ScanParams, Schedule, ServiceRef, SixDigits, Snapshot, Reason,
};

use crate::policy::chip::{self, Chip, StartId};
use crate::policy::goals::{Goals, MAX_PERIPHERALS};
use crate::policy::invariants::{self, Invariant, REACHABLE_GAP};
use crate::policy::peripheral::{self, Ctx, Peripheral, Stage, StopReason, Then};
use crate::policy::phone::{self, Phone, PhoneLink, Security, Step, ASK_TO_PAIR_AFTER, PHONE_LINK_BYTES};
use crate::policy::plan::{self, fingerprint, Fingerprint, Menu, Pending, PlanHealth, PlanInput, Planner, Refused, Target, TransitionPlanner, Verdict};
use crate::policy::transition::Path;
use crate::policy::tally::{Restart, Tally};
use crate::policy::{Asks, CentralLink, Centrals, Initiation, Peer, State};

#[derive(Clone, Copy, Debug)]
pub enum Input {
    Radio(RadioEvent),
    Goals(Goals),
    /// The radio's answer to the operation the last step asked for.
    Submitted(Result<OpId, Failure>),
    /// The bring-up a step asked for with [`chip::Action::Start`] ended, the start named. An
    /// answer to a start that is no longer the one in flight is ignored.
    Started(StartId, Result<ChipInfo, Fault>),
    /// The snapshot the last step asked for.
    Snapshot(Result<Snapshot, Fault>),
    /// The user's answer to the phone's comparison of these digits.
    Answer(SixDigits, bool),
    /// The driver's passkey for the phone's pairing that wants one.
    Passkey(SixDigits),
    /// The driver will not let the phone's pairing bond.
    RefusePairing,
    /// The user asked to try a stopped peripheral again.
    Retry(usize),
    /// The user asked for the radio again after a fault.
    RetryRadio,
    /// The driver's bring-up stopped at a step after the chip had booted, or the chip never
    /// answered: the start failed, though the chip's boot told the core it was up.
    StartFailed,
    /// The console's ask of the phone's link (`ble interval now`), in place of the menu's until that
    /// link ends, a resync finds it, or the menu's ask changes; ignored with no phone link.
    IntervalNow(ConnParams),
    Tick,
}

/// What to tell the user or the log, beyond the status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tell {
    /// The phone has lost its bond with this device.
    BondLost(ConnHandle),
    /// The phone holds a key this device has lost.
    OldKey(ConnHandle),
    /// The chip refused what its model admitted; the configuration is not tried again for now.
    Divergence { kind: OpKind, native: u16 },
    /// A peer's request for new parameters was refused.
    RefusedPeerRequest(ConnHandle),
    /// An invariant broke ([`invariants::WATCHED`]).
    Alarm(Invariant),
}

/// Why the core asks the phone for nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Omitted {
    /// [`Phone::may_ask_params`] says no, or the link is pairing.
    NotOpen,
    /// The link's parameters already fit the ask.
    Fits,
    /// The console's ask, which the core has made already.
    Asked,
    Closed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outputs {
    /// Submit this, and answer with [`Input::Submitted`] exactly once, before the core can ask
    /// for another: until that answer it asks for nothing more, whatever else it is told. Once
    /// accepted, the operation ends in a [`RadioEvent::Done`] or the event its kind ends with
    /// ([`OpKind::ends_with_event`]); if neither comes by [`Capabilities::op_deadline`] and a
    /// second's grace, the core ends it itself as timed out.
    pub op: Option<Op>,
    /// Bring the chip up (answer with [`Input::Started`], naming the start) or hold it in reset.
    pub chip: Option<chip::Action>,
    /// Take a snapshot, and answer with [`Input::Snapshot`].
    pub snapshot: bool,
    pub tell: [Option<Tell>; 2],
    /// Step again with [`Input::Tick`] by then, if nothing else comes first.
    pub next: Option<Instant>,
    /// [`Self::op`] is the phone link's own, outside I2's count: its first ask for the want, or
    /// the advertising after it ends.
    pub own: bool,
}

impl Outputs {
    fn tell(&mut self, t: Tell) {
        self.try_tell(t);
    }

    /// Whether `t` found a slot.
    fn try_tell(&mut self, t: Tell) -> bool {
        self.tell.iter_mut().find(|s| s.is_none()).map(|slot| *slot = Some(t)).is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub submitted: u32,
    pub refused: u32,
    pub divergences: u32,
    pub failed: u32,
    pub timed_out: u32,
    pub unknown_events: u32,
    pub resets: u32,
    pub update_failures: u32,
    pub audit_mismatches: u32,
    pub mic_failures: u32,
    pub instant_passed: u32,
    pub refused_peer_requests: u32,
    /// Asks of the phone for parameters, beyond the first on a link and want.
    pub reasks: u32,
    /// Times the chip said busy until [`BUSY_BUDGET`] ran out, and was restarted.
    pub busy_spent: u32,
    /// Operations the queue had no room for, or gave up to an answer.
    pub dropped: u32,
}

/// Waits before an operation kind that failed is tried again: 1 s, doubling to 32 s.
#[derive(Clone, Copy, Debug, Default)]
struct Backoff {
    failures: u8,
    until: Option<Instant>,
    /// Refusals running that waiting out cannot be expected to end.
    refused: u8,
}

/// Refusals of one kind running, none of them busy, before the chip is restarted; of one link's
/// asks, before it is asked nothing more.
pub const REFUSALS: u8 = 6;

const KINDS: usize = 17;

fn kind_index(k: OpKind) -> usize {
    k as usize
}

/// Ops the machines asked for, issued in order as the radio frees up: room for a parameter answer
/// on every link, the phone's rebond and numeric answers, and its security request.
const QUEUE: usize = MAX_PERIPHERALS + 4;

/// A central link's ask when neither the core's initiation nor the chip's grant gives one.
const UNKNOWN_LINK: ConnParams = ConnParams::new(40, 40, 0, 400, 4).unwrap();

#[allow(clippy::struct_excessive_bools, reason = "each is one thing the core keeps between steps")]
#[derive(Clone)]
pub struct Core<'a> {
    pub state: State,
    pub counters: Counters,
    pub tally: Tally,
    goals: Goals,
    caps: &'a Capabilities,
    schedule: &'a dyn Schedule,
    menu: &'a Menu,
    refused: Refused,
    last_refused: Option<Fingerprint>,
    target: Target,
    /// Asked for, and not yet answered by [`Input::Submitted`].
    asked: Option<Op>,
    /// The link of the operation asked, or of the one in flight, went before the chip answered,
    /// by its end or as a resync found it: its failure is the link's end, not a failure.
    asked_link_went: bool,
    pending_link_went: bool,
    /// The operation in flight that holds the radio; only what [`may_pass`] goes out beside it.
    pending: Option<Pending>,
    /// Operations that went out past [`Self::pending`], with whether their link went first.
    passed: [Option<(Pending, bool)>; QUEUE],
    queue: [Option<Op>; QUEUE],
    backoff: [Backoff; KINDS],
    /// The phone link's parameters, and where the ask of it for the want stands.
    phone_params: Option<LinkParams>,
    phone_ask: Option<PhoneAsk>,
    phone_asks: Asks,
    /// An ask refused busy waits until this for the central's answer to the one before
    /// (HARDWARE.md).
    phone_busy_until: Option<Instant>,
    /// The console's ask ([`Input::IntervalNow`]) and the phone link it is for.
    console: Option<(ConnHandle, ConnParams)>,
    /// Busy refusals the chip may still give before it is restarted, and when one came back.
    busy: Bucket,
    retry: [bool; MAX_PERIPHERALS],
    snapshot: bool,
    /// A snapshot failed: another is asked for then, and how many have failed running.
    snapshot_retry: Option<Instant>,
    snapshot_failures: u8,
    /// Advertising may be on air that the core has no record of: an advertising operation's
    /// outcome was lost, or a snapshot found it.
    advertising_unknown: bool,
    /// When goals or power last changed, or the chip came up.
    pub settled_since: Instant,
    /// Which of [`invariants::WATCHED`] have their alarm told and still broken.
    alarms: [bool; invariants::WATCHED.len()],
    /// The peripheral the operation asked is for, when it opens a link.
    asked_for: Option<usize>,
    /// Each peripheral's link as far as it has been set up.
    gatt: [Gatt; MAX_PERIPHERALS],
    /// Connections each peripheral may still be tried with (I2).
    connects: [Pace; MAX_PERIPHERALS],
    /// The phone accepted an ask of its link, whose new parameters have yet to come: central
    /// starts wait until then.
    phone_update_until: Option<Instant>,
    scan: ScanRun,
    own: Own,
}

/// The asks a phone link's coming and going make its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Own {
    /// The phone link the radio reported up, until the want is first judged on it.
    params: Option<ConnHandle>,
    /// That judgement asked, in this step.
    asked: bool,
    /// The radio reported the phone link down, until the advertising after it or a plan without.
    advertise: bool,
}

impl Own {
    /// Whether `op`, asked this step, is the link's own.
    fn claim(&mut self, op: Option<Op>) -> bool {
        let asked = core::mem::take(&mut self.asked);
        match op {
            Some(Op::UpdateParams(..)) => asked,
            Some(Op::Advertise(Some(_))) => core::mem::take(&mut self.advertise),
            _ => false,
        }
    }
}

/// How far the scan the goals want has run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ScanRun {
    /// When the chip took it.
    since: Option<Instant>,
    over: bool,
    /// A scan this core stopped, whose end the chip may still report.
    stop_owed: bool,
}

/// The bytes [`Core::phone_record`] writes at most.
pub const PHONE_RECORD: usize = PHONE_LINK_BYTES + 7;

/// The bytes [`Core::central_record`] writes before the characteristics.
const CENTRAL_HEAD: usize = 13;
/// Where in them the peer's address is.
pub const CENTRAL_ADDR: core::ops::Range<usize> = 3..9;
/// The characteristics [`Core::central_record`] holds at most, so that a flight record keeps it
/// whole.
const CENTRAL_CHARS: usize = 2;
/// The room [`Core::central_record`] is given.
pub const CENTRAL_RECORD: usize = 48;

/// The ask of the phone's link for one want.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PhoneAsk {
    want: ConnParams,
    /// When the want was judged or last asked.
    at: Instant,
    asks: u8,
    stands: Ask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    /// Asked, and the link has not fitted the want since.
    Asked,
    /// The link has fitted the want, asked for or not: a move off it is asked again after the
    /// settle.
    Held,
    /// The last ask ended without the central's answer while the link did not fit: asked again
    /// after the backoff.
    Refused,
}

/// The characteristics of one profile set up on a link, at most.
pub const MAX_SUBSCRIBE: usize = 4;

/// How far one peripheral's link has been set up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Gatt {
    link: Option<ConnHandle>,
    service: Option<ServiceRef>,
    chars: [Option<CharRef>; MAX_SUBSCRIBE],
    subscribed: u8,
    /// A procedure on the link is in flight: ATT runs one at a time.
    busy: bool,
    secure_asked: bool,
}

/// Connections to one peripheral: a burst of this many, then one each [`CONNECT_REFILL`] (I2).
pub const CONNECT_BUDGET: u8 = 6;
pub const CONNECT_REFILL: Millis = Millis::secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pace {
    tokens: u8,
    since: Instant,
}

impl Pace {
    const FULL: Self = Self { tokens: CONNECT_BUDGET, since: Instant(0) };

    fn refilled(self, now: Instant) -> Self {
        if self.tokens >= CONNECT_BUDGET {
            return Self { tokens: CONNECT_BUDGET, since: now };
        }
        let back = now.since(self.since).0 / CONNECT_REFILL.0;
        let tokens = u8::try_from((u32::from(self.tokens) + back).min(u32::from(CONNECT_BUDGET))).unwrap_or(CONNECT_BUDGET);
        let since = if tokens >= CONNECT_BUDGET { now } else { self.since + Millis(back * CONNECT_REFILL.0) };
        Self { tokens, since }
    }

    fn ready(self, now: Instant) -> bool {
        self.refilled(now).tokens > 0
    }

    fn take(self, now: Instant) -> Self {
        let r = self.refilled(now);
        Self { tokens: r.tokens.saturating_sub(1), since: r.since }
    }

    /// When the next connection may be tried, if none may now.
    fn next(self, now: Instant) -> Option<Instant> {
        let r = self.refilled(now);
        (r.tokens == 0).then_some(r.since + CONNECT_REFILL)
    }
}

/// Everything the core keeps between steps, without what it was made with.
impl core::fmt::Debug for Core<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Core")
            .field("state", &self.state)
            .field("counters", &self.counters)
            .field("tally", &self.tally)
            .field("goals", &self.goals)
            .field("refused", &self.refused)
            .field("last_refused", &self.last_refused)
            .field("target", &self.target)
            .field("asked", &self.asked)
            .field("asked_link_went", &self.asked_link_went)
            .field("pending_link_went", &self.pending_link_went)
            .field("pending", &self.pending)
            .field("passed", &self.passed)
            .field("queue", &self.queue)
            .field("backoff", &self.backoff)
            .field("phone_params", &self.phone_params)
            .field("phone_ask", &self.phone_ask)
            .field("phone_asks", &self.phone_asks)
            .field("phone_busy_until", &self.phone_busy_until)
            .field("console", &self.console)
            .field("busy", &self.busy)
            .field("retry", &self.retry)
            .field("snapshot", &self.snapshot)
            .field("snapshot_retry", &self.snapshot_retry)
            .field("snapshot_failures", &self.snapshot_failures)
            .field("advertising_unknown", &self.advertising_unknown)
            .field("settled_since", &self.settled_since)
            .field("alarms", &self.alarms)
            .field("asked_for", &self.asked_for)
            .field("gatt", &self.gatt)
            .field("connects", &self.connects)
            .field("phone_update_until", &self.phone_update_until)
            .field("scan", &self.scan)
            .field("own", &self.own)
            .finish_non_exhaustive()
    }
}

impl<'a> Core<'a> {
    #[must_use]
    pub fn new(caps: &'a Capabilities, schedule: &'a dyn Schedule, menu: &'a Menu) -> Self {
        Self {
            state: State::OFF,
            counters: Counters::default(),
            tally: Tally::NEW,
            goals: Goals::OFF,
            caps,
            schedule,
            menu,
            refused: Refused::EMPTY,
            last_refused: None,
            target: Target {
                activities: Activities::IDLE,
                path: Path::EMPTY,
                phone: Verdict::NotWanted,
                peripherals: [Verdict::NotWanted; MAX_PERIPHERALS],
                scan: Verdict::NotWanted,
            },
            asked: None,
            pending: None,
            passed: [None; QUEUE],
            queue: [None; QUEUE],
            backoff: [Backoff::default(); KINDS],
            phone_params: None,
            phone_ask: None,
            phone_asks: Asks::OPEN,
            phone_busy_until: None,
            console: None,
            busy: Bucket::FULL,
            retry: [false; MAX_PERIPHERALS],
            snapshot: false,
            snapshot_retry: None,
            snapshot_failures: 0,
            advertising_unknown: false,
            settled_since: Instant(0),
            alarms: [false; invariants::WATCHED.len()],
            asked_link_went: false,
            pending_link_went: false,
            asked_for: None,
            gatt: [Gatt::default(); MAX_PERIPHERALS],
            connects: [Pace::FULL; MAX_PERIPHERALS],
            phone_update_until: None,
            scan: ScanRun::default(),
            own: Own { params: None, asked: false, advertise: false },
        }
    }

    /// What the planner last asked the radio for.
    #[must_use]
    pub fn target(&self) -> &Target {
        &self.target
    }

    #[must_use]
    pub fn goals(&self) -> &Goals {
        &self.goals
    }

    /// The operation in flight that holds the radio.
    #[must_use]
    pub fn pending(&self) -> Option<&Pending> {
        self.pending.as_ref()
    }

    /// The operations in flight that went out past [`Self::pending`].
    pub fn passed(&self) -> impl Iterator<Item = &Pending> {
        self.passed.iter().flatten().map(|(p, _)| p)
    }

    pub fn step(&mut self, now: Instant, input: Input) -> Outputs {
        let mut out = Outputs::default();
        let phone = self.state.phone.link();
        match input {
            Input::Radio(e) => self.event(now, e, &mut out),
            Input::Goals(g) => self.set_goals(now, g, &mut out),
            Input::Submitted(r) => self.submitted(now, r, &mut out),
            Input::Started(id, r) if self.state.chip.starting() == Some(id) => match r {
                Ok(info) => {
                    self.state.chip = self.state.chip.step(self.caps, now, chip::Event::Ready(info)).0;
                    self.forget_radio(now);
                    self.state.phone = self.state.phone.step(now, phone::Event::RadioOn).0;
                    self.settled_since = now;
                    self.peers(now, peripheral::Event::RadioUp);
                }
                Err(_) => self.chip(now, chip::Event::StartFailed, &mut out),
            },
            Input::Started(..) => {}
            Input::Snapshot(r) => self.resync(now, r),
            Input::Answer(value, yes) => self.phone(now, phone::Event::Answer(value, yes), &mut out),
            Input::Passkey(key) => self.phone(now, phone::Event::Passkey(key), &mut out),
            Input::RefusePairing => self.phone(now, phone::Event::Refuse, &mut out),
            Input::Retry(i) => {
                if let Some(r) = self.retry.get_mut(i) {
                    *r = true;
                }
            }
            Input::RetryRadio => self.chip(now, chip::Event::Retry, &mut out),
            Input::StartFailed => self.chip(now, chip::Event::StartFailed, &mut out),
            Input::IntervalNow(p) => {
                if let Some(link) = self.state.phone.link() {
                    self.console = Some((link, p));
                }
            }
            Input::Tick => {
                self.chip(now, chip::Event::Tick, &mut out);
                self.phone(now, phone::Event::Tick, &mut out);
                self.peers(now, peripheral::Event::Tick);
                self.expire(now);
                if self.snapshot_retry.is_some_and(|t| now >= t) {
                    self.snapshot_retry = None;
                    self.snapshot = true;
                }
            }
        }
        // A phone link a resync found gone has gone as surely as one whose end was seen.
        if let (Input::Snapshot(_), Some(link)) = (input, phone) {
            if self.state.phone.link() != Some(link) {
                self.went(link);
            }
        }
        // The console's ask ends with its link.
        if self.console.is_some_and(|(l, _)| self.state.phone.link() != Some(l)) {
            self.console = None;
        }
        self.spend(now, &mut out);
        self.reconcile(now, &mut out);
        out.next = self.deadline(now);
        out.own = self.own.claim(out.op);
        let starting = matches!(self.state.chip.state, Chip::Starting { .. }) && self.goals.phone.discoverable;
        self.own.advertise &= starting || self.target.activities.advertising.is_some();
        self.tally.step(now, &input, &self.state, out.op.filter(|_| !out.own));
        // Judged after the reconciler, against the plan for this step's state, and with this
        // step's operation counted.
        self.watch(now, &mut out);
        out
    }

    /// The core's record as I1–I3 are judged on it.
    #[must_use]
    pub fn record(&self, now: Instant) -> invariants::Record {
        invariants::Record {
            ready: matches!(self.state.chip.state, Chip::Ready(_)) && self.state.plan == PlanHealth::Ok,
            radio_on: self.goals.radio_on,
            phone_linked: self.state.phone.link().is_some(),
            planned: self.target.activities.advertising,
            observed: self.state.radio.advertising,
            silent_since: self.state.silent_since,
            settled_since: self.settled_since,
            commands: self.tally.commands_within(now),
        }
    }

    /// An alarm when an invariant of [`invariants::WATCHED`] breaks: told once and counted, each
    /// on its own, and again only after it has cleared. Nothing more: a burst of operations from
    /// outside is no fault of the chip, and a chip that is stuck is restarted by the busy budget,
    /// a refused baseline and the start deadline.
    fn watch(&mut self, now: Instant, out: &mut Outputs) {
        let record = self.record(now);
        for (told, watched) in self.alarms.iter_mut().zip(invariants::WATCHED) {
            let broken = record.broken(watched, now, *told);
            // Told when its tell finds a slot; this step's others may have taken both.
            if broken && !*told && out.try_tell(Tell::Alarm(watched)) {
                self.tally.alarm(watched);
                *told = true;
            }
            *told &= broken;
        }
    }

    /// A link has gone: its queued operations with it, which could only fail, and its asked or
    /// in-flight one's failure is the link's end.
    fn went(&mut self, link: ConnHandle) {
        self.unqueue(|op| op.link() == Some(link));
        self.asked_link_went |= self.asked.is_some_and(|op| op.link() == Some(link));
    }

    fn unqueue(&mut self, gone: impl Fn(&Op) -> bool) {
        let mut kept = [None; QUEUE];
        for (slot, op) in kept.iter_mut().zip(self.queue.iter().flatten().filter(|op| !gone(op))) {
            *slot = Some(*op);
        }
        self.queue = kept;
    }

    /// A security request's outcome, which answers every request for its link, queued or in flight.
    fn secured(&mut self, link: ConnHandle) {
        let ends = |op: &Op| op.kind() == OpKind::RequestSecurity && op.link() == Some(link);
        self.end_pending(ends);
        self.unqueue(ends);
    }

    fn set_goals(&mut self, now: Instant, g: Goals, out: &mut Outputs) {
        let was = self.goals;
        self.goals = g;
        // The console's ask ends where the menu's own ask changes.
        if plan::pick(self.menu.phone, was.phone.link) != plan::pick(self.menu.phone, g.phone.link) {
            self.console = None;
        }
        if was.power != g.power || was.phone != g.phone || was.radio_on != g.radio_on {
            self.settled_since = now;
        }
        if was.scan != g.scan {
            self.scan = ScanRun { stop_owed: self.scan.stop_owed, ..ScanRun::default() };
        }
        if g.radio_on && !was.radio_on {
            self.chip(now, chip::Event::RadioOn, out);
        } else if !g.radio_on && was.radio_on {
            self.chip(now, chip::Event::RadioOff, out);
            self.phone(now, phone::Event::RadioOff, out);
            self.forget_radio(now);
        }
        for i in 0..MAX_PERIPHERALS {
            match (self.state.peers[i].as_mut(), g.peripherals[i]) {
                (Some(p), Some(w)) if p.want.peer == w.peer && core::ptr::eq(p.want.profile, w.profile) => p.want = w,
                (Some(_), _) => self.peer_step(now, i, peripheral::Event::Unwant),
                (None, _) => self.fill(now, i),
            }
        }
    }

    /// The slot given to the peripheral the goals want there, if any.
    fn fill(&mut self, now: Instant, i: usize) {
        if let Some(w) = self.goals.peripherals[i] {
            self.state.peers[i] = Some(Peer { want: w, machine: Peripheral::default() });
            self.peer_step(now, i, peripheral::Event::Want);
        }
    }

    fn chip(&mut self, now: Instant, e: chip::Event, out: &mut Outputs) {
        let was = self.state.chip.state;
        let (next, action) = self.state.chip.step(self.caps, now, e);
        self.state.chip = next;
        if let Some(a) = action {
            // A start that cuts short a chip starting or up, whatever the event: a reset, a
            // failure, a refusal, a missed deadline. Those the host asks for, and a fault's
            // hourly retry, start a chip that was off or given up on.
            if matches!(a, chip::Action::Start(_)) && matches!(was, Chip::Starting { .. } | Chip::Ready(_)) {
                self.counters.resets += 1;
                self.tally.restart(Restart::of(e));
            }
            self.forget_radio(now);
            out.chip = Some(a);
        }
    }

    /// The chip reset by itself, ending the phone's link as a hang-up would.
    fn chip_reset(&mut self, now: Instant, cause: ResetCause, out: &mut Outputs) {
        self.own.advertise |= self.state.phone.link().is_some();
        self.chip(now, chip::Event::Reset(cause), out);
        self.forget_radio(now);
    }

    /// Every link, operation and refusal goes with the chip.
    fn forget_radio(&mut self, now: Instant) {
        self.own.params = None;
        if let Some(link) = self.state.phone.link() {
            self.state.phone = self.state.phone.step(now, phone::Event::LinkDown(link)).0;
        }
        for i in 0..MAX_PERIPHERALS {
            if let Some(link) = self.state.peers[i].and_then(|p| p.machine.link()) {
                self.peer_step(now, i, peripheral::Event::LinkDown(link, Reason::HARDWARE_FAILURE));
            }
        }
        self.state.radio = Activities::IDLE;
        self.scan = ScanRun { over: self.scan.over || self.scan.since.is_some(), ..ScanRun::default() };
        self.state.centrals = Centrals::NONE;
        self.gatt = [Gatt::default(); MAX_PERIPHERALS];
        self.snapshot_retry = None;
        self.snapshot_failures = 0;
        self.advertising_unknown = false;
        self.state.silent_since = now;
        self.refused.clear();
        self.last_refused = None;
        self.asked = None;
        self.pending = None;
        self.passed = [None; QUEUE];
        self.queue = [None; QUEUE];
        self.backoff = [Backoff::default(); KINDS];
        self.busy = Bucket::FULL;
        self.forget_phone_params();
    }

    fn phone(&mut self, now: Instant, e: phone::Event, out: &mut Outputs) {
        let (next, actions) = self.state.phone.step(now, e);
        self.state.phone = next;
        for a in actions.iter() {
            match a {
                phone::Action::RequestSecurity(l) => self.enqueue(Op::RequestSecurity(l)),
                phone::Action::ConfirmNumeric(l, yes) => self.enqueue(Op::ConfirmNumeric(l, yes)),
                phone::Action::Passkey(l, key) => self.enqueue(Op::Passkey(l, key)),
                phone::Action::AllowRebond(l) => self.enqueue(Op::AllowRebond(l)),
                phone::Action::TellBondLost(l) => out.tell(Tell::BondLost(l)),
                phone::Action::TellOldKey(l) => out.tell(Tell::OldKey(l)),
            }
        }
    }

    /// An answer the chip waits on takes the place of a queued request when the queue is full.
    fn enqueue(&mut self, op: Op) {
        if self.queue.contains(&Some(op)) {
            return;
        }
        let free = self.queue.iter().position(Option::is_none);
        let slot = free.or_else(|| self.queue.iter().rposition(|q| answers(op.kind()) && q.is_some_and(|q| !answers(q.kind()))));
        match slot {
            Some(i) => {
                self.counters.dropped += u32::from(free.is_none());
                self.queue[i] = Some(op);
            }
            None => self.counters.dropped += 1,
        }
    }

    fn event(&mut self, now: Instant, e: RadioEvent, out: &mut Outputs) {
        match e {
            // Up without a start, so without its links or its configuration: a reset. While a
            // start is in flight its own answer says how it went.
            RadioEvent::Ready(_) => self.event(now, RadioEvent::ChipReset(ResetCause::PowerOn), out),
            RadioEvent::ChipReset(cause) => self.chip_reset(now, cause, out),
            RadioEvent::Done(id, r) => self.done(now, id, r, out),
            RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer, params } => {
                if self.state.phone.link().is_none() {
                    // A link ends advertising, whatever an advertising op still in flight reports.
                    self.end_pending(|op| op.kind() == OpKind::Advertise);
                    self.phone(now, phone::Event::LinkUp(link, peer), out);
                    self.forget_phone_params();
                    self.phone_params = params;
                    self.own = Own { params: Some(link), ..Own::default() };
                }
                self.state.radio.peripheral = self.state.radio.peripheral.saturating_add(1);
                self.state.radio.advertising = None;
                self.advertising_unknown = false;
            }
            RadioEvent::LinkUp { link, peer, params, .. } => {
                // A connection ends with its link, never a `Done`: the chip took it.
                self.backoff[kind_index(OpKind::Connect)] = Backoff::default();
                self.end_pending(|op| op.kind() == OpKind::Connect);
                self.connected(link, peer, params);
                if let Some(i) = self.state.peers.iter().position(|p| p.is_some_and(|p| p.want.peer == peer)) {
                    self.peer_step(now, i, peripheral::Event::LinkUp(link));
                }
            }
            RadioEvent::LinkDown { link, reason } => {
                self.went(link);
                self.end_pending(|op| op.link() == Some(link));
                if reason == Reason::CONN_TERMINATED_DUE_TO_MIC_FAILURE {
                    self.counters.mic_failures += 1;
                }
                if reason == Reason::INSTANT_PASSED {
                    self.counters.instant_passed += 1;
                }
                if self.state.phone.link() == Some(link) {
                    self.phone(now, phone::Event::LinkDown(link), out);
                    self.state.radio.peripheral = self.state.radio.peripheral.saturating_sub(1);
                    self.state.silent_since = now;
                    self.forget_phone_params();
                    self.own = Own { advertise: true, ..Own::default() };
                }
                self.central_down(link);
                for i in 0..MAX_PERIPHERALS {
                    if self.state.peers[i].and_then(|p| p.machine.link()) == Some(link) {
                        self.peer_step(now, i, peripheral::Event::LinkDown(link, reason));
                    }
                }
            }
            RadioEvent::ParamsAnswered { link, accepted } => self.answered(now, link, accepted),
            RadioEvent::ParamsUnanswered { link } => self.unanswered(now, link),
            RadioEvent::Params { link, result } => self.params(now, link, result, out),
            RadioEvent::Encryption { link, on } => {
                let on = on == Ok(true);
                self.secured(link);
                match self.peer_of(link) {
                    Some(i) => self.peer_step(now, i, peripheral::Event::Secured(on)),
                    None => self.phone(now, phone::Event::Encryption(link, on), out),
                }
            }
            RadioEvent::Pairing(p) => {
                self.secured(p.link);
                match self.peer_of(p.link) {
                    Some(i) if matches!(p.step, PairingStep::Failed(_) | PairingStep::TimedOut) => self.peer_step(now, i, peripheral::Event::Secured(false)),
                    Some(_) => {}
                    None => self.phone(now, phone::Event::Pairing(p.link, p.step), out),
                }
            }
            RadioEvent::BondLost(link) => self.phone(now, phone::Event::BondLost(link), out),
            // A request the link already meets is accepted as it runs; any other would re-time it.
            RadioEvent::PeerParamRequest { link, range } => {
                let retiming = self.pending.iter().map(|p| p.op).chain(self.passed.iter().flatten().map(|(p, _)| p.op)).any(|op| matches!(op, Op::UpdateParams(l, _) if l == link));
                let kept = self.state.centrals.link(link).and_then(|c| c.granted).filter(|g| !retiming && range.holds(g));
                self.enqueue(Op::AnswerParamRequest(link, kept));
                if kept.is_none() {
                    self.counters.refused_peer_requests += 1;
                    out.tell(Tell::RefusedPeerRequest(link));
                }
            }
            RadioEvent::Notification { link, data, .. } => {
                for i in 0..MAX_PERIPHERALS {
                    let Some(p) = self.state.peers[i] else { continue };
                    if matches!(p.machine.stage, Stage::Live { link: l, .. } if l == link) {
                        if let Some(r) = (p.want.profile.parse)(data.as_slice()) {
                            self.peer_step(now, i, peripheral::Event::Reading(r));
                        }
                    }
                }
            }
            // The end of a scan this core stopped is nothing more.
            RadioEvent::ScanDone => {
                if !core::mem::take(&mut self.scan.stop_owed) {
                    self.state.radio.scanning = None;
                    self.scan.over |= self.scan.since.is_some();
                }
            }
            // A starting chip's first event is its ready one, so it cannot have come up configured.
            RadioEvent::EventsLost if matches!(self.state.chip.state, Chip::Starting { .. }) => self.chip(now, chip::Event::StartFailed, out),
            RadioEvent::EventsLost => self.snapshot = true,
            RadioEvent::Unknown { .. } => self.counters.unknown_events += 1,
            RadioEvent::Mtu(..) | RadioEvent::DataLength { .. } | RadioEvent::ServerWrite { .. } | RadioEvent::ServerSubscribe { .. } | RadioEvent::Report(_) => {}
        }
    }

    /// The chip takes another request once the central answers, and only then (HARDWARE.md): the
    /// answer ends the ask, and a refusal while the link's parameters are unknown, as a resync
    /// leaves them, is asked again within the want's budget.
    fn answered(&mut self, now: Instant, link: ConnHandle, accepted: bool) {
        let phone = self.state.phone.link() == Some(link);
        if phone {
            self.phone_busy_until = None;
        }
        self.end_pending(|op| op.kind() == OpKind::UpdateParams && op.link() == Some(link));
        if phone {
            // An accepted ask's update may not follow, so it holds central starts for a settle at
            // most.
            self.phone_update_until = accepted.then_some(now + phone::SETTLE);
        }
        if !accepted {
            self.counters.update_failures += 1;
            if phone && self.phone_params.is_none() {
                self.refuse_ask();
                self.back_off(now, OpKind::UpdateParams);
            }
        }
    }

    /// The chip gave up on the central's answer: the ask ends timed out, as at its deadline, and
    /// the link is asked nothing more, since the chip refuses any other ask there (HARDWARE.md).
    fn unanswered(&mut self, now: Instant, link: ConnHandle) {
        if self.state.phone.link() == Some(link) {
            self.phone_busy_until = None;
            self.phone_asks = Asks::Closed;
        }
        self.time_out(now, |p| p.op.kind() == OpKind::UpdateParams && p.op.link() == Some(link));
    }

    /// A link's new parameters: the end of a central's ask, but not of the phone's, whose update
    /// may be its own.
    fn params(&mut self, now: Instant, link: ConnHandle, result: Result<LinkParams, Failure>, out: &mut Outputs) {
        let phone = self.state.phone.link() == Some(link);
        self.end_pending(|op| op.kind() == OpKind::UpdateParams && op.link() == Some(link) && !phone);
        match result {
            Ok(p) if phone => {
                self.phone_params = Some(p);
                // A fit ends any refusal before it: moving off is then judged after the settle.
                if let Some(a) = self.phone_ask.filter(|a| self.phone_fits(&a.want)) {
                    self.phone_ask = Some(PhoneAsk { stands: Ask::Held, ..a });
                }
                self.phone(now, phone::Event::ParamsChanged(link), out);
            }
            Ok(p) => {
                if let Some(c) = self.state.centrals.links.iter_mut().flatten().find(|c| c.link == link) {
                    c.granted = Some(p);
                }
            }
            Err(_) => {
                self.counters.update_failures += 1;
                // The peer refused the central's update: the link stays as it is.
                if let Some(c) = self.state.centrals.links.iter_mut().flatten().find(|c| c.link == link) {
                    c.asks = Asks::Closed;
                }
            }
        }
    }

    /// Each operation in flight, if `ends` says this event is its outcome: its kind's backoff
    /// cleared, as a `Done` clears it.
    fn end_pending(&mut self, ends: impl Fn(&Op) -> bool) {
        let pending = self.pending.take_if(|p| ends(&p.op));
        let passed = self.passed.each_mut().map(|s| s.take_if(|(p, _)| ends(&p.op)).map(|(p, _)| p));
        for p in pending.iter().chain(passed.iter().flatten()) {
            self.backoff[kind_index(p.op.kind())] = Backoff::default();
        }
    }

    fn done(&mut self, now: Instant, id: OpId, r: Result<crate::Outcome, Failure>, out: &mut Outputs) {
        let (p, link_went) = if let Some(p) = self.pending.filter(|p| p.id == id) {
            self.pending = None;
            (p, self.pending_link_went)
        } else {
            let Some(found) = self.passed.iter_mut().find(|s| s.is_some_and(|(p, _)| p.id == id)).and_then(Option::take) else { return };
            found
        };
        // A connection cancelled here fails as it ends: not a failure of the peer's.
        if p.op.kind() == OpKind::Connect && r.is_err() && !self.initiation_ended(now, r.err().map(|f| f.kind)) {
            return;
        }
        if !link_went {
            let _ = self.procedure_done(now, &p.op, r);
        }
        match r {
            Ok(_) => {
                self.backoff[kind_index(p.op.kind())] = Backoff::default();
                if let Op::Advertise(a) = p.op {
                    self.advertising_unknown = false;
                    self.set_advertising(now, a);
                }
            }
            Err(f) => {
                self.counters.failed += 1;
                // A stop that fails once taken may have left advertising running.
                self.advertising_unknown |= p.op == Op::Advertise(None);
                if f.kind == FailureKind::Timeout {
                    self.counters.timed_out += 1;
                }
                self.spent(now, &p.op, f, out);
                if !self.hold_busy_ask(now, &p.op, f) {
                    if !link_went {
                        self.tally.failure(f);
                        self.end_ask(&p.op);
                    }
                    self.back_off(now, p.op.kind());
                }
            }
        }
    }

    fn set_advertising(&mut self, now: Instant, a: Option<crate::AdvParams>) {
        let was = self.state.radio.advertising.is_some_and(|a| a.connectable);
        self.state.radio.advertising = a;
        if was && !a.is_some_and(|a| a.connectable) {
            self.state.silent_since = now;
        }
    }

    fn submitted(&mut self, now: Instant, r: Result<OpId, Failure>, out: &mut Outputs) {
        let Some(op) = self.asked.take() else { return };
        let asked_for = self.asked_for.take();
        match r {
            Ok(id) => {
                self.last_refused = None;
                self.backoff[kind_index(op.kind())].refused = 0;
                if let Some(asks) = asked(&op).and_then(|l| self.asks(l)) {
                    *asks = asks.taken();
                }
                let p = Pending { id, op, deadline: now + (self.caps.op_deadline)(op.kind()) };
                if self.pending.is_some() || beside(op.kind()) {
                    if let Some(slot) = self.passed.iter_mut().find(|s| s.is_none()) {
                        *slot = Some((p, self.asked_link_went));
                    }
                } else {
                    self.pending = Some(p);
                    self.pending_link_went = self.asked_link_went;
                }
                self.accepted(now, &op, asked_for);
            }
            Err(f) => {
                self.counters.refused += 1;
                // Refused busy, untaken or for want of buffers, a procedure is asked again after the backoff.
                let peer_told = !self.asked_link_went && !matches!(f.kind, FailureKind::Busy | FailureKind::NotTaken | FailureKind::NoResources) && self.procedure_done(now, &op, Err(f));
                // A stop refused for want of a scan finds it already over; refused otherwise, the
                // chip is asked whether it scans.
                if op == Op::Scan(None) && f.kind == FailureKind::ModeExclusion {
                    self.scan.stop_owed = false;
                    self.state.radio.scanning = None;
                    return;
                }
                // A hang-up refused for want of the link finds it already gone.
                if let (Op::Disconnect(link, _), FailureKind::NotConnected) = (op, f.kind) {
                    self.central_lost(now, link);
                    return;
                }
                self.snapshot |= op == Op::Scan(None);
                // The chip refuses a stop with nothing advertising (HARDWARE.md): there was none.
                if (self.advertising_unknown || self.state.radio.advertising.is_none()) && op == Op::Advertise(None) && f.kind == FailureKind::ModeExclusion {
                    self.advertising_unknown = false;
                    self.set_advertising(now, None);
                    return;
                }
                self.advertising_unknown |= f.kind == FailureKind::Timeout && op.kind() == OpKind::Advertise;
                let change = change_of(&op).or_else(|| self.retime_of(&op));
                if let (FailureKind::Schedule(_) | FailureKind::ModeExclusion, Some(change)) = (f.kind, change) {
                    self.tally.failure(f);
                    self.counters.divergences += 1;
                    out.tell(Tell::Divergence { kind: op.kind(), native: f.native });
                    // Refused twice running: the plan cannot avoid it.
                    let key = fingerprint(&self.state.radio, &change);
                    if self.last_refused.replace(key) == Some(key) || !self.refused.insert(key) {
                        self.chip(now, chip::Event::BaselineRefused, out);
                    }
                } else {
                    if matches!(f.kind, FailureKind::Busy | FailureKind::NotTaken) {
                        self.busy = self.busy.take(now);
                    }
                    self.end_ask(&op);
                    self.spent(now, &op, f, out);
                    if !self.hold_busy_ask(now, &op, f) {
                        if !self.asked_link_went {
                            self.tally.failure(f);
                        }
                        self.back_off(now, op.kind());
                    }
                    if !matches!(f.kind, FailureKind::Busy | FailureKind::NotTaken | FailureKind::NoResources | FailureKind::NotConnected) {
                        let link = asked(&op);
                        // A command the chip never answered is the chip's to bound; a refusal a
                        // peripheral's machine was told of is its own, and an answer's the peer's.
                        if f.kind == FailureKind::Timeout || link.is_none() && !peer_told && !answers(op.kind()) && f.kind != FailureKind::Spent {
                            let b = &mut self.backoff[kind_index(op.kind())];
                            b.refused += 1;
                            if b.refused == REFUSALS {
                                self.chip(now, chip::Event::BaselineRefused, out);
                            }
                        } else if let Some(asks) = link.filter(|_| f.kind != FailureKind::Spent).and_then(|l| self.asks(l)) {
                            *asks = asks.refused();
                        }
                    }
                }
            }
        }
    }

    /// A procedure the chip refuses on its link until the link goes: a security request fails the
    /// pairing it asked for at once, since no outcome follows, and the link is asked no more
    /// parameters (HARDWARE.md).
    fn spent(&mut self, now: Instant, op: &Op, f: Failure, out: &mut Outputs) {
        match (*op, f.kind) {
            (Op::RequestSecurity(link), FailureKind::Spent) => self.phone(now, phone::Event::SecurityRefused(link), out),
            (Op::UpdateParams(link, _), FailureKind::Spent) => {
                if let Some(asks) = self.asks(link) {
                    *asks = Asks::Closed;
                }
            }
            _ => {}
        }
    }

    /// Whether `op` is a parameter ask the chip refused busy, now held for the central's answer.
    fn hold_busy_ask(&mut self, now: Instant, op: &Op, f: Failure) -> bool {
        let held = f.kind == FailureKind::Busy && self.asks_phone(op);
        if held {
            self.refuse_ask();
            self.phone_busy_until = Some(now + (self.caps.op_deadline)(OpKind::UpdateParams));
        }
        held
    }

    /// `op`, if it is the phone's ask, ended without the central's answer: asked again after the
    /// backoff, within the want's budget.
    fn end_ask(&mut self, op: &Op) {
        if self.asks_phone(op) {
            self.refuse_ask();
        }
    }

    /// The phone's ask is asked again after the backoff, unless the link already fits it: then a
    /// move off waits for the settle.
    fn refuse_ask(&mut self) {
        if let Some(a) = self.phone_ask.filter(|a| !self.phone_fits(&a.want)) {
            self.phone_ask = Some(PhoneAsk { stands: Ask::Refused, ..a });
        }
    }

    fn back_off(&mut self, now: Instant, kind: OpKind) {
        let b = &mut self.backoff[kind_index(kind)];
        let wait = Millis(1_000 << b.failures.min(5));
        b.failures = b.failures.saturating_add(1);
        b.until = Some(now + wait);
    }

    /// A chip that keeps saying busy is restarted, ending every link, the phone's too; the chip's
    /// own reset budget bounds the restarts (I2).
    fn spend(&mut self, now: Instant, out: &mut Outputs) {
        if self.busy.tokens == 0 && matches!(self.state.chip.state, Chip::Ready(_)) {
            self.counters.busy_spent += 1;
            self.chip(now, chip::Event::BusySpent, out);
        }
    }

    /// The phone's link as the core holds it ([`PhoneLink::encode`]), then its parameters, 0 while
    /// unknown, and how its ask stands: that of the present want, whether one is on the air, and
    /// whether the link is asked nothing more; the intervals of the console's want are at
    /// [`PhoneLink::spare`], 0 without one; empty with no link.
    #[inline(never)]
    pub fn phone_record(&self, out: &mut [u8; PHONE_RECORD]) -> usize {
        let Phone::Up(l) = self.state.phone else { return 0 };
        let (link, params) = out.split_at_mut(PHONE_LINK_BYTES);
        link.copy_from_slice(&l.encode());
        let held = self.phone_params.map_or([0; 3], |p| [p.interval.as_u16(), p.latency, p.timeout.as_u16()]);
        for (out, v) in params.as_chunks_mut::<2>().0.iter_mut().zip(held) {
            *out = v.to_le_bytes();
        }
        let ask = self.phone_ask.filter(|a| self.phone_want() == Some(a.want));
        let on_air = self.pending.iter().chain(self.passed()).any(|p| self.asks_phone(&p.op));
        if let Some((_, want)) = self.console {
            for (out, v) in link[l.spare()].as_chunks_mut::<2>().0.iter_mut().zip([want.interval_min(), want.interval_max()]) {
                *out = v.as_u16().to_le_bytes();
            }
        }
        params[6] = ask.map_or(0, |a| a.asks * 4 + a.stands as u8 + 1) + u8::from(on_air) * 0x10 + u8::from(self.phone_asks == Asks::Closed) * 0x20;
        PHONE_RECORD
    }

    /// Peripheral `i`'s link while it is live: the link, the peer's address kind and address, the
    /// service, and each characteristic's value and configuration (0 for none); empty otherwise,
    /// as it is with more characteristics than fit. Its last reading is left out, so that readings
    /// do not change it.
    #[inline(never)]
    pub fn central_record(&self, i: usize, out: &mut [u8; CENTRAL_RECORD]) -> usize {
        let Some((Some(p), g)) = self.state.peers.get(i).zip(self.gatt.get(i)) else { return 0 };
        let (Stage::Live { link, .. }, Some(service)) = (p.machine.stage, g.service) else { return 0 };
        let (chars, more) = g.chars.split_at(CENTRAL_CHARS);
        if more.iter().any(Option::is_some) {
            return 0;
        }
        let mut le = crate::policy::Le { out, len: 0 };
        le.put(u64::from(link.raw()), 2);
        le.put(u64::from(p.want.peer.kind.as_raw()), 1);
        for &b in p.want.peer.addr.raw() {
            le.put(u64::from(b), 1);
        }
        le.put(u64::from(service.start.0), 2);
        le.put(u64::from(service.end.0), 2);
        for c in chars.iter().flatten() {
            le.put(u64::from(c.value.0), 2);
            le.put(u64::from(c.cccd.map_or(0, |a| a.0)), 2);
        }
        le.len
    }

    /// Peripheral `i`'s link as [`Self::central_record`] wrote it, taken as a link the core never
    /// heard come up, live and heard at `now`, at the live timing it asks for, where the goals
    /// want that peer there; whether it was taken. A strap quiet at a wrap is dropped later here
    /// than on the watch.
    pub fn resume_central(&mut self, now: Instant, i: usize, bytes: &[u8]) -> bool {
        let Some((head, chars)) = bytes.split_at_checked(CENTRAL_HEAD) else { return false };
        let addr = head[CENTRAL_ADDR].first_chunk().copied().unwrap_or_default();
        let peer = PeerAddr { kind: crate::AddrKind::new(head[2]), addr: crate::BdAddr::new(addr) };
        if !self.state.peers.get(i).copied().flatten().is_some_and(|p| p.want.peer == peer) {
            return false;
        }
        let (chars, rest) = chars.as_chunks::<4>();
        if !rest.is_empty() || chars.len() > CENTRAL_CHARS {
            return false;
        }
        let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let link = ConnHandle::new(u16_at(head, 0));
        if self.state.centrals.link(link).is_none() {
            self.end_pending(|op| op.kind() == OpKind::Connect);
            self.connected(link, peer, None);
        }
        if self.state.centrals.link(link).is_none() {
            return false;
        }
        if let Some(params) = plan::pick(self.menu.live, self.goals.power) {
            self.retimed(link, params);
        }
        let mut found = [None; MAX_SUBSCRIBE];
        for (out, c) in found.iter_mut().zip(chars) {
            *out = Some(CharRef { value: crate::AttRef(u16_at(c, 0)), cccd: Some(u16_at(c, 2)).filter(|&a| a != 0).map(crate::AttRef) });
        }
        let service = ServiceRef { start: crate::AttRef(u16_at(head, 9)), end: crate::AttRef(u16_at(head, 11)) };
        #[allow(clippy::cast_possible_truncation)]
        let subscribed = chars.len() as u8;
        self.gatt[i] = Gatt { link: Some(link), service: Some(service), chars: found, subscribed, busy: false, secure_asked: false };
        if let Some(p) = self.state.peers[i].as_mut() {
            p.machine.resume(now, link);
        }
        true
    }

    /// The phone's link as [`Self::phone_record`] wrote it, taken where the core holds the same
    /// link; whether it does. `console` makes the console's ask of its intervals.
    pub fn resume_phone(&mut self, bytes: &[u8], console: impl Fn(u16, u16) -> Option<ConnParams>) -> bool {
        let Phone::Up(held) = self.state.phone else { return false };
        let Some(l) = bytes.first_chunk().and_then(|b| PhoneLink::decode(b, held.peer)).filter(|l| l.link == held.link) else { return false };
        self.state.phone = Phone::Up(l);
        let ask = bytes.get(PHONE_LINK_BYTES + 6).copied().unwrap_or(0);
        // The snapshot's ask was made before the link's parameters were known.
        if ask & 0x10 == 0 {
            self.end_pending(|op| matches!(*op, Op::UpdateParams(link, _) if link == l.link));
        }
        let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        if bytes.len() == PHONE_RECORD {
            let [interval, latency, timeout] = [0, 2, 4].map(|i| u16_at(PHONE_LINK_BYTES + i));
            self.phone_params = (interval != 0).then(|| LinkParams { interval: crate::Interval::from_u16(interval), latency, timeout: crate::Timeout::from_u16(timeout) });
            self.phone_asks = if ask & 0x20 == 0 { Asks::OPEN } else { Asks::Closed };
            let spare = l.spare().start;
            self.console = console(u16_at(spare), u16_at(spare + 2)).map(|want| (l.link, want));
            let stands = [Ask::Asked, Ask::Held, Ask::Refused].get(usize::from(ask & 3).wrapping_sub(1));
            self.phone_ask = self.phone_want().zip(stands).map(|(want, &stands)| PhoneAsk { want, at: l.params_at, asks: ask >> 2 & 3, stands });
        }
        true
    }

    fn forget_phone_params(&mut self) {
        self.phone_params = None;
        self.phone_ask = None;
        self.phone_asks = Asks::OPEN;
        self.phone_busy_until = None;
    }

    fn resync(&mut self, now: Instant, r: Result<Snapshot, Fault>) {
        let Ok(s) = r else {
            self.snapshot_retry = Some(now + Millis(SNAPSHOT_RETRY.0 << self.snapshot_failures.min(5)));
            self.snapshot_failures = self.snapshot_failures.saturating_add(1);
            return;
        };
        self.snapshot_retry = None;
        self.snapshot_failures = 0;
        let found = s.links.iter().flatten().find(|l| l.role == LeConnRole::Peripheral);
        let phone = found.map(|l| l.link);
        let mut mismatch = phone != self.state.phone.link();
        // An update, or the answer to the console's ask, may be among the lost events; how the
        // link takes asks stands while it does.
        let asks = if mismatch { Asks::OPEN } else { self.phone_asks };
        self.forget_phone_params();
        self.phone_asks = asks;
        self.console = None;
        if mismatch {
            if let Some(l) = self.state.phone.link() {
                self.state.phone = self.state.phone.step(now, phone::Event::LinkDown(l)).0;
                self.state.silent_since = now;
            }
            if let Some(l) = found {
                self.end_pending(|op| op.kind() == OpKind::Advertise);
                self.state.phone = self.state.phone.step(now, phone::Event::LinkUp(l.link, l.peer)).0;
            }
        }
        if let Some(l) = found {
            self.state.phone = self.state.phone.step(now, phone::Event::Resynced(l.link, l.encrypted)).0;
        }
        self.state.radio.peripheral = u8::from(phone.is_some());
        let gone = |l: ConnHandle| !s.links.iter().flatten().any(|k| k.link == l);
        self.end_pending(|op| op.link().is_some_and(gone));
        if let Some(Pending { op: Op::Advertise(a), .. }) = self.pending.filter(|p| s.advertising == matches!(p.op, Op::Advertise(Some(_)))) {
            self.pending = None;
            self.set_advertising(now, a);
        }
        if s.advertising != self.state.radio.advertising.is_some() {
            mismatch = true;
            self.set_advertising(now, None);
        }
        self.advertising_unknown = s.advertising && self.state.radio.advertising.is_none();
        // A scan the core has no record of is stopped; a stop whose end is owed is none.
        let unrecorded = s.scanning && self.state.radio.scanning.is_none() && !self.scan.stop_owed;
        mismatch |= unrecorded || (!s.scanning && self.state.radio.scanning.is_some());
        if unrecorded {
            self.enqueue(Op::Scan(None));
        }
        if !s.scanning {
            self.state.radio.scanning = None;
            self.scan.over |= self.scan.since.is_some();
            self.scan.stop_owed = false;
        }
        // A central link the core never heard of came up among the lost events: the initiation's,
        // unless the chip is initiating still.
        for l in s.links.into_iter().flatten().filter(|l| l.role == LeConnRole::Central) {
            if self.state.centrals.link(l.link).is_some() {
                continue;
            }
            mismatch = true;
            if s.initiating {
                self.adopt(l.link, l.peer);
            } else {
                self.end_pending(|op| op.kind() == OpKind::Connect);
                self.connected(l.link, l.peer, None);
            }
            if let Some(i) = self.state.peers.iter().position(|p| p.is_some_and(|p| p.want.peer == l.peer)) {
                self.peer_step(now, i, peripheral::Event::LinkUp(l.link));
                if l.encrypted == Some(true) {
                    self.peer_step(now, i, peripheral::Event::Secured(true));
                }
            }
        }
        // Central links the chip no longer has went with the lost events.
        let lost: [Option<ConnHandle>; crate::MAX_LINKS] = self.state.centrals.links.map(|c| c.map(|c| c.link).filter(|&l| gone(l)));
        for link in lost.into_iter().flatten() {
            mismatch = true;
            self.central_lost(now, link);
        }
        if !s.initiating && self.state.radio.initiating.is_some() {
            mismatch = true;
            self.end_pending(|op| op.kind() == OpKind::Connect);
            self.state.radio.initiating = None;
            self.state.centrals.initiating = None;
        }
        self.counters.audit_mismatches += u32::from(mismatch);
    }

    /// A central link the chip no longer has, its end unheard.
    fn central_lost(&mut self, now: Instant, link: ConnHandle) {
        self.went(link);
        self.end_pending(|op| op.link() == Some(link));
        self.central_down(link);
        if let Some(i) = self.peer_of(link) {
            self.peer_step(now, i, peripheral::Event::LinkDown(link, Reason::HARDWARE_FAILURE));
        }
    }

    /// An operation the driver let pass its deadline is ended here.
    fn expire(&mut self, now: Instant) {
        self.time_out(now, |p| now >= p.deadline + GRACE);
    }

    /// Each operation in flight that `ends` names, ended timed out.
    fn time_out(&mut self, now: Instant, ends: impl Fn(&Pending) -> bool) {
        if let Some(p) = self.pending.filter(|p| ends(p)) {
            self.pending = None;
            self.advertising_unknown |= p.op.kind() == OpKind::Advertise;
            self.timed_out(now, &p, self.pending_link_went);
        }
        for i in 0..QUEUE {
            if let Some((p, link_went)) = self.passed[i].filter(|(p, _)| ends(p)) {
                self.passed[i] = None;
                self.timed_out(now, &p, link_went);
            }
        }
    }

    fn timed_out(&mut self, now: Instant, p: &Pending, link_went: bool) {
        if p.op.kind() == OpKind::Connect {
            self.initiation_ended(now, Some(FailureKind::Timeout));
        }
        if !link_went {
            let _ = self.procedure_done(now, &p.op, Err(Failure { kind: FailureKind::Timeout, native: 0 }));
        }
        self.counters.timed_out += 1;
        if !link_went {
            self.tally.failure(Failure { kind: FailureKind::Timeout, native: 0 });
            self.end_ask(&p.op);
        }
        self.back_off(now, p.op.kind());
    }

    fn peers(&mut self, now: Instant, e: peripheral::Event) {
        for i in 0..MAX_PERIPHERALS {
            if self.state.peers[i].is_some() {
                self.peer_step(now, i, e);
            }
        }
    }

    fn radio_up(&self) -> bool {
        matches!(self.state.chip.state, Chip::Ready(_))
    }

    fn peer_step(&mut self, now: Instant, i: usize, e: peripheral::Event) {
        let goals = self.goals;
        let radio = self.radio_up();
        let Some(p) = self.state.peers[i].as_mut() else { return };
        let ctx = Ctx { profile: p.want.profile, peer: p.want.peer, power: goals.power, workout: goals.workout, radio };
        p.machine = p.machine.step(&ctx, now, e);
        if self.gatt[i].link != p.machine.link() {
            self.gatt[i] = Gatt { link: p.machine.link(), ..Gatt::default() };
        }
        // Off once let go, with its link down: the slot is the goals' again.
        if p.machine.stage == Stage::Off {
            self.state.peers[i] = None;
            self.fill(now, i);
        }
    }

    fn plan(&mut self, now: Instant) {
        self.state.centrals.settling = match self.state.phone {
            Phone::Up(_) => self.phone_updating(now) || self.state.phone.settled_at().is_some_and(|t| now < t),
            _ => false,
        };
        self.state.centrals.paced = self.connects.map(|c| !c.ready(now));
        let input = PlanInput {
            goals: &self.goals,
            state: &self.state,
            caps: self.caps,
            schedule: self.schedule,
            menu: self.menu,
            refused: &self.refused,
            now,
            scan: self.scan_wanted(now),
        };
        self.target = TransitionPlanner.plan(&input);
        self.state.phone_verdict = self.target.phone;
        self.state.plan = match self.target.phone {
            Verdict::Busy(c) => PlanHealth::Infeasible(c),
            _ => PlanHealth::Ok,
        };
    }

    fn reconcile(&mut self, now: Instant, out: &mut Outputs) {
        if self.snapshot && matches!(self.state.chip.state, Chip::Ready(_)) {
            self.snapshot = false;
            out.snapshot = true;
        }
        self.plan(now);
        if matches!(self.state.chip.state, Chip::Ready(_)) && self.target.phone == Verdict::Busy(crate::policy::plan::Conflict::Refused) {
            self.chip(now, chip::Event::BaselineRefused, out);
            self.plan(now);
        }
        // The planner's verdicts reach each peripheral, every step.
        for i in 0..MAX_PERIPHERALS {
            let Some(p) = self.state.peers[i] else { continue };
            match (self.target.peripherals[i], p.machine.stage) {
                (Verdict::Busy(c), s) if !matches!(s, Stage::Stopped(StopReason::RadioBusy(_)) | Stage::Dropping { .. }) => {
                    self.peer_step(now, i, peripheral::Event::Busy(c));
                }
                (Verdict::Fits, Stage::Stopped(StopReason::RadioBusy(_))) => self.peer_step(now, i, peripheral::Event::Free),
                _ => {}
            }
            if self.retry[i] {
                match self.state.peers[i].map(|p| p.machine.stage) {
                    Some(Stage::Stopped(_)) => {
                        self.retry[i] = false;
                        self.peer_step(now, i, peripheral::Event::Retry);
                    }
                    Some(Stage::Dropping { then: Then::Stop(_), .. }) => {}
                    _ => self.retry[i] = false,
                }
            }
        }
        let drift = self.target.activities.advertising != self.state.radio.advertising;
        self.state.drift_since = match (drift, self.state.drift_since) {
            (true, None) => Some(now),
            (true, since) => since,
            (false, _) => None,
        };
        if self.asked.is_some() || !matches!(self.state.chip.state, Chip::Ready(_)) {
            return;
        }
        // Past an operation on air go answers to the chip's own procedures, which it may be
        // waiting for (a security request waits on the rebond a lost bond needs), and a security
        // request on another link; the first queued that may.
        let op = match self.pending {
            Some(p) if self.passed.contains(&None) => self.take_queued(|op| may_pass(op, &p.op)),
            Some(_) => None,
            None => self.next_op(now),
        };
        if let Some(op) = op {
            self.counters.submitted += 1;
            self.asked = Some(op);
            self.asked_link_went = false;
            out.op = Some(op);
        }
    }

    fn ready_for(&self, now: Instant, kind: OpKind) -> bool {
        self.backoff[kind_index(kind)].until.is_none_or(|t| now >= t)
    }

    /// The first queued operation `may` admits, taken from the queue.
    fn take_queued(&mut self, may: impl Fn(&Op) -> bool) -> Option<Op> {
        let i = self.queue.iter().position(|q| q.as_ref().is_some_and(&may))?;
        let op = self.queue[i].take();
        self.queue[i..].rotate_left(1);
        op
    }

    fn next_op(&mut self, now: Instant) -> Option<Op> {
        if let Some(op) = self.take_queued(|_| true) {
            return Some(op);
        }
        for p in self.state.peers.iter().flatten() {
            if let Stage::Dropping { link, .. } = p.machine.stage {
                if self.ready_for(now, OpKind::Disconnect) {
                    return Some(Op::Disconnect(link, DisconnectReason::RemoteUserTerminatedConn));
                }
            }
        }
        // Advertising the core has no record of is stopped first: the chip refuses a start over it
        // (HARDWARE.md).
        if self.advertising_unknown && self.ready_for(now, OpKind::Advertise) {
            return Some(Op::Advertise(None));
        }
        // A central link no peripheral holds, as one that connected after it was let go, is closed.
        let orphan = self.state.centrals.links.iter().flatten().map(|c| c.link).find(|&l| self.peer_of(l).is_none());
        if let Some(link) = orphan.filter(|_| self.ready_for(now, OpKind::Disconnect)) {
            return Some(Op::Disconnect(link, DisconnectReason::RemoteUserTerminatedConn));
        }
        // One step of the plan at a time, the plan made again from what each leaves running.
        let whose = self.target.path.first_for();
        if let Some(op) = self.target.path.first().and_then(|c| self.op_of(&c, whose)).filter(|op| self.ready_for(now, op.kind())) {
            if let Op::Connect(..) = op {
                self.asked_for = whose;
                if let Some(k) = whose {
                    self.connects[k] = self.connects[k].take(now);
                }
            }
            return Some(op);
        }
        if let Some(op) = self.procedure(now) {
            return Some(op);
        }
        self.phone_ask(now)
    }

    /// The next step in setting up a peripheral's link, one ATT procedure at a time on each link.
    fn procedure(&self, now: Instant) -> Option<Op> {
        if !self.passed.contains(&None) {
            return None;
        }
        for (i, p) in self.state.peers.iter().enumerate() {
            let Some(p) = p else { continue };
            let Stage::Linked { link, phase, .. } = p.machine.stage else { continue };
            let g = &self.gatt[i];
            if g.link != Some(link) || g.busy {
                continue;
            }
            let profile = p.want.profile;
            let chars = &profile.subscribe[..profile.subscribe.len().min(MAX_SUBSCRIBE)];
            let op = match phase {
                peripheral::Phase::Securing if !g.secure_asked => Op::RequestSecurity(link),
                peripheral::Phase::Securing => continue,
                peripheral::Phase::Discovering => {
                    let next = g.chars.iter().position(|c| c.is_none_or(|c| c.cccd.is_none())).filter(|&j| j < chars.len());
                    match (g.service, next.map(|j| (g.chars[j], chars[j]))) {
                        (None, _) => Op::Discover(link, DiscoverWhat::Service(profile.service)),
                        (Some(s), Some((None, uuid))) => Op::Discover(link, DiscoverWhat::Characteristic(s, uuid)),
                        (Some(s), Some((Some(c), _))) => Op::Discover(link, DiscoverWhat::Cccd(s, c)),
                        (Some(_), None) => continue,
                    }
                }
                peripheral::Phase::Subscribing => match g.chars.get(usize::from(g.subscribed)).copied().flatten() {
                    Some(c) => Op::Subscribe(link, c, Cccd::Notify),
                    None => continue,
                },
            };
            if self.ready_for(now, op.kind()) {
                return Some(op);
            }
        }
        None
    }

    /// The operation that takes a step of the plan, if the step is one the core takes now.
    fn op_of(&self, c: &Change, whose: Option<usize>) -> Option<Op> {
        match *c {
            Change::Advertise(p) => Some(Op::Advertise(p)),
            Change::Initiate(Some(p)) => {
                let k = whose?;
                let peer = self.state.peers.get(k).copied().flatten().filter(|p| matches!(p.machine.stage, Stage::Seeking { .. }))?;
                self.passed.contains(&None).then_some(Op::Connect(peer.want.peer, p))
            }
            Change::Initiate(None) => Some(Op::CancelConnect),
            Change::Retime { slot, params } => Some(Op::UpdateParams(self.state.centrals.in_slot(slot)?.link, params)),
            Change::Close { slot } => Some(Op::Disconnect(self.state.centrals.in_slot(slot)?.link, DisconnectReason::RemoteUserTerminatedConn)),
            Change::Scan(p) => Some(Op::Scan(p)),
            Change::Connected | Change::PeripheralUp | Change::PeripheralDown => None,
        }
    }

    /// A central link's update as the scheduler sees it, a re-time of its slot.
    fn retime_of(&self, op: &Op) -> Option<Change> {
        let Op::UpdateParams(l, params) = *op else { return None };
        self.state.centrals.link(l).map(|c| Change::Retime { slot: c.slot, params })
    }

    /// Central link `l` at `params`, as the scheduler sees it.
    fn retimed(&mut self, l: ConnHandle, params: ConnParams) {
        if let Some(c) = self.state.centrals.link(l).copied() {
            self.apply(Change::Retime { slot: c.slot, params });
            if let Some(c) = self.state.centrals.links.iter_mut().flatten().find(|c| c.link == l) {
                c.params = params;
            }
        }
    }

    /// The peripheral holding `link`, if one does.
    fn peer_of(&self, link: ConnHandle) -> Option<usize> {
        self.state.peers.iter().position(|p| p.is_some_and(|p| p.machine.link() == Some(link)))
    }

    /// The chip took `op`: what it now runs, as the scheduler sees it.
    fn accepted(&mut self, now: Instant, op: &Op, asked_for: Option<usize>) {
        match *op {
            Op::Connect(peer, p) => {
                self.apply(Change::Initiate(Some(p)));
                self.state.centrals.initiating = asked_for.map(|slot| Initiation { slot, peer });
                if let Some(slot) = asked_for {
                    self.peer_step(now, slot, peripheral::Event::Attempting);
                }
            }
            Op::CancelConnect => {
                self.apply(Change::Initiate(None));
                // The cancelled attempt's own end, whenever it comes, is nothing more.
                if let Some(i) = self.state.centrals.initiating.take() {
                    self.peer_step(now, i.slot, peripheral::Event::Withdrawn);
                }
                self.end_pending(|op| op.kind() == OpKind::Connect);
            }
            Op::UpdateParams(l, params) => self.retimed(l, params),
            // A stop taken has stopped advertising, its outcome heard or not.
            Op::Advertise(None) => self.set_advertising(now, None),
            Op::Discover(l, _) | Op::Subscribe(l, ..) | Op::Read(l, _) | Op::Write(l, ..) => {
                if let Some(i) = self.peer_of(l) {
                    self.gatt[i].busy = true;
                }
            }
            Op::RequestSecurity(l) => {
                if let Some(i) = self.peer_of(l) {
                    self.gatt[i].secure_asked = true;
                }
            }
            Op::Scan(p) => {
                // A stop whose end came before its answer owes nothing more.
                let running = self.state.radio.scanning.is_some();
                self.apply(Change::Scan(p));
                match p {
                    Some(_) => self.scan.since = Some(now),
                    None => self.scan.stop_owed = running,
                }
            }
            _ => {}
        }
    }

    /// The scan the goals want run now: until it has run its time or the chip has ended it.
    fn scan_wanted(&self, now: Instant) -> Option<ScanParams> {
        let g = self.goals.scan?;
        let over = self.scan.over || self.scan.since.is_some_and(|t| now >= t + g.duration);
        (!over).then_some(ScanParams { interval: g.interval, window: g.window, active: true, duration: g.duration })
    }

    /// `change` made to the record of what runs, as the model admits it.
    fn apply(&mut self, change: Change) {
        let admitted = self.schedule.admit(&self.state.radio, &change).unwrap_or(Admitted::AS_ASKED);
        if let Ok(next) = self.state.radio.with(&change, &admitted) {
            self.state.radio = next;
        } else if let Change::Initiate(p) = change {
            self.state.radio.initiating = p;
        }
    }

    /// The initiation in flight became `link` to `peer`.
    fn connected(&mut self, link: ConnHandle, peer: PeerAddr, granted: Option<LinkParams>) {
        let asked = self.state.radio.initiating;
        self.state.centrals.initiating = None;
        let Some(slot) = self.state.radio.central.iter().position(Option::is_none) else {
            self.state.radio.initiating = None;
            return;
        };
        let params = asked
            .or_else(|| granted.and_then(|g| ConnParams::new(g.interval.as_u16(), g.interval.as_u16(), g.latency, g.timeout.as_u16(), 4)))
            .unwrap_or(UNKNOWN_LINK);
        if self.state.radio.initiating.is_none() {
            self.state.radio.initiating = Some(params);
        }
        let admitted = self.schedule.admit(&self.state.radio, &Change::Connected).ok().filter(|a| a.slot.is_some()).unwrap_or_else(|| {
            // The model gave it no slot; the chip did: kept as it was granted.
            let interval = granted.map_or(params.interval_max(), |g| g.interval);
            Admitted { slot: Some(CentralSlot { interval, latency: params.latency(), ce_len: params.ce_len(), offset: Micros(0) }), latency_scale: 1 }
        });
        let Ok(next) = self.state.radio.with(&Change::Connected, &admitted) else {
            self.state.radio.initiating = None;
            return;
        };
        self.state.radio = next;
        let Ok(slot) = u8::try_from(slot) else { return };
        if let Some(free) = self.state.centrals.links.iter_mut().find(|c| c.is_none()) {
            *free = Some(CentralLink { link, peer, slot, params, granted, asks: Asks::OPEN });
        }
    }

    /// A central link the chip holds that no initiation of the core's is known to have made, as
    /// it runs at the menu's connecting interval, beside whatever initiation is still under way.
    fn adopt(&mut self, link: ConnHandle, peer: PeerAddr) {
        let Some(params) = self.menu.connecting.first().map(|c| c.params) else { return };
        let Some(free) = self.state.radio.central.iter().position(Option::is_none) else { return };
        let Ok(slot) = u8::try_from(free) else { return };
        self.state.radio.central[free] = Some(CentralSlot { interval: params.interval_max(), latency: params.latency(), ce_len: params.ce_len(), offset: Micros(0) });
        if let Some(entry) = self.state.centrals.links.iter_mut().find(|c| c.is_none()) {
            *entry = Some(CentralLink { link, peer, slot, params, granted: None, asks: Asks::OPEN });
        }
    }

    /// A central link went: its slot is free.
    fn central_down(&mut self, link: ConnHandle) {
        let Some(entry) = self.state.centrals.links.iter_mut().find(|c| c.is_some_and(|c| c.link == link)) else { return };
        if let Some(c) = entry.take() {
            if let Ok(next) = self.state.radio.with(&Change::Close { slot: c.slot }, &Admitted::AS_ASKED) {
                self.state.radio = next;
            }
        }
    }

    /// The initiation in flight ended without a link: false if the core had cancelled it.
    fn initiation_ended(&mut self, now: Instant, kind: Option<FailureKind>) -> bool {
        let Some(i) = self.state.centrals.initiating.take() else { return false };
        self.state.radio.initiating = None;
        if let (Some(kind), Some(p)) = (kind, self.state.peers.get(i.slot).copied().flatten()) {
            // The machine takes a failure only while it seeks.
            if p.want.peer == i.peer {
                self.peer_step(now, i.slot, peripheral::Event::ConnectFailed(kind));
            }
        }
        true
    }

    /// Tells a peripheral's machine how a procedure setting up its link ended; whether one was told.
    fn procedure_done(&mut self, now: Instant, op: &Op, result: Result<Outcome, Failure>) -> bool {
        let Some(link) = op.link() else { return false };
        let Some(slot) = self.peer_of(link) else { return false };
        let Some(peer) = self.state.peers[slot] else { return false };
        let gatt = &mut self.gatt[slot];
        if gatt.link != Some(link) {
            return false;
        }
        gatt.busy = false;
        let profile = peer.want.profile;
        let wanted = profile.subscribe.len().min(MAX_SUBSCRIBE);
        let event = match (*op, result) {
            (Op::Discover(_, DiscoverWhat::Service(_)), Ok(Outcome::Service(Some(service)))) => {
                gatt.service = Some(service);
                (wanted == 0).then_some(peripheral::Event::Discovered(true))
            }
            // A characteristic, then its descriptor if the chip did not find both at once.
            (Op::Discover(_, DiscoverWhat::Characteristic(..) | DiscoverWhat::Cccd(..)), Ok(Outcome::Characteristic(Some(found)))) => {
                let Some(next) = gatt.chars.iter().position(|c| c.is_none_or(|c| c.cccd.is_none())) else { return false };
                gatt.chars[next] = Some(found);
                (found.cccd.is_some() && next + 1 >= wanted).then_some(peripheral::Event::Discovered(true))
            }
            (Op::Discover(..), Ok(_)) => Some(peripheral::Event::Discovered(false)),
            (Op::Subscribe(..), Ok(_)) => {
                gatt.subscribed = gatt.subscribed.saturating_add(1);
                (usize::from(gatt.subscribed) >= wanted).then_some(peripheral::Event::Subscribed(true))
            }
            (Op::Subscribe(..), Err(f)) if f.kind != FailureKind::Timeout => Some(peripheral::Event::Subscribed(false)),
            (Op::RequestSecurity(_), Err(f)) if f.kind == FailureKind::Spent => Some(peripheral::Event::Secured(false)),
            (Op::Discover(..) | Op::Subscribe(..) | Op::Read(..) | Op::Write(..) | Op::RequestSecurity(_), Err(_)) => Some(peripheral::Event::ProcedureFailed),
            _ => None,
        };
        if let Some(event) = event {
            self.peer_step(now, slot, event);
            // A profile with nothing to subscribe to is live once discovered.
            if wanted == 0 && event == peripheral::Event::Discovered(true) {
                self.peer_step(now, slot, peripheral::Event::Subscribed(true));
            }
        }
        event.is_some()
    }

    /// How `link` takes asks, the phone's or a central one.
    fn asks(&mut self, link: ConnHandle) -> Option<&mut Asks> {
        if self.state.phone.link() == Some(link) {
            return Some(&mut self.phone_asks);
        }
        self.state.centrals.links.iter_mut().flatten().find(|c| c.link == link).map(|c| &mut c.asks)
    }

    /// Whether `op` asks the phone's link for new parameters.
    fn asks_phone(&self, op: &Op) -> bool {
        matches!(*op, Op::UpdateParams(l, _) if self.state.phone.link() == Some(l))
    }

    /// An ask of the phone's link is in flight, or answered and not yet applied.
    fn phone_updating(&self, now: Instant) -> bool {
        self.phone_update_until.is_some_and(|t| now < t) || self.pending.iter().chain(self.passed()).any(|p| self.asks_phone(&p.op))
    }

    /// Ask the phone for the menu's parameters once a link, if its own do not already fit.
    fn phone_ask(&mut self, now: Instant) -> Option<Op> {
        let link = self.state.phone.link()?;
        if self.phone_asks == Asks::Closed || !self.state.phone.may_ask_params(now) || !self.ready_for(now, OpKind::UpdateParams) || self.phone_busy_until.is_some_and(|t| now < t) {
            return None;
        }
        if matches!(self.state.phone, Phone::Up(l) if matches!(l.security, Security::Pairing { .. })) {
            return None;
        }
        let want = self.phone_want()?;
        let first = self.own.params.take() == Some(link);
        let asks = match self.phone_ask.filter(|a| a.want == want) {
            Some(a) if self.phone_fits(&want) || !(a.stands == Ask::Refused || self.reask_at().is_some_and(|t| now >= t)) || a.asks >= ASKS_PER_WANT => return None,
            Some(a) => a.asks,
            // A new want, or a new link: judged now, and asked once if the link does not fit.
            None if self.phone_fits(&want) => {
                self.phone_ask = Some(PhoneAsk { want, at: now, asks: 0, stands: Ask::Held });
                return None;
            }
            None => 0,
        };
        if asks > 0 {
            self.counters.reasks += 1;
        }
        self.own.asked = first;
        self.phone_ask = Some(PhoneAsk { want, at: now, asks: asks + 1, stands: Ask::Asked });
        Some(Op::UpdateParams(link, want))
    }

    /// Which of the core's rules keeps it from asking the phone for `ask` now, if one does.
    #[must_use]
    pub fn omits_ask(&self, now: Instant, ask: &ConnParams) -> Option<Omitted> {
        let Phone::Up(l) = self.state.phone else { return None };
        if !self.state.phone.may_ask_params(now) || matches!(l.security, Security::Pairing { .. }) {
            return Some(Omitted::NotOpen);
        }
        if self.phone_fits(ask) {
            return Some(Omitted::Fits);
        }
        if self.phone_asks == Asks::Closed {
            return Some(Omitted::Closed);
        }
        let same = |w: ConnParams| (w.interval_min, w.interval_max, w.latency, w.timeout) == (ask.interval_min, ask.interval_max, ask.latency, ask.timeout);
        let on_air = self.pending.is_some_and(|p| matches!(p.op, Op::UpdateParams(_, w) if same(w)));
        (self.console.is_some_and(|(_, w)| same(w)) && (self.phone_ask.is_some_and(|a| same(a.want) && a.asks > 0) || on_air)).then_some(Omitted::Asked)
    }

    /// The phone link's parameters, as its connection or its last update gave them.
    #[must_use]
    pub fn phone_params(&self) -> Option<LinkParams> {
        self.phone_params
    }

    /// The parameters wanted of the phone link: the console's ask, else the menu's.
    #[must_use]
    pub fn phone_want(&self) -> Option<ConnParams> {
        match self.console {
            Some((_, p)) => Some(p),
            None => plan::pick(self.menu.phone, self.goals.phone.link),
        }
    }

    fn phone_fits(&self, want: &ConnParams) -> bool {
        self.phone_params.is_some_and(|p| (want.interval_min().as_u16()..=want.interval_max().as_u16()).contains(&p.interval.as_u16()) && p.latency == want.latency() && p.timeout == want.timeout())
    }

    /// When the phone may be asked for the want again: once the link has fitted it, then moved off
    /// it and held [`phone::SETTLE`], within [`ASKS_PER_WANT`].
    fn reask_at(&self) -> Option<Instant> {
        let Phone::Up(l) = self.state.phone else { return None };
        let a = self.phone_ask?;
        (a.stands == Ask::Held && l.params_at >= a.at && !self.phone_fits(&a.want) && a.asks < ASKS_PER_WANT).then_some(l.params_at + phone::SETTLE)
    }

    fn deadline(&self, now: Instant) -> Option<Instant> {
        let goals = &self.goals;
        let radio = self.radio_up();
        let peers = self.state.peers.iter().flatten().filter_map(|p| {
            let ctx = Ctx { profile: p.want.profile, peer: p.want.peer, power: goals.power, workout: goals.workout, radio };
            p.machine.deadline(&ctx, now)
        });
        let backoff = self.backoff.iter().filter_map(|b| b.until).filter(|&t| t > now);
        let pending = self.pending.iter().chain(self.passed()).map(|p| p.deadline + GRACE).min();
        let reask = self.reask_at().filter(|&t| t > now);
        let busy = self.phone_busy_until.filter(|&t| t > now);
        let seeking = |p: &Peer| matches!(p.machine.stage, Stage::Seeking { .. } | Stage::Stopped(StopReason::RadioBusy(_)));
        let scan_waits = self.state.radio.scanning.is_none() && self.scan_wanted(now).is_some();
        let settle = match self.state.phone {
            Phone::Up(_) if scan_waits || self.state.peers.iter().flatten().any(seeking) => {
                [self.state.phone.settled_at(), self.phone_update_until].into_iter().flatten().filter(|&t| t > now).min()
            }
            _ => None,
        };
        let paced = self.state.peers.iter().zip(&self.connects).filter(|(p, _)| p.is_some_and(|p| seeking(&p))).filter_map(|(_, c)| c.next(now));
        let scan_end = self.scan.since.zip(self.goals.scan).map(|(t, g)| t + g.duration).filter(|&t| t > now && !self.scan.over);
        let marks = [self.state.chip.deadline(self.caps), self.state.phone.deadline(), pending, self.phone_mark(now), reask, busy, self.snapshot_retry, settle, scan_end];
        marks.into_iter().flatten().chain(peers).chain(backoff).chain(paced).min()
    }

    /// When the phone's status next changes by time alone.
    fn phone_mark(&self, now: Instant) -> Option<Instant> {
        if !matches!(self.state.chip.state, Chip::Ready(_)) {
            return None;
        }
        match self.state.phone {
            Phone::Up(l) => match l.security {
                Security::Unsecured => Some(l.since + ASK_TO_PAIR_AFTER + Millis(1)).filter(|&t| t > now),
                Security::Pairing { step: Step::Asking(_), deadline } => {
                    let left = deadline.since(now).0;
                    (left > 0).then(|| deadline - Millis((left.div_ceil(1_000) - 1) * 1_000))
                }
                Security::Pairing { .. } | Security::Secure | Security::Unknown => None,
            },
            Phone::Discoverable | Phone::Off if !self.state.radio.advertising.is_some_and(|a| a.connectable) => {
                Some(self.state.silent_since + REACHABLE_GAP + Millis(1)).filter(|&t| t > now)
            }
            _ => None,
        }
    }
}

/// Past an operation's deadline, the driver has this long to report its timeout.
const GRACE: Millis = Millis(1_000);

/// A failed snapshot is asked for again after this, doubled for each one that failed before it.
pub const SNAPSHOT_RETRY: Millis = Millis(1_000);

/// Asks of the phone for one want on one link: the first, and two re-asks after the phone's own
/// updates moved a link that fitted it off it.
pub const ASKS_PER_WANT: u8 = 3;

/// Busy refusals, and commands the chip did not take, before it is restarted.
pub const BUSY_BUDGET: u8 = 7;

/// A busy refusal's token comes back after this.
pub const BUSY_REFILL: Millis = Millis::secs(600);

/// [`BUSY_BUDGET`] tokens, one back each [`BUSY_REFILL`]: an occasional busy chip is retried for
/// ever, one that stays busy is restarted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bucket {
    tokens: u8,
    since: Option<Instant>,
}

impl Bucket {
    const FULL: Self = Self { tokens: BUSY_BUDGET, since: None };

    fn take(self, now: Instant) -> Self {
        let back = self.since.map_or(0, |t| now.since(t).0 / BUSY_REFILL.0);
        let tokens = u8::try_from((u64::from(self.tokens) + u64::from(back)).min(u64::from(BUSY_BUDGET))).unwrap_or(BUSY_BUDGET);
        // A refill under way keeps the part of its period already run.
        let since = match self.since {
            Some(t) if tokens < BUSY_BUDGET => Some(t + Millis(back * BUSY_REFILL.0)),
            _ => Some(now),
        };
        Self { tokens: tokens.saturating_sub(1), since }
    }
}

/// The link `op` asks for new parameters, if it asks one.
fn asked(op: &Op) -> Option<ConnHandle> {
    match *op {
        Op::UpdateParams(l, _) => Some(l),
        _ => None,
    }
}

/// The scheduler's view of an operation, for those its model admits.
fn change_of(op: &Op) -> Option<Change> {
    match *op {
        Op::Advertise(p) => Some(Change::Advertise(p)),
        Op::Scan(p) => Some(Change::Scan(p)),
        Op::Connect(_, p) => Some(Change::Initiate(Some(p))),
        _ => None,
    }
}

/// Operations that wait on a peer rather than the chip, so they run beside the one holding the radio.
const fn beside(kind: OpKind) -> bool {
    matches!(kind, OpKind::Connect | OpKind::Discover | OpKind::Read | OpKind::Write | OpKind::Subscribe)
}

/// Whether `op` may go out while `pending` is on air: an answer always; a security request only
/// beside an operation on another link, so never across the same link's parameter update.
fn may_pass(op: &Op, pending: &Op) -> bool {
    answers(op.kind()) || (op.kind() == OpKind::RequestSecurity && pending.link().is_some() && pending.link() != op.link())
}

/// Operations that answer a procedure the chip or a peer started, rather than start one.
const fn answers(kind: OpKind) -> bool {
    matches!(kind, OpKind::AllowRebond | OpKind::ConfirmNumeric | OpKind::Passkey | OpKind::AnswerParamRequest)
}
