//! The one description of Bluetooth the user sees: a pure function of the core's state and the
//! time, rendered by every display alike.
#![warn(clippy::wildcard_enum_match_arm)]

use core::fmt::{self, Write};

use crate::{Instant, Millis};

use crate::policy::chip::{Chip, FaultCause};
use crate::policy::goals::MAX_PERIPHERALS;
use crate::policy::invariants::REACHABLE_GAP;
use crate::policy::peripheral::{fresh_for, Peripheral, Stage, StopReason, Then};
use crate::policy::phone::{Ask, PhoneLink, Security, Slot, Step, ASK_TO_PAIR_AFTER, MAX_PHONES};
use crate::policy::plan::{Conflict, PlanHealth, Verdict};
use crate::policy::profile::{Contact, Kind, Profile, Silence};
use crate::policy::State;

/// No reading older than this is shown as current.
pub const CURRENT_FOR: Millis = Millis::secs(3);

/// A reading older than this is not shown at all.
pub const HIDE_AFTER: Millis = Millis::secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub radio: RadioStatus,
    /// The phones as one: [`Self::links`]' most telling while any is linked.
    pub phone: PhoneStatus,
    /// Each phone's link, by its slot.
    pub links: [Option<PhoneStatus>; MAX_PHONES],
    pub peers: [Option<PeerStatus>; MAX_PERIPHERALS],
    pub plan: PlanHealth,
    pub drift: Millis,
    pub pairing: Admission,
}

/// Whether a central with no bond may connect and pair ([`crate::policy::pairing::Pairing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    /// Only bonded centrals are taken.
    Locked,
    /// For this long yet as the wearer opened it; with no end while the chip keeps no bond.
    Open { left: Option<Millis> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioStatus {
    Off,
    Starting,
    Ok,
    Fault(FaultCause),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhoneStatus {
    Off,
    Fault { cause: FaultCause, retry_at: Instant },
    /// What the user is asked, if anything, and until the chip's timeout ends the pairing.
    Pairing { ask: Option<Ask>, left: Millis },
    Connected,
    /// Connected, unencrypted and still within the time a bonded phone takes to encrypt, or not
    /// known to be either.
    Securing,
    Unsecured { since: Millis },
    /// Advertising for a connection, to whoever [`Status::pairing`] admits; `None` within a
    /// planned gap in advertising.
    Discoverable { interval_ms: Option<u32> },
    Unreachable { reason: Unreachable, since: Millis },
}

impl PhoneStatus {
    /// The six digits the user is asked about, if any.
    #[must_use]
    pub const fn ask(self) -> Option<Ask> {
        match self {
            PhoneStatus::Pairing { ask, .. } => ask,
            PhoneStatus::Off
            | PhoneStatus::Fault { .. }
            | PhoneStatus::Connected
            | PhoneStatus::Securing
            | PhoneStatus::Unsecured { .. }
            | PhoneStatus::Discoverable { .. }
            | PhoneStatus::Unreachable { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unreachable {
    Starting,
    /// The user turned discoverability off.
    Hidden,
    Busy(Conflict),
    /// The plan wants advertising and the radio has not reached it.
    NotConverged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerStatus {
    pub kind: Kind,
    pub unit: &'static str,
    pub state: PeerState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerState {
    Off,
    Finding { slow: bool, since: Millis },
    Connecting,
    /// `current` is false once the reading is older than the profile allows: shown greyed.
    Live { value: u16, age: Millis, current: bool },
    Unstable { value: Option<u16>, age: Millis, current: bool },
    Idle,
    NoContact,
    Quiet { value: Option<u16>, age: Millis },
    Reconnecting { since: Millis, attempts: u16 },
    /// Let go for lacking the service, and looked at again once `left` is up.
    Rechecking { left: Option<Millis> },
    /// Sought again once the radio has room.
    Busy(Conflict),
    Stopped(StopReason),
    Incompatible,
}

impl PeerState {
    /// Whether the link to the peripheral is up, whatever its readings.
    #[must_use]
    pub const fn connected(self) -> bool {
        match self {
            Self::Live { .. } | Self::Unstable { .. } | Self::Idle | Self::NoContact | Self::Quiet { .. } => true,
            Self::Off
            | Self::Finding { .. }
            | Self::Connecting
            | Self::Reconnecting { .. }
            | Self::Rechecking { .. }
            | Self::Busy(_)
            | Self::Stopped(_)
            | Self::Incompatible => false,
        }
    }

    /// Whether the search has stopped, as [`Stage::stopped`] has it.
    #[must_use]
    pub const fn stopped(self) -> bool {
        matches!(self, Self::Stopped(_) | Self::Incompatible)
    }
}

#[must_use]
pub fn status(state: &State, now: Instant) -> Status {
    let mut peers = [None; MAX_PERIPHERALS];
    for (out, peer) in peers.iter_mut().zip(&state.peers) {
        *out = peer.as_ref().map(|p| PeerStatus {
            kind: p.want.profile.kind,
            unit: p.want.profile.unit,
            state: peer_state(&p.machine, p.want.profile, now),
        });
    }
    Status {
        radio: match state.chip.state {
            Chip::Off => RadioStatus::Off,
            Chip::Starting { .. } => RadioStatus::Starting,
            Chip::Ready(_) => RadioStatus::Ok,
            Chip::Fault { cause, .. } => RadioStatus::Fault(cause),
        },
        phone: phone_status(state, now),
        links: Slot::ALL.map(|s| state.phones.at(s).filter(|_| matches!(state.chip.state, Chip::Ready(_))).map(|l| link_status(l, now))),
        peers,
        plan: state.plan,
        drift: state.drift_since.map_or(Millis(0), |at| now.since(at)),
        // Nobody connects to a chip that is not up.
        pairing: match state.chip.state {
            Chip::Ready(_) if state.pairing.open(now) => Admission::Open { left: state.pairing.until(now).map(|t| t.since(now)) },
            Chip::Off | Chip::Starting { .. } | Chip::Ready(_) | Chip::Fault { .. } => Admission::Locked,
        },
    }
}

fn phone_status(state: &State, now: Instant) -> PhoneStatus {
    match state.chip.state {
        Chip::Off => PhoneStatus::Off,
        Chip::Fault { cause, retry_at } => PhoneStatus::Fault { cause, retry_at },
        Chip::Starting { since } => PhoneStatus::Unreachable { reason: Unreachable::Starting, since: now.since(since) },
        // Of two as telling, the earlier slot's, as `Phones::ask` puts its question first.
        Chip::Ready(_) => match state.phones.links().map(|l| link_status(l, now)).min_by_key(|l| core::cmp::Reverse(telling(l))) {
            Some(link) => link,
            None => match state.radio.advertising {
                Some(a) if a.connectable() => PhoneStatus::Discoverable { interval_ms: Some(a.interval.min().as_millis()) },
                _ if now.since(state.silent_since) <= REACHABLE_GAP => PhoneStatus::Discoverable { interval_ms: None },
                _ => PhoneStatus::Unreachable {
                    reason: match state.phone_verdict {
                        Verdict::NotWanted => Unreachable::Hidden,
                        Verdict::Busy(c) => Unreachable::Busy(c),
                        Verdict::Fits => Unreachable::NotConverged,
                    },
                    since: now.since(state.silent_since),
                },
            },
        },
    }
}

fn link_status(l: &PhoneLink, now: Instant) -> PhoneStatus {
    match l.security {
        Security::Pairing { step: Step::Asking(ask), deadline } => PhoneStatus::Pairing { ask: Some(ask), left: deadline.since(now) },
        Security::Pairing { .. } => PhoneStatus::Pairing { ask: None, left: Millis(0) },
        Security::Secure => PhoneStatus::Connected,
        Security::Unsecured if now.since(l.since) > ASK_TO_PAIR_AFTER => PhoneStatus::Unsecured { since: now.since(l.since) },
        Security::Unsecured | Security::Unknown => PhoneStatus::Securing,
    }
}

/// How much a link's status tells the wearer beside another's: a question asked of them first,
/// then a phone connected.
fn telling(link: &PhoneStatus) -> u8 {
    match link {
        PhoneStatus::Pairing { ask: Some(_), .. } => 4,
        PhoneStatus::Connected => 3,
        PhoneStatus::Pairing { ask: None, .. } => 2,
        PhoneStatus::Unsecured { .. } => 1,
        PhoneStatus::Off | PhoneStatus::Fault { .. } | PhoneStatus::Securing | PhoneStatus::Discoverable { .. } | PhoneStatus::Unreachable { .. } => 0,
    }
}

/// The status of one peripheral; a [`Then`] being dropped towards shows as where it leads.
#[must_use]
pub fn peer_state(p: &Peripheral, profile: &Profile, now: Instant) -> PeerState {
    let stopped = |r| if r == StopReason::Incompatible { PeerState::Incompatible } else { PeerState::Stopped(r) };
    let searching = || match (p.slow_until, p.lost_since) {
        (Some(_), _) => PeerState::Finding { slow: true, since: now.since(p.chosen_at) },
        (None, Some(lost)) => PeerState::Reconnecting { since: now.since(lost), attempts: p.attempts },
        (None, None) => PeerState::Finding { slow: false, since: now.since(p.chosen_at) },
    };
    match p.stage {
        Stage::Off | Stage::Dropping { then: Then::Off, .. } => PeerState::Off,
        Stage::Busy(c) | Stage::Dropping { then: Then::Busy(c), .. } => PeerState::Busy(c),
        Stage::Stopped(r) | Stage::Dropping { then: Then::Stop(r), .. } => stopped(r),
        Stage::Dropping { then: Then::Reconnect, .. } | Stage::Seeking { .. } | Stage::Backoff { .. } | Stage::SlowWait { .. } => {
            searching()
        }
        Stage::Linked { .. } => PeerState::Connecting,
        Stage::Waiting { until } => PeerState::Rechecking { left: Some(until.since(now)) },
        Stage::Dropping { then: Then::Rediscover, .. } => PeerState::Rechecking { left: None },
        Stage::Live { since, .. } => live_state(p, profile, since, now),
    }
}

fn live_state(p: &Peripheral, profile: &Profile, since: Instant, now: Instant) -> PeerState {
    let reading = p.last.filter(|(at, _)| *at >= since);
    let heard = reading.map_or(since, |(at, _)| at);
    let age = now.since(heard);
    let shown = reading.filter(|(_, r)| age <= HIDE_AFTER && r.contact != Contact::Lost).map(|(_, r)| r.value);
    if age > profile.quiet {
        return match profile.silence {
            Silence::Idle => PeerState::Idle,
            Silence::Fault if p.unstable(profile, now, true) => PeerState::Unstable { value: shown, age, current: false },
            Silence::Fault => PeerState::Quiet { value: shown, age },
        };
    }
    let Some((_, r)) = reading else { return PeerState::Connecting };
    if r.contact == Contact::Lost {
        return PeerState::NoContact;
    }
    let current = age <= fresh_for(profile);
    if p.unstable(profile, now, false) {
        PeerState::Unstable { value: Some(r.value), age, current }
    } else {
        PeerState::Live { value: r.value, age, current }
    }
}

impl Status {
    /// Off, or held after a fault: nothing is looked for, whatever the peripherals' states say.
    #[must_use]
    pub const fn radio_down(&self) -> bool {
        matches!(self.radio, RadioStatus::Off | RadioStatus::Fault(_))
    }

    /// The console's machine line, `[ble] status phone=… peers=… radio=… plan=… drift=…s pairing=…`, with two
    /// phones linked each one's status, `phone=…+…`.
    ///
    /// # Errors
    ///
    /// Only those of `w`.
    pub fn write_line<W: Write>(&self, w: &mut W) -> fmt::Result {
        w.write_str("[ble] status phone=")?;
        match self.links {
            [Some(a), Some(b)] => {
                write_phone(w, a)?;
                w.write_char('+')?;
                write_phone(w, b)?;
            }
            _ => write_phone(w, self.phone)?,
        }
        w.write_str(" peers=")?;
        let mut any = false;
        for (i, p) in self.peers.iter().enumerate() {
            let Some(p) = p else { continue };
            if any {
                w.write_char(' ')?;
            }
            any = true;
            w.write_str(p.kind.key())?;
            let same = self.peers[..i].iter().flatten().filter(|q| q.kind == p.kind).count();
            if same > 0 {
                write!(w, "#{}", same + 1)?;
            }
            w.write_char(':')?;
            write_peer(w, p)?;
        }
        if !any {
            w.write_char('-')?;
        }
        w.write_str(" radio=")?;
        match self.radio {
            RadioStatus::Off => w.write_str("off")?,
            RadioStatus::Starting => w.write_str("starting")?,
            RadioStatus::Ok => w.write_str("ok")?,
            RadioStatus::Fault(c) => write!(w, "fault({})", cause(c))?,
        }
        w.write_str(" plan=")?;
        match self.plan {
            PlanHealth::Ok => w.write_str("ok")?,
            PlanHealth::Infeasible(c) => write!(w, "infeasible({})", conflict(c))?,
        }
        write!(w, " drift={}s pairing=", self.drift.0 / 1_000)?;
        match self.pairing {
            Admission::Locked => w.write_str("locked"),
            Admission::Open { left: None } => w.write_str("open"),
            Admission::Open { left: Some(left) } => write!(w, "open({}s)", left.0 / 1_000),
        }
    }
}

/// The least time between two status lines, so a flickering status cannot flood the console.
pub const LOG_GAP: Millis = Millis::secs(1);

/// When the status next changes by time alone, with no event.
#[must_use]
pub fn next_change(state: &State, now: Instant) -> Option<Instant> {
    let after = |at: Instant| Some(at + Millis(1)).filter(|&t| t > now);
    let securing = |l: &PhoneLink| matches!(l.security, Security::Unsecured | Security::Unknown).then(|| after(l.since + ASK_TO_PAIR_AFTER)).flatten();
    let phone = match state.chip.state {
        Chip::Ready(_) if state.phones.any() => state.phones.links().filter_map(securing).min(),
        Chip::Ready(_) if !matches!(state.radio.advertising, Some(a) if a.connectable()) => after(state.silent_since + REACHABLE_GAP),
        Chip::Off | Chip::Starting { .. } | Chip::Ready(_) | Chip::Fault { .. } => None,
    };
    let peers = state.peers.iter().flatten().any(|p| matches!(p.machine.stage, Stage::Live { .. })).then(|| now + LOG_GAP);
    [phone, peers, state.pairing.until(now)].into_iter().flatten().min()
}

impl Status {
    /// The status without its ages, countdowns and readings: what a status line is printed for a
    /// change of.
    #[must_use]
    pub fn shape(&self) -> Self {
        let shape = |phone| match phone {
            PhoneStatus::Pairing { ask, .. } => PhoneStatus::Pairing { ask, left: Millis(0) },
            PhoneStatus::Unsecured { .. } => PhoneStatus::Unsecured { since: Millis(0) },
            PhoneStatus::Unreachable { reason, .. } => PhoneStatus::Unreachable { reason, since: Millis(0) },
            p @ (PhoneStatus::Off | PhoneStatus::Fault { .. } | PhoneStatus::Connected | PhoneStatus::Securing | PhoneStatus::Discoverable { .. }) => p,
        };
        let peers = self.peers.map(|p| p.map(PeerStatus::shape));
        let pairing = match self.pairing {
            Admission::Open { left: Some(_) } => Admission::Open { left: Some(Millis(0)) },
            p @ (Admission::Locked | Admission::Open { left: None }) => p,
        };
        Self { phone: shape(self.phone), links: self.links.map(|l| l.map(shape)), peers, drift: Millis(0), pairing, ..*self }
    }
}

impl PeerStatus {
    /// The status without its ages, countdowns and reading.
    #[must_use]
    pub fn shape(self) -> Self {
        let state = match self.state {
            PeerState::Finding { slow, .. } => PeerState::Finding { slow, since: Millis(0) },
            PeerState::Live { current, .. } => PeerState::Live { value: 0, age: Millis(0), current },
            PeerState::Unstable { current, .. } => PeerState::Unstable { value: None, age: Millis(0), current },
            PeerState::Quiet { .. } => PeerState::Quiet { value: None, age: Millis(0) },
            PeerState::Reconnecting { attempts, .. } => PeerState::Reconnecting { since: Millis(0), attempts },
            PeerState::Rechecking { left } => PeerState::Rechecking { left: left.map(|_| Millis(0)) },
            s @ (PeerState::Off | PeerState::Connecting | PeerState::Idle | PeerState::NoContact | PeerState::Busy(_) | PeerState::Stopped(_) | PeerState::Incompatible) => s,
        };
        Self { state, ..self }
    }

    /// The shape without what a line for a person leaves out: whether the reading is current.
    fn human(self) -> Self {
        let state = match self.state {
            PeerState::Live { value, age, .. } => PeerState::Live { value, age, current: true },
            PeerState::Unstable { value, age, .. } => PeerState::Unstable { value, age, current: true },
            s @ (PeerState::Off
            | PeerState::Finding { .. }
            | PeerState::Connecting
            | PeerState::Idle
            | PeerState::NoContact
            | PeerState::Quiet { .. }
            | PeerState::Reconnecting { .. }
            | PeerState::Rechecking { .. }
            | PeerState::Busy(_)
            | PeerState::Stopped(_)
            | PeerState::Incompatible) => s,
        };
        Self { state, ..self }
    }

    /// The console's line for a person, `[ble] hr: lost, reconnecting (attempt 2, 12 s)`.
    ///
    /// # Errors
    ///
    /// Only those of `w`.
    pub fn write_human<W: Write>(&self, w: &mut W) -> fmt::Result {
        let (key, unit) = (self.kind.key(), self.unit);
        let secs = |m: Millis| m.0 / 1_000;
        write!(w, "[ble] {key}: ")?;
        match self.state {
            PeerState::Off => w.write_str("off"),
            PeerState::Finding { slow: true, .. } => w.write_str("not found yet; looking for a few seconds each minute"),
            PeerState::Finding { slow: false, since } => write!(w, "looking for it ({} s); wear it or turn it on", secs(since)),
            PeerState::Connecting => w.write_str("connecting"),
            PeerState::Live { value, .. } => write!(w, "live, {value} {unit}"),
            PeerState::Unstable { value: Some(value), .. } => write!(w, "{value} {unit}, signal unstable: check fit and battery"),
            PeerState::Unstable { value: None, .. } => w.write_str("signal unstable: check fit and battery"),
            PeerState::Idle => w.write_str("idle"),
            PeerState::NoContact => w.write_str("not touching skin"),
            PeerState::Quiet { age, .. } => write!(w, "nothing for {} s", secs(age)),
            PeerState::Reconnecting { since, attempts } => write!(w, "lost, reconnecting (attempt {attempts}, {} s)", secs(since)),
            PeerState::Rechecking { left: Some(left) } => write!(w, "its service is missing; looking again in {} s", left.0.div_ceil(1_000)),
            PeerState::Rechecking { left: None } => w.write_str("its service is missing; looking again"),
            PeerState::Stopped(StopReason::NotFound) => write!(w, "not found: stopped; `{key} retry` looks again"),
            PeerState::Stopped(StopReason::KeptDropping) => write!(w, "kept dropping: stopped; check fit and battery, then `{key} retry`"),
            PeerState::Stopped(StopReason::PairingFailed) => write!(w, "pairing failed: stopped; `{key} retry` tries again"),
            PeerState::Busy(c) => write!(w, "can't connect while the radio is busy ({}); it tries again after", conflict(c)),
            PeerState::Stopped(StopReason::Incompatible) | PeerState::Incompatible => w.write_str("lacks the service it was chosen for: stopped"),
        }
    }
}

/// Which statuses the console prints: each change of [`Status::shape`], held to [`LOG_GAP`].
#[derive(Clone, Copy, Debug)]
pub struct StatusLog(Shown<Status>);

impl Default for StatusLog {
    fn default() -> Self {
        Self::NEW
    }
}

/// Each change of a value's shape, held to [`LOG_GAP`].
#[derive(Clone, Copy, Debug)]
struct Shown<T> {
    last: Option<T>,
    at: Option<Instant>,
    held: bool,
}

impl<T: Copy + PartialEq> Shown<T> {
    const NEW: Self = Self { last: None, at: None, held: false };

    fn due(&mut self, now: Instant, shape: T) -> bool {
        if self.last == Some(shape) {
            self.held = false;
            return false;
        }
        if self.at.is_some_and(|at| now.since(at) < LOG_GAP) {
            self.held = true;
            return false;
        }
        self.last = Some(shape);
        self.at = Some(now);
        self.held = false;
        true
    }

    fn next(&self) -> Option<Instant> {
        self.at.filter(|_| self.held).map(|at| at + LOG_GAP)
    }
}

impl StatusLog {
    pub const NEW: Self = Self(Shown::NEW);

    /// Whether to print `s` now; once true, `s` counts as shown.
    pub fn due(&mut self, now: Instant, s: &Status) -> bool {
        self.0.due(now, s.shape())
    }

    /// Whether to print `s`, the last status for a while: any change, whatever the gap.
    pub fn last(&mut self, now: Instant, s: &Status) -> bool {
        self.0.at = None;
        self.due(now, s)
    }

    /// When a held change may be printed.
    #[must_use]
    pub fn next(&self) -> Option<Instant> {
        self.0.next()
    }
}

/// Which peripherals' lines for a person ([`PeerStatus::write_human`]) the console prints: each
/// change of a peripheral's [`PeerStatus::shape`], held to [`LOG_GAP`] for each.
#[derive(Clone, Copy, Debug)]
pub struct PeerLog([Shown<PeerStatus>; MAX_PERIPHERALS]);

impl PeerLog {
    pub const NEW: Self = Self([Shown::NEW; MAX_PERIPHERALS]);

    /// The peripherals of `s` whose line to print now; once true, each counts as shown.
    pub fn due(&mut self, now: Instant, s: &Status) -> [bool; MAX_PERIPHERALS] {
        let mut due = [false; MAX_PERIPHERALS];
        for ((d, log), p) in due.iter_mut().zip(&mut self.0).zip(&s.peers) {
            match p {
                Some(p) => *d = log.due(now, p.shape().human()),
                None => *log = Shown::NEW,
            }
        }
        due
    }

    /// When a held change may be printed.
    #[must_use]
    pub fn next(&self) -> Option<Instant> {
        self.0.iter().filter_map(Shown::next).min()
    }
}

fn write_phone<W: Write>(w: &mut W, p: PhoneStatus) -> fmt::Result {
    match p {
        PhoneStatus::Off => w.write_str("off"),
        PhoneStatus::Fault { cause: c, .. } => write!(w, "fault({})", cause(c)),
        PhoneStatus::Pairing { ask: Some(Ask::Compare(value)), left } => write!(w, "pairing({value},{}s)", left.0.div_ceil(1_000)),
        PhoneStatus::Pairing { ask: Some(Ask::Passkey(value)), left } => write!(w, "pairing(passkey:{value},{}s)", left.0.div_ceil(1_000)),
        PhoneStatus::Pairing { ask: None, .. } => w.write_str("pairing"),
        PhoneStatus::Connected => w.write_str("connected"),
        PhoneStatus::Securing => w.write_str("securing"),
        PhoneStatus::Unsecured { since } => write!(w, "unsecured({}s)", since.0 / 1_000),
        PhoneStatus::Discoverable { interval_ms: Some(ms) } => write!(w, "discoverable({ms}ms)"),
        PhoneStatus::Discoverable { interval_ms: None } => w.write_str("discoverable"),
        PhoneStatus::Unreachable { reason, since } => {
            let reason = match reason {
                Unreachable::Starting => "starting",
                Unreachable::Hidden => "hidden",
                Unreachable::Busy(c) => conflict(c),
                Unreachable::NotConverged => "not-converged",
            };
            write!(w, "unreachable({reason},{}s)", since.0 / 1_000)
        }
    }
}

fn write_peer<W: Write>(w: &mut W, p: &PeerStatus) -> fmt::Result {
    let tenths = |age: Millis| (age.0 / 1_000, age.0 % 1_000 / 100);
    let unit = p.unit;
    match p.state {
        PeerState::Off => w.write_str("off"),
        PeerState::Finding { slow: true, .. } => w.write_str("finding(slow)"),
        PeerState::Finding { slow: false, since } => write!(w, "finding({}s)", since.0 / 1_000),
        PeerState::Connecting => w.write_str("connecting"),
        PeerState::Live { value, age, .. } => {
            let (secs, tenth) = tenths(age);
            write!(w, "live({value}{unit},{secs}.{tenth}s)")
        }
        PeerState::Unstable { value, age, .. } => {
            let (secs, tenth) = tenths(age);
            match value {
                Some(value) => write!(w, "unstable({value}{unit},{secs}.{tenth}s)"),
                None => write!(w, "unstable(-,{secs}.{tenth}s)"),
            }
        }
        PeerState::Idle => w.write_str("idle"),
        PeerState::NoContact => w.write_str("no-contact"),
        PeerState::Quiet { value: Some(value), age } => write!(w, "quiet({value}{unit},{}s)", age.0 / 1_000),
        PeerState::Quiet { value: None, age } => write!(w, "quiet(-,{}s)", age.0 / 1_000),
        PeerState::Reconnecting { since, .. } => write!(w, "reconnecting({}s)", since.0 / 1_000),
        PeerState::Rechecking { left: Some(left) } => write!(w, "rechecking({}s)", left.0.div_ceil(1_000)),
        PeerState::Rechecking { left: None } => w.write_str("rechecking"),
        PeerState::Busy(c) => write!(w, "busy({})", conflict(c)),
        PeerState::Stopped(reason) => {
            let reason = match reason {
                StopReason::NotFound => "not-found",
                StopReason::KeptDropping => "kept-dropping",
                StopReason::PairingFailed => "pairing-failed",
                StopReason::Incompatible => "incompatible",
            };
            write!(w, "stopped({reason})")
        }
        PeerState::Incompatible => w.write_str("incompatible"),
    }
}

fn cause(c: FaultCause) -> &'static str {
    match c {
        FaultCause::StartFailed => "start-failed",
        FaultCause::BaselineRefused => "baseline-refused",
        FaultCause::KeptResetting => "kept-resetting",
        FaultCause::KeptBusy => "kept-busy",
    }
}

fn conflict(c: Conflict) -> &'static str {
    match c {
        Conflict::Phone => "phone",
        Conflict::Peripheral => "peripheral",
        Conflict::Scan => "scan",
        Conflict::Transfer => "transfer",
        Conflict::Refused => "refused",
        Conflict::Capacity => "capacity",
    }
}
