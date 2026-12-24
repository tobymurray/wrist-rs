//! What went wrong and how often, kept as the core judges it, for the console.
#![warn(clippy::wildcard_enum_match_arm)]

use core::fmt::{self, Write};

use crate::policy::chip;
use crate::policy::engine::Input;
use crate::policy::invariants::Invariant;
use crate::policy::phone::{Security, Slot, MAX_PHONES};
use crate::policy::status::{status, PhoneStatus, Unreachable};
use crate::policy::{Holder, State};
use crate::{
    ConnHandle, Failure, FailureKind, Instant, Millis, Op, PairingEvent, PairingStep, PeerAddr, RadioEvent, ResetCause, SchedKind,
};

/// A phone link that ends this soon after encrypting is counted as ending early.
pub const EARLY_END: Millis = Millis::secs(10);

/// The window the operations' peak is counted over, as I2 counts it.
pub const COMMAND_WINDOW: Millis = Millis::mins(1);

/// The most operations in one [`COMMAND_WINDOW`] the peak can tell apart, more than I2 allows;
/// more read as at least this.
pub const PEAK_KEPT: usize = 64;

/// Counts by key, for the first `N` keys seen; later keys are only counted together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts<K: Copy + PartialEq, const N: usize> {
    pub rows: [Option<(K, u32)>; N],
    pub other: u32,
}

impl<K: Copy + PartialEq, const N: usize> Counts<K, N> {
    pub const NEW: Self = Self { rows: [None; N], other: 0 };

    pub fn add(&mut self, key: K) {
        if let Some((_, n)) = self.rows.iter_mut().flatten().find(|(k, _)| *k == key) {
            *n += 1;
        } else if let Some(slot) = self.rows.iter_mut().find(|r| r.is_none()) {
            *slot = Some((key, 1));
        } else {
            self.other += 1;
        }
    }

    #[must_use]
    pub fn total(&self) -> u32 {
        self.rows.iter().flatten().map(|(_, n)| n).sum::<u32>() + self.other
    }

    fn write<W: Write>(&self, w: &mut W, key: impl Fn(&mut W, K) -> fmt::Result) -> fmt::Result {
        let mut any = false;
        for &(k, n) in self.rows.iter().flatten() {
            w.write_char(' ')?;
            key(w, k)?;
            write!(w, " x{n}")?;
            any = true;
        }
        if self.other > 0 {
            write!(w, " other x{}", self.other)?;
        } else if !any {
            w.write_str(" none")?;
        }
        Ok(())
    }
}

/// Why the core restarted a chip that was starting or up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    Reset(ResetCause),
    StartFailed,
    BaselineRefused,
    /// A start's deadline passed.
    Deadline,
    /// The busy budget ran out.
    Busy,
}

impl Restart {
    /// Why, from the event that restarted a chip starting or up; `None` for an event that never
    /// restarts one.
    #[must_use]
    pub const fn of(e: chip::Event) -> Option<Self> {
        match e {
            chip::Event::Reset(c) => Some(Self::Reset(c)),
            chip::Event::StartFailed => Some(Self::StartFailed),
            chip::Event::BaselineRefused => Some(Self::BaselineRefused),
            chip::Event::BusySpent => Some(Self::Busy),
            chip::Event::Tick => Some(Self::Deadline),
            chip::Event::RadioOn | chip::Event::RadioOff | chip::Event::Ready(_) | chip::Event::Retry => None,
        }
    }
}

/// When a spell started, and the longest one that has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spell {
    from: Option<Instant>,
    worst: Millis,
}

impl Spell {
    fn track(&mut self, now: Instant, from: Option<Instant>) {
        match (self.from, from) {
            (Some(was), None) => {
                self.worst = self.worst.max(now.since(was));
                self.from = None;
            }
            (None, Some(f)) => self.from = Some(f),
            _ => {}
        }
    }

    #[must_use]
    pub fn now(&self, now: Instant) -> Millis {
        self.from.map_or(Millis(0), |f| now.since(f))
    }

    #[must_use]
    pub fn worst(&self, now: Instant) -> Millis {
        self.worst.max(self.now(now))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tally {
    /// The core's operations refused or failed, by kind and the chip's own code; an ask held
    /// for the central's answer is not one.
    pub failures: Counts<(FailureKind, u16), 8>,
    /// Ends of the core's phone link, by reason.
    pub hang_ups: Counts<u8, 6>,
    /// Pairings and bonded reconnects alike: the chip reports both as complete.
    pub pairings_ok: u32,
    pub pairing_failures: Counts<PairingStep, 6>,
    /// The step of the last pairing that failed, and its link's peer.
    pub last_pairing_failure: Option<(Option<PeerAddr>, PairingStep)>,
    /// Phone links a resync found gone, whose end the core was never told.
    pub vanished: u32,
    /// Parameter requests the peer never answered, as the chip's L2CAP timeout says: on the
    /// phone's link, then on the straps'.
    pub unanswered: [u32; 2],
    /// The phone link's failures to encrypt, by the chip's reason.
    pub encryption_failures: Counts<u8, 4>,
    /// Ends of the phone link within [`EARLY_END`] of its encrypting, by reason.
    pub early_ends: Counts<u8, 8>,
    pub restarts: Counts<Restart, 4>,
    /// Alarms raised, by the invariant broken.
    pub alarms: Counts<Invariant, 3>,
    /// The most operations the core asked for in any [`COMMAND_WINDOW`], up to [`PEAK_KEPT`],
    /// past each phone link's own.
    pub commands_peak: u32,
    asked: [Option<Instant>; PEAK_KEPT],
    asked_next: usize,
    /// The phone unreachable for a reason other than being hidden.
    pub unreachable: Spell,
    pub drift: Spell,
    /// Hidden at the last step: an unreachable spell after it starts then, not where advertising
    /// stopped.
    hidden: bool,
    /// Each phone's link as the last step left it, by its slot, and since when it has been secure.
    phones: [Option<(ConnHandle, Option<Instant>)>; MAX_PHONES],
}

impl Tally {
    pub const NEW: Self = Self {
        failures: Counts::NEW,
        hang_ups: Counts::NEW,
        pairings_ok: 0,
        pairing_failures: Counts::NEW,
        last_pairing_failure: None,
        encryption_failures: Counts::NEW,
        early_ends: Counts::NEW,
        vanished: 0,
        unanswered: [0; 2],
        restarts: Counts::NEW,
        alarms: Counts::NEW,
        commands_peak: 0,
        asked: [None; PEAK_KEPT],
        asked_next: 0,
        unreachable: Spell { from: None, worst: Millis(0) },
        drift: Spell { from: None, worst: Millis(0) },
        hidden: false,
        phones: [None; MAX_PHONES],
    };

    /// An operation the core counts as refused or failed.
    pub fn failure(&mut self, f: Failure) {
        self.failures.add((f.kind, f.native));
    }

    /// A start the core asked for that cut short a chip starting or up.
    pub fn restart(&mut self, why: Restart) {
        self.restarts.add(why);
    }

    /// An alarm the core raised.
    pub fn alarm(&mut self, broken: Invariant) {
        self.alarms.add(broken);
    }

    /// The operations asked within the [`COMMAND_WINDOW`] ending at `now`, past each phone link's
    /// own.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn commands_within(&self, now: Instant) -> u32 {
        self.asked.iter().flatten().filter(|&&t| now.since(t) < COMMAND_WINDOW).count() as u32
    }

    /// The end of one of the core's steps: what it was told, the state it reached, and the
    /// operation it asked for, unless the phone link's own ([`crate::policy::engine::Outputs::own`]).
    pub fn step(&mut self, now: Instant, input: &Input, state: &State, asked: Option<Op>) {
        if let Input::Radio(e) = *input {
            self.event(now, e, state);
        }
        if asked.is_some() {
            self.ask(now);
        }
        for (was, slot) in self.phones.iter_mut().zip(Slot::ALL) {
            let l = state.phones.at(slot);
            let link = l.map(|l| l.link);
            let before = was.filter(|&(w, _)| Some(w) == link);
            if matches!(input, Input::Snapshot(_)) && was.is_some() && before.is_none() {
                self.vanished += 1;
            }
            let secure = l.is_some_and(|l| l.security == Security::Secure);
            let since = before.and_then(|(_, since)| since).or(Some(now)).filter(|_| secure);
            *was = link.map(|link| (link, since));
        }
        let (unreachable, hidden) = match status(state, now).phone {
            PhoneStatus::Unreachable { reason: Unreachable::Hidden, .. } => (None, true),
            PhoneStatus::Unreachable { since, .. } => (Some(if self.hidden { now } else { now - since }), false),
            PhoneStatus::Off
            | PhoneStatus::Fault { .. }
            | PhoneStatus::Pairing { .. }
            | PhoneStatus::Connected
            | PhoneStatus::Securing
            | PhoneStatus::Unsecured { .. }
            | PhoneStatus::Discoverable { .. } => (None, false),
        };
        self.hidden = hidden;
        self.unreachable.track(now, unreachable);
        self.drift.track(now, state.drift_since);
    }

    /// The core's phone links as they stood before this step's event.
    fn event(&mut self, now: Instant, e: RadioEvent, state: &State) {
        let phone = |link: ConnHandle| self.phones.iter().flatten().find(|&&(l, _)| l == link).copied();
        match e {
            RadioEvent::LinkDown { link, reason } => {
                let Some((_, secure_since)) = phone(link) else { return };
                let reason = reason.0;
                self.hang_ups.add(reason);
                if secure_since.is_some_and(|at| now.since(at) <= EARLY_END) {
                    self.early_ends.add(reason);
                }
            }
            RadioEvent::Pairing(PairingEvent { link, step }) if phone(link).is_some() => match step {
                PairingStep::Complete => self.pairings_ok += 1,
                PairingStep::Failed(_) | PairingStep::TimedOut | PairingStep::LocalKeyMissing | PairingStep::PeerKeyMissing => {
                    self.pairing_failures.add(step);
                    self.last_pairing_failure = Some((state.phones.held(link).map(|l| l.peer), step));
                }
                PairingStep::Numeric(_) | PairingStep::PasskeyWanted => {}
            },
            RadioEvent::Encryption { link, on: Err(reason) } if phone(link).is_some() => self.encryption_failures.add(reason.0),
            RadioEvent::ParamsUnanswered { link } => match state.holder(link) {
                Some(Holder::Phone(_)) => self.unanswered[0] += 1,
                Some(Holder::Strap(_)) => self.unanswered[1] += 1,
                None => {}
            },
            // Pairing and encryption count only on a phone's link, and encryption only when it fails.
            RadioEvent::Pairing(_)
            | RadioEvent::Encryption { .. }
            | RadioEvent::Ready(_)
            | RadioEvent::ChipReset(_)
            | RadioEvent::Done(..)
            | RadioEvent::LinkUp { .. }
            | RadioEvent::LinkBroken { .. }
            | RadioEvent::Params { .. }
            | RadioEvent::ParamsAnswered { .. }
            | RadioEvent::BondLost
            | RadioEvent::Mtu(..)
            | RadioEvent::DataLength { .. }
            | RadioEvent::PeerParamRequest { .. }
            | RadioEvent::Notification { .. }
            | RadioEvent::ServerWrite { .. }
            | RadioEvent::ServerWriteAsked(_)
            | RadioEvent::ServerSubscribe { .. }
            | RadioEvent::Report(_)
            | RadioEvent::ScanDone
            | RadioEvent::EventsLost(_)
            | RadioEvent::Unknown { .. } => {}
        }
    }

    /// One operation asked at `now`; the peak is the most within any window ending at an ask.
    #[allow(clippy::cast_possible_truncation)]
    fn ask(&mut self, now: Instant) {
        self.asked[self.asked_next] = Some(now);
        self.asked_next = (self.asked_next + 1) % PEAK_KEPT;
        let within = self.asked.iter().flatten().filter(|&&t| now.since(t) < COMMAND_WINDOW).count();
        self.commands_peak = self.commands_peak.max(within as u32);
    }

    /// `[ble] counts …`, one line, its spells measured to `now`.
    ///
    /// # Errors
    ///
    /// Only those of `w`.
    pub fn write_line<W: Write>(&self, w: &mut W, now: Instant) -> fmt::Result {
        w.write_str("[ble] counts: failures")?;
        self.failures.write(w, |w, (kind, native)| {
            write_kind(w, kind)?;
            write!(w, "/{native:02X}")
        })?;
        w.write_str("; phone hang-ups")?;
        self.hang_ups.write(w, |w, r| write!(w, "{r:02X}"))?;
        if self.vanished > 0 {
            write!(w, "; phone links found gone by a resync {}", self.vanished)?;
        }
        if self.unanswered != [0; 2] {
            write!(w, "; interval requests never answered: phone {}, straps {}", self.unanswered[0], self.unanswered[1])?;
        }
        write!(w, "; pairings and bonded reconnects ok {}, pairings failed", self.pairings_ok)?;
        self.pairing_failures.write(w, write_step)?;
        if let Some((peer, step)) = self.last_pairing_failure {
            w.write_str(" (last ")?;
            write_step(w, step)?;
            if let Some(peer) = peer {
                w.write_str(" from ")?;
                write_peer(w, peer)?;
            }
            w.write_char(')')?;
        }
        w.write_str("; encryption failed")?;
        self.encryption_failures.write(w, |w, r| write!(w, "{r:02X}"))?;
        write!(w, "; hung up within {} s of encrypting", EARLY_END.0 / 1_000)?;
        self.early_ends.write(w, |w, r| write!(w, "{r:02X}"))?;
        w.write_str("; chip restarts")?;
        self.restarts.write(w, |w, r| w.write_str(restart_name(r)))?;
        w.write_str("; alarms")?;
        self.alarms.write(w, |w, i| w.write_str(invariant_name(i)))?;
        let at_least = if self.commands_peak as usize >= PEAK_KEPT { "at least " } else { "" };
        write!(
            w,
            "; operations in a minute, phone links' own left out, at most {at_least}{}; unreachable now {} s, worst {} s; plan drift now {} s, worst {} s",
            self.commands_peak,
            self.unreachable.now(now).0 / 1_000,
            self.unreachable.worst(now).0 / 1_000,
            self.drift.now(now).0 / 1_000,
            self.drift.worst(now).0 / 1_000,
        )
    }
}

impl Default for Tally {
    fn default() -> Self {
        Self::NEW
    }
}

fn write_kind<W: Write>(w: &mut W, k: FailureKind) -> fmt::Result {
    w.write_str(match k {
        FailureKind::Schedule(SchedKind::NewIntervalFailed) => "schedule-interval",
        FailureKind::Schedule(SchedKind::IntervalTooLarge) => "schedule-too-large",
        FailureKind::Schedule(SchedKind::LengthFailed) => "schedule-length",
        FailureKind::Schedule(SchedKind::Excluded(_)) => "schedule-excluded",
        FailureKind::Schedule(SchedKind::NoSlot) => "schedule-no-slot",
        FailureKind::ModeExclusion => "mode",
        FailureKind::Busy => "busy",
        FailureKind::NotTaken => "not-taken",
        FailureKind::NotConnected => "not-connected",
        FailureKind::PeerRejected => "peer-rejected",
        FailureKind::NoResources => "no-resources",
        FailureKind::Timeout => "timeout",
        FailureKind::Spent => "spent",
        FailureKind::NotEstablished => "not-established",
        FailureKind::Unknown => "unknown",
    })
}

fn write_step<W: Write>(w: &mut W, s: PairingStep) -> fmt::Result {
    match s {
        PairingStep::LocalKeyMissing => w.write_str("local-key-missing"),
        PairingStep::PeerKeyMissing => w.write_str("peer-key-missing"),
        PairingStep::TimedOut => w.write_str("timeout"),
        PairingStep::Failed(Some(r)) => write!(w, "failed/{:02X}", r.0),
        // Only failures are counted.
        PairingStep::Failed(None) | PairingStep::Numeric(_) | PairingStep::PasskeyWanted | PairingStep::Complete => w.write_str("failed"),
    }
}

#[must_use]
pub fn invariant_name(i: Invariant) -> &'static str {
    match i {
        Invariant::Reachable => "reachable",
        Invariant::BoundedEffort => "bounded-effort",
        Invariant::Converges => "converges",
        Invariant::TruthfulStatus => "truthful-status",
        Invariant::SecurityOrder => "security-order",
        Invariant::PhoneFirst => "phone-first",
        Invariant::NothingSilent => "nothing-silent",
        Invariant::NoExecutorHolds => "no-executor-holds",
        Invariant::PeripheralsEnd => "peripherals-end",
    }
}

fn restart_name(r: Restart) -> &'static str {
    match r {
        Restart::Reset(ResetCause::PowerOn) => "reset-power-on",
        Restart::Reset(ResetCause::Watchdog) => "reset-watchdog",
        Restart::Reset(ResetCause::Lockup) => "reset-lockup",
        Restart::Reset(ResetCause::Brownout) => "reset-brownout",
        Restart::Reset(ResetCause::Crash) => "reset-crash",
        Restart::Reset(ResetCause::Updater) => "reset-updater",
        Restart::Reset(ResetCause::Other) => "reset-other",
        Restart::StartFailed => "start-failed",
        Restart::BaselineRefused => "baseline-refused",
        Restart::Deadline => "deadline",
        Restart::Busy => "busy",
    }
}

fn write_peer<W: Write>(w: &mut W, p: PeerAddr) -> fmt::Result {
    for (i, b) in p.addr.raw().iter().rev().enumerate() {
        if i > 0 {
            w.write_char(':')?;
        }
        write!(w, "{b:02X}")?;
    }
    Ok(())
}
