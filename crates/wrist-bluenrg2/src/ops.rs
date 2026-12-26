//! The operations the chip has taken: their ids, their deadlines, and what ends each.

use bluenrg2::BleStatus;
use wrist_ble::{ConnHandle, Failure, FailureKind, LeConnRole, LinkStatus, Lost, Op, OpId, OpKind, Outcome, PairingEvent, RadioEvent, SchedKind, MAX_LINKS};

use crate::client::{Gathered, Piece};
use crate::driver::Unanswered;

/// The most operations waiting for their end at once.
pub const MAX_PENDING: usize = 8;
/// The most endings waiting to be reported.
const MAX_ENDED: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    id: OpId,
    kind: OpKind,
    link: Option<ConnHandle>,
    deadline: u64,
    /// A GATT procedure's findings, until the chip ends it.
    gathered: Option<Gathered>,
}

/// The operations taken and not yet ended, and the endings to report, oldest first.
#[derive(Clone, Copy, Debug)]
pub struct Ops {
    pending: [Option<Pending>; MAX_PENDING],
    next: u16,
    ended: [Option<(OpId, Result<Outcome, Failure>)>; MAX_ENDED],
    /// An ending found no room: the next report says events were lost.
    lost: bool,
    links: Links,
}

impl Default for Ops {
    fn default() -> Self {
        Self { pending: [None; MAX_PENDING], next: 0, ended: [None; MAX_ENDED], lost: false, links: Links::default() }
    }
}

/// What the chip's events have shown of each link: whether it went down, the role it is held in,
/// and whether it was secured since the last command.
#[derive(Clone, Copy, Debug, Default)]
pub struct Links {
    /// Links seen going down and not up since, oldest first; let go when events are lost.
    down: [Option<ConnHandle>; MAX_LINKS],
    /// Links the watch holds as peripheral: an ask on one ends with the central's L2CAP answer.
    peripheral: [Option<ConnHandle>; MAX_LINKS],
    /// Links whose encryption changed, or whose pairing moved on, since the last command went out:
    /// a security request answered now has already ended.
    secured: [Option<ConnHandle>; MAX_LINKS],
}

impl Links {
    /// A command goes out: what came before it ended nothing it asks.
    pub fn sending(&mut self) {
        self.secured = [None; MAX_LINKS];
    }

    /// How `op`, its command accepted, has already ended: at once, or by an event ahead of the
    /// reply; `None` while an event still to come ends it.
    #[must_use]
    pub fn taken(&self, op: &Op) -> Option<Result<Outcome, Failure>> {
        let kind = op.kind();
        let on = |links: &[Option<ConnHandle>]| op.link().is_some_and(|l| links.contains(&Some(l)));
        if !kind.ends_with_event() && Gathered::of(op).is_none() {
            return Some(Ok(Outcome::Done));
        }
        if on(&self.down) {
            return Some(if kind == OpKind::Disconnect { Ok(Outcome::Done) } else { Err(Failure { kind: FailureKind::NotConnected, native: 0 }) });
        }
        (kind == OpKind::RequestSecurity && on(&self.secured)).then_some(Ok(Outcome::Done))
    }

    pub fn saw(&mut self, event: &RadioEvent) {
        match *event {
            RadioEvent::Ready(_) | RadioEvent::ChipReset(_) => self.peripheral = [None; MAX_LINKS],
            RadioEvent::EventsLost(_) => self.down = [None; MAX_LINKS],
            RadioEvent::LinkUp { link, role, .. } => {
                self.forget_role(link);
                if role == LeConnRole::Peripheral {
                    if let Some(free) = self.peripheral.iter_mut().find(|p| p.is_none()) {
                        *free = Some(link);
                    }
                }
                if let Some(i) = self.down.iter().position(|d| *d == Some(link)) {
                    self.down.copy_within(i + 1.., i);
                    self.down[MAX_LINKS - 1] = None;
                }
            }
            RadioEvent::LinkDown { link, .. } => {
                self.forget_role(link);
                if !self.down.contains(&Some(link)) {
                    if let Some(i) = self.down.iter().position(Option::is_none) {
                        self.down[i] = Some(link);
                    } else {
                        self.down.rotate_left(1);
                        self.down[MAX_LINKS - 1] = Some(link);
                    }
                }
            }
            RadioEvent::Encryption { link, .. } | RadioEvent::Pairing(PairingEvent { link, .. }) if !self.secured.contains(&Some(link)) => {
                if let Some(free) = self.secured.iter_mut().find(|s| s.is_none()) {
                    *free = Some(link);
                }
            }
            _ => {}
        }
    }

    /// A snapshot found `links`, in the roles it gives them.
    pub fn resynced(&mut self, links: &[Option<LinkStatus>]) {
        self.peripheral = [None; MAX_LINKS];
        for (slot, l) in self.peripheral.iter_mut().zip(links.iter().flatten().filter(|l| l.role == LeConnRole::Peripheral)) {
            *slot = Some(l.link);
        }
    }

    #[must_use]
    pub fn down(&self, link: ConnHandle) -> bool {
        self.down.contains(&Some(link))
    }

    fn peripheral(&self, link: ConnHandle) -> bool {
        self.peripheral.contains(&Some(link))
    }

    /// `op`'s refusal with `status`: as [`refused`] reads it on the link's role, a link already
    /// down not connected whatever the code.
    #[must_use]
    pub fn refused(&self, op: &Op, status: BleStatus) -> Failure {
        match op.link() {
            Some(l) if self.down(l) => Failure { kind: FailureKind::NotConnected, native: u16::from(status.into_inner()) },
            l => refused(op, l.map(|l| if self.peripheral(l) { LeConnRole::Peripheral } else { LeConnRole::Central }), status),
        }
    }

    fn forget_role(&mut self, link: ConnHandle) {
        for p in &mut self.peripheral {
            if *p == Some(link) {
                *p = None;
            }
        }
    }
}

/// A command's refusal as the core sees it, the chip's code kept.
#[must_use]
pub fn refusal(status: BleStatus) -> Failure {
    let kind = match status {
        BleStatus::COMMAND_DISALLOWED | BleStatus::NOT_ALLOWED => FailureKind::ModeExclusion,
        BleStatus::NO_VALID_SLOT => FailureKind::Schedule(SchedKind::NoSlot),
        BleStatus::NEW_INTERVAL_FAILED => FailureKind::Schedule(SchedKind::NewIntervalFailed),
        BleStatus::INTERVAL_TOO_LARGE => FailureKind::Schedule(SchedKind::IntervalTooLarge),
        BleStatus::LENGTH_FAILED => FailureKind::Schedule(SchedKind::LengthFailed),
        BleStatus::INSUFFICIENT_RESOURCES => FailureKind::NoResources,
        BleStatus::UNKNOWN_CONNECTION_ID => FailureKind::NotConnected,
        BleStatus::CONNECTION_FAILED_TO_ESTABLISH => FailureKind::NotEstablished,
        _ => FailureKind::Unknown,
    };
    Failure { kind, native: u16::from(status.into_inner()) }
}

/// `op`'s refusal, its link `held_as`: as [`refusal`] reads it, but an interval ask refused
/// `NOT_ALLOWED` is busy, a security request refused for an unknown connection and a peripheral's
/// interval ask refused `INVALID_PARAMS` are for good (HARDWARE.md), and on a central link
/// `COMMAND_DISALLOWED` and `NOT_ALLOWED` are busy (UNA's `AccessoryLink`). A link out refused
/// `FAILED`, ST's general failure, is excluded, as beside advertising at seven links (HARDWARE.md).
#[must_use]
pub fn refused(op: &Op, held_as: Option<LeConnRole>, status: BleStatus) -> Failure {
    let kind = match (op.kind(), held_as, status) {
        (OpKind::UpdateParams, _, BleStatus::NOT_ALLOWED) | (_, Some(LeConnRole::Central), BleStatus::COMMAND_DISALLOWED | BleStatus::NOT_ALLOWED) => {
            FailureKind::Busy
        }
        (OpKind::RequestSecurity, _, BleStatus::STATUS_UNKNOWN_CONNECTION_ID) | (OpKind::UpdateParams, Some(LeConnRole::Peripheral), BleStatus::INVALID_PARAMS) => {
            FailureKind::Spent
        }
        (OpKind::Connect, _, BleStatus::FAILED) => FailureKind::ModeExclusion,
        _ => return refusal(status),
    };
    Failure { kind, native: u16::from(status.into_inner()) }
}

/// A command that got no answer, as the core sees it.
#[must_use]
pub fn unanswered(why: Unanswered) -> Failure {
    let kind = match why {
        Unanswered::NoReply => FailureKind::Timeout,
        Unanswered::NotTaken | Unanswered::Restarted => FailureKind::NotTaken,
        Unanswered::TooLong => FailureKind::Unknown,
    };
    Failure { kind, native: 0 }
}

impl Ops {
    /// `op`, answered with `status`: taken, with its id and `deadline`, or refused. An
    /// operation its answer ends is reported ended at once, and so is one whose link went down
    /// before the answer: a hang-up done, anything else not connected. A cancel taken ends the
    /// connection it cancels.
    ///
    /// # Errors
    ///
    /// The chip refused it, or more are waiting than fit; a refusal on a link already down is
    /// not connected, whatever the chip's code.
    pub fn answered(&mut self, op: &Op, status: BleStatus, deadline: u64) -> Result<OpId, Failure> {
        if !status.is_success() {
            return Err(self.links.refused(op, status));
        }
        let kind = op.kind();
        if kind == OpKind::CancelConnect {
            self.settle(|p| p.kind == OpKind::Connect, None);
        }
        let id = OpId(self.next);
        if let Some(end) = self.links.taken(op) {
            self.end(id, end);
        } else {
            let slot = self.pending.iter_mut().find(|p| p.is_none()).ok_or(Failure { kind: FailureKind::NoResources, native: 0 })?;
            *slot = Some(Pending { id, kind, link: op.link(), deadline, gathered: Gathered::of(op) });
        }
        self.next = self.next.wrapping_add(1);
        Ok(id)
    }

    /// What `event` ends: an operation it is the end of, or one on a link it takes down; a chip
    /// that restarted holds none.
    pub fn saw(&mut self, event: &RadioEvent) {
        self.links.saw(event);
        match *event {
            RadioEvent::Ready(_) | RadioEvent::ChipReset(_) => self.pending = [None; MAX_PENDING],
            RadioEvent::LinkUp { role: LeConnRole::Central, .. } => self.settle(|p| p.kind == OpKind::Connect, None),
            RadioEvent::LinkDown { link, .. } => self.went_down(link),
            // On a peripheral link the central's answer has ended the ask: an update completing
            // there may be an earlier ask's, with a newer one now on air.
            RadioEvent::Params { link, .. } if !self.links.peripheral(link) => {
                self.oldest_ask(link);
            }
            RadioEvent::ParamsAnswered { link, accepted } => {
                if let Some(p) = self.oldest_ask(link).filter(|_| accepted) {
                    self.end(p.id, Ok(Outcome::Done));
                }
            }
            // The core ends it, as it ends a refused one.
            RadioEvent::ParamsUnanswered { link } => {
                self.oldest_ask(link);
            }
            RadioEvent::Encryption { link, .. } | RadioEvent::Pairing(PairingEvent { link, .. }) => {
                self.settle(|p| p.kind == OpKind::RequestSecurity && p.link == Some(link), None);
            }
            _ => {}
        }
    }

    /// [`Links::sending`].
    pub fn sending(&mut self) {
        self.links.sending();
    }

    /// The oldest parameter ask on `link`, taken.
    fn oldest_ask(&mut self, link: ConnHandle) -> Option<Pending> {
        let next = self.next;
        let asks = self.pending.iter_mut().filter(|p| p.is_some_and(|p| p.kind == OpKind::UpdateParams && p.link == Some(link)));
        asks.max_by_key(|p| p.map_or(0, |p| next.wrapping_sub(p.id.0))).and_then(Option::take)
    }

    /// `link` went down: its hang-up is over, and what else waited on it fails.
    fn went_down(&mut self, link: ConnHandle) {
        self.settle(|p| p.kind == OpKind::Disconnect && p.link == Some(link), None);
        self.settle(|p| p.link == Some(link), Some(Failure { kind: FailureKind::NotConnected, native: 0 }));
    }

    /// What a response on `link` tells the GATT procedure under way there, the only one (Core Vol 3 Part F 3.3.2).
    pub fn piece(&mut self, link: ConnHandle, p: Piece) {
        let Some(slot) = self.pending.iter_mut().find(|q| q.is_some_and(|q| q.link == Some(link) && q.gathered.is_some())) else { return };
        let Some(q) = slot.as_mut() else { return };
        let Some(ended) = q.gathered.as_mut().and_then(|g| g.take(p)) else { return };
        let id = q.id;
        *slot = None;
        self.end(id, ended);
    }

    /// A read's value on `link`, for the read under way there.
    pub fn read(&mut self, link: ConnHandle, v: wrist_ble::Payload) {
        if let Some(g) = self.pending.iter_mut().flatten().find(|q| q.link == Some(link)).and_then(|q| q.gathered.as_mut()) {
            g.read(v);
        }
    }

    /// The connection attempt ended with `status`; a success ends nothing, the link's coming up does.
    pub fn connect_ended(&mut self, status: BleStatus) {
        if !status.is_success() {
            self.settle(|p| p.kind == OpKind::Connect, Some(refusal(status)));
        }
    }

    /// A snapshot found only `links`: an operation on any other link ends as its going down ends it,
    /// and a connection ends once the chip is not `initiating`.
    pub fn resynced(&mut self, links: &[Option<LinkStatus>], initiating: bool) {
        self.links.resynced(links);
        let gone = |l: ConnHandle| !links.iter().flatten().any(|k| k.link == l);
        self.settle(|p| p.kind == OpKind::Disconnect && p.link.is_some_and(gone), None);
        self.settle(|p| p.link.is_some_and(gone) || (p.kind == OpKind::Connect && !initiating), Some(Failure { kind: FailureKind::NotConnected, native: 0 }));
    }

    /// Operations past their deadline, ended with a timeout.
    pub fn expire(&mut self, now: u64) {
        while let Some(p) = self.take(|p| now >= p.deadline) {
            self.end(p.id, Err(Failure { kind: FailureKind::Timeout, native: 0 }));
        }
    }

    /// The next ending to report.
    pub fn ended(&mut self) -> Option<RadioEvent> {
        if core::mem::take(&mut self.lost) {
            return Some(RadioEvent::EventsLost(Lost::Driver));
        }
        let (id, r) = self.ended[0].take()?;
        self.ended.rotate_left(1);
        Some(RadioEvent::Done(id, r))
    }

    /// Whether a connection the chip took is still under way.
    #[must_use]
    pub fn connecting(&self) -> bool {
        self.pending.iter().flatten().any(|p| p.kind == OpKind::Connect)
    }

    /// The earliest deadline of those waiting.
    #[must_use]
    pub fn due(&self) -> Option<u64> {
        self.pending.iter().flatten().map(|p| p.deadline).min()
    }

    /// Every pending operation `which` picks ends: by the event, or with `failure`.
    fn settle(&mut self, which: impl Fn(&Pending) -> bool, failure: Option<Failure>) {
        while let Some(p) = self.take(&which) {
            if let Some(f) = failure {
                self.end(p.id, Err(f));
            }
        }
    }

    fn take(&mut self, which: impl Fn(&Pending) -> bool) -> Option<Pending> {
        self.pending.iter_mut().find(|p| p.as_ref().is_some_and(&which))?.take()
    }

    fn end(&mut self, id: OpId, r: Result<Outcome, Failure>) {
        match self.ended.iter_mut().find(|e| e.is_none()) {
            Some(slot) => *slot = Some((id, r)),
            None => self.lost = true,
        }
    }
}

