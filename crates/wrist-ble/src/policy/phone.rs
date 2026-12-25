//! The links centrals hold, with this device as the peripheral of each.

use crate::{ConnHandle, Instant, Millis, PairingStep, PeerAddr, SixDigits};

/// A link left unencrypted this long is asked to pair: well past a bonded central's own
/// encryption start (HARDWARE.md).
pub const ASK_TO_PAIR_AFTER: Millis = Millis::secs(5);


/// The Security Manager's timeout (Core 6.0 Vol 3 Part H §3.4). The chip ends an unanswered
/// comparison at it, with no answer from the watch (HARDWARE.md).
pub const SMP_TIMEOUT: Millis = Millis::secs(30);

/// A pairing waits this long for the user: to answer a comparison, or to type the passkey.
pub const NUMERIC_DEADLINE: Millis = SMP_TIMEOUT;

/// A pairing with no outcome this long past [`NUMERIC_DEADLINE`] lost the chip's, so it is
/// refused and counted failed.
pub const NUMERIC_BACKSTOP: Millis = Millis::secs(30);

/// A pairing with no outcome this long after its comparison was answered or timed out has failed,
/// and one that encrypted the link has lost its completion.
pub const PAIRING_OUTCOME: Millis = SMP_TIMEOUT;

/// A security request with no outcome this long after it has failed: past the chip's own report of
/// an unanswered one, which a link whose earlier pairing timed out never gets (HARDWARE.md).
pub const SECURITY_REQUEST_OUTCOME: Millis = Millis::secs(35);

/// No central start this soon after a phone connects or its parameters change.
pub const SETTLE: Millis = Millis::secs(3);

/// The most centrals linked at once.
pub const MAX_PHONES: usize = 2;

/// One of the places a central's link is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Slot(u8);

impl Slot {
    pub const ALL: [Self; MAX_PHONES] = [Self(0), Self(1)];

    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Every central's link, each in its slot from when it comes up until it goes. Which link is a
/// phone's, and which phone's, is answered here and nowhere else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Phones {
    /// The radio is on.
    on: bool,
    slots: [Option<PhoneLink>; MAX_PHONES],
}

/// What the outcome a link awaits is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Asked {
    /// The watch's security request.
    Request,
    /// Kept keys used again, the encryption to follow.
    Kept,
    /// The pairing that encrypted the link, its completion to follow.
    Completion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PhoneLink {
    pub link: ConnHandle,
    pub peer: PeerAddr,
    pub since: Instant,
    pub security: Security,
    /// When the link's parameters last changed, or when it connected.
    pub params_at: Instant,
    ask_pair: Option<Instant>,
    /// What outcome the link awaits, and when it has failed with none.
    asked_pair: Option<(Asked, Instant)>,
    params: Params,
    bond_lost: bool,
    pairing_failed: bool,
    told_bond_lost: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Security {
    Unsecured,
    /// `step` until `deadline`.
    Pairing { step: Step, deadline: Instant },
    Secure,
    /// A resync found the link and the chip could not say whether it is encrypted.
    Unknown,
}

/// How far a pairing on a link has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    /// The user asked, until the chip's timeout.
    Asking(Ask),
    /// The driver's passkey yet to come ([`Event::Passkey`]), until the chip's timeout.
    PasskeyWanted,
    /// Nothing asked, the outcome due by the deadline; with `refuse`, a comparison left
    /// unanswered, refused there.
    Awaiting { refuse: bool },
}

/// Six digits a pairing asks the user about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ask {
    /// Whether the central shows the same.
    Compare(SixDigits),
    /// To be typed on the central.
    Passkey(SixDigits),
}

/// Whether this device may ask the central for parameters: only once the link is encrypted, or its
/// pairing has failed, since an ask at connect or across a re-pair can end the link (HARDWARE.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Params {
    Held,
    Open,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Event {
    RadioOn,
    RadioOff,
    LinkUp(ConnHandle, PeerAddr),
    LinkDown(ConnHandle),
    Encryption(ConnHandle, bool),
    Pairing(ConnHandle, PairingStep),
    BondLost(ConnHandle),
    ParamsChanged(ConnHandle),
    /// A resync found the link, encrypted or not, or `None` when the chip could not say.
    Resynced(ConnHandle, Option<bool>),
    /// The chip refused the link's security request for good: no outcome will follow.
    SecurityRefused(ConnHandle),
    /// The user's answer to the comparison of these digits.
    Answer(SixDigits, bool),
    /// The driver's passkey for the link's pairing that wants one.
    Passkey(ConnHandle, SixDigits),
    /// The driver will not let the link's pairing bond.
    Refuse(ConnHandle),
    Tick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    RequestSecurity(ConnHandle),
    ConfirmNumeric(ConnHandle, bool),
    Passkey(ConnHandle, SixDigits),
    AllowRebond(ConnHandle),
    /// Tell the user the phone lost its bond: once a link, whichever of the chip's bond-lost
    /// event and the failed pairing came first.
    TellBondLost(ConnHandle),
    /// Tell the user the phone holds a key this device has lost: the phone must forget it.
    TellOldKey(ConnHandle),
    /// The phone paired anew, or may have: not only used keys it kept.
    Paired(ConnHandle),
    /// The phone used keys it kept.
    KeptKeys(ConnHandle),
}

/// At most two actions from one step of each link.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Actions([[Option<Action>; 2]; MAX_PHONES]);

impl Actions {
    fn push(&mut self, a: Action) {
        if let Some(slot) = self.0.as_flattened_mut().iter_mut().find(|s| s.is_none()) {
            *slot = Some(a);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = Action> + '_ {
        self.0.as_flattened().iter().flatten().copied()
    }
}

impl Phones {
    pub const OFF: Self = Self { on: false, slots: [None; MAX_PHONES] };

    /// A link that comes up takes the first free slot, and none when both are held. An answer
    /// names its digits, not its link, and goes to the first link asking them.
    #[must_use]
    pub fn step(mut self, now: Instant, event: Event) -> (Self, Actions) {
        let mut out = Actions::default();
        match event {
            Event::RadioOff => return (Self::OFF, out),
            Event::RadioOn => self.on = true,
            Event::LinkDown(link) => self.slots.iter_mut().filter(|s| s.is_some_and(|l| l.link == link)).for_each(|s| *s = None),
            _ => {}
        }
        let to_one = matches!(event, Event::Answer(..));
        let mut taken = false;
        for l in self.slots.iter_mut().flatten() {
            // Lapsed first, so that a link takes the event only by what the event does to it.
            l.lapse(now);
            if taken && to_one {
                continue;
            }
            let was = (*l, out);
            l.on(now, event, &mut out);
            taken = (*l, out) != was;
        }
        if let Event::LinkUp(link, peer) = event {
            if self.on && self.slot(link).is_none() {
                if let Some(free) = self.slots.iter_mut().find(|s| s.is_none()) {
                    *free = Some(PhoneLink::new(link, peer, now));
                }
            }
        }
        (self, out)
    }

    /// When a link's machine next acts by time alone.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.links().filter_map(PhoneLink::deadline).min()
    }

    /// The slot `link` is held in.
    #[must_use]
    pub fn slot(&self, link: ConnHandle) -> Option<Slot> {
        Slot::ALL.into_iter().find(|&s| self.at(s).is_some_and(|l| l.link == link))
    }

    #[must_use]
    pub fn at(&self, slot: Slot) -> Option<&PhoneLink> {
        self.slots[slot.index()].as_ref()
    }

    #[must_use]
    pub fn held(&self, link: ConnHandle) -> Option<&PhoneLink> {
        self.links().find(|l| l.link == link)
    }

    /// The links held, in slot order.
    pub fn links(&self) -> impl Iterator<Item = &PhoneLink> {
        self.slots.iter().flatten()
    }

    /// The links held, each with its slot.
    pub fn slots(&self) -> impl Iterator<Item = (Slot, &PhoneLink)> {
        Slot::ALL.into_iter().filter_map(|s| Some(s).zip(self.at(s)))
    }

    /// `link` in place of the one `slot` holds.
    #[must_use]
    pub fn resumed(mut self, slot: Slot, link: PhoneLink) -> Self {
        self.slots[slot.index()] = Some(link);
        self
    }

    /// The links of slots `a` and `b` exchanged.
    #[must_use]
    pub(crate) fn swapped(mut self, a: Slot, b: Slot) -> Self {
        self.slots.swap(a.index(), b.index());
        self
    }

    #[must_use]
    pub fn any(&self) -> bool {
        self.links().next().is_some()
    }

    /// The link held longest, which the console and a command that names no link are for.
    #[must_use]
    pub fn first(&self) -> Option<&PhoneLink> {
        self.links().min_by_key(|l| l.since)
    }

    /// The link the chip's bond-lost event, which names none, is taken to be about: the latest
    /// whose security request is out, else the newest unless a `strap` is linked, which draws the
    /// event too (HARDWARE.md).
    #[must_use]
    pub fn bond_lost(&self, strap: bool) -> Option<ConnHandle> {
        self.links().filter(|l| !strap || l.requested().is_some()).max_by_key(|l| (l.requested().map(|(_, at)| at), l.since)).map(|l| l.link)
    }

    /// What a pairing asks the user, if any does: the first link's that asks.
    #[must_use]
    pub fn ask(&self) -> Option<Ask> {
        self.links().find_map(PhoneLink::ask)
    }

    /// The link whose pairing waits for the driver's passkey, if one does.
    #[must_use]
    pub fn wants_passkey(&self) -> Option<&PhoneLink> {
        self.links().find(|l| matches!(l.security, Security::Pairing { step: Step::PasskeyWanted, .. }))
    }
}

/// The bytes [`PhoneLink::encode`] writes.
pub const PHONE_LINK_BYTES: usize = 32;
/// Where in them `since` is, on the watch's clock.
pub const PHONE_SINCE: core::ops::Range<usize> = 4..12;
/// Where in them a pairing's digits are, 0 outside a pairing.
const PHONE_DIGITS: core::ops::Range<usize> = 12..16;
/// Where in them the time the link is asked to pair is, 0 in a pairing.
const PHONE_ASK_PAIR: core::ops::Range<usize> = 20..24;

impl PhoneLink {
    pub(crate) fn deadline(&self) -> Option<Instant> {
        let numeric = match self.security {
            Security::Pairing { deadline, .. } => Some(deadline),
            _ => None,
        };
        [self.ask_pair, self.asked_pair.map(|(_, at)| at), numeric].into_iter().flatten().min()
    }

    /// Whether this device may ask the link for new parameters now.
    #[must_use]
    pub fn may_ask_params(&self) -> bool {
        self.params == Params::Open
    }

    /// No central start before this.
    #[must_use]
    pub fn settled_at(&self) -> Instant {
        self.params_at + SETTLE
    }

    /// Whether a pairing is under way on the link: until it completes, after encrypting it.
    #[must_use]
    pub fn is_pairing(&self) -> bool {
        matches!(self.security, Security::Pairing { .. }) || self.completing().is_some()
    }

    /// What the link's pairing asks the user, if anything.
    #[must_use]
    pub fn ask(&self) -> Option<Ask> {
        match self.security {
            Security::Pairing { step: Step::Asking(ask), .. } => Some(ask),
            _ => None,
        }
    }

    /// The link as the core holds it, its times but `since` as milliseconds after it; the peer
    /// left out.
    #[must_use]
    pub fn encode(&self) -> [u8; PHONE_LINK_BYTES] {
        let (kind, value, deadline, refuse) = match self.security {
            Security::Unsecured => (0, 0, None, false),
            Security::Secure => (2, 0, None, false),
            Security::Unknown => (3, 0, None, false),
            Security::Pairing { step, deadline } => {
                let (kind, value, refuse) = match step {
                    Step::Asking(Ask::Compare(value)) => (1, value.get(), false),
                    Step::Asking(Ask::Passkey(key)) => (4, key.get(), false),
                    Step::PasskeyWanted => (5, 0, false),
                    Step::Awaiting { refuse } => (6, 0, refuse),
                };
                (kind, value, Some(deadline), refuse)
            }
        };
        let asked = |a| self.asked_pair.is_some_and(|(asked, _)| asked == a);
        let flags = [refuse, self.params == Params::Open, self.bond_lost, self.pairing_failed, self.told_bond_lost, asked(Asked::Kept), asked(Asked::Completion)];
        let mut out = [0; PHONE_LINK_BYTES];
        let (head, times) = out.split_at_mut(16);
        let [lo, hi] = self.link.raw().to_le_bytes();
        let flags = flags.into_iter().rev().fold(0, |bits, f| bits * 2 + u8::from(f));
        head[..4].copy_from_slice(&[kind, flags, lo, hi]);
        head[PHONE_SINCE].copy_from_slice(&self.since.0.to_le_bytes());
        head[PHONE_DIGITS].copy_from_slice(&value.to_le_bytes());
        // Each time after `since` as one past its milliseconds, so that 0 is none.
        for (out, t) in times.as_chunks_mut::<4>().0.iter_mut().zip([Some(self.params_at), self.ask_pair, self.asked_pair.map(|(_, at)| at), deadline]) {
            let after = t.map_or(0, |t| u32::try_from(t.0.saturating_sub(self.since.0)).map_or(u32::MAX, |ms| ms.saturating_add(1)));
            *out = after.to_le_bytes();
        }
        out
    }

    /// Where [`Self::encode`] always writes 0 for this link, which [`Self::decode`] does not read.
    pub(crate) fn spare(&self) -> core::ops::Range<usize> {
        if matches!(self.security, Security::Pairing { .. }) { PHONE_ASK_PAIR } else { PHONE_DIGITS }
    }

    /// The link [`Self::encode`] wrote, with `peer`; `None` if `bytes` are not one.
    #[must_use]
    pub fn decode(bytes: &[u8; PHONE_LINK_BYTES], peer: PeerAddr) -> Option<Self> {
        let since = Instant(u64::from_le_bytes(*bytes[4..].first_chunk()?));
        // The link's other times are `u32` offsets from it.
        since.0.checked_add(u64::from(u32::MAX))?;
        let word = |i: usize| bytes[i..].first_chunk().map_or(0, |b| u32::from_le_bytes(*b));
        let at = |i: usize| word(16 + 4 * i).checked_sub(1).map(|ms| Instant(since.0 + u64::from(ms)));
        let flag = |i: u8| bytes[1] & (1 << i) != 0;
        let digits = SixDigits::from_low_digits(word(12));
        let pairing = |step| Some(Security::Pairing { step, deadline: at(3)? });
        let security = match bytes[0] {
            0 => Security::Unsecured,
            1 => pairing(Step::Asking(Ask::Compare(digits)))?,
            2 => Security::Secure,
            3 => Security::Unknown,
            4 => pairing(Step::Asking(Ask::Passkey(digits)))?,
            5 => pairing(Step::PasskeyWanted)?,
            6 => pairing(Step::Awaiting { refuse: flag(0) })?,
            _ => return None,
        };
        let asked = match (flag(5), flag(6)) {
            (_, true) => Asked::Completion,
            (true, false) => Asked::Kept,
            (false, false) => Asked::Request,
        };
        Some(PhoneLink {
            link: crate::conn_handle(u16::from_le_bytes([bytes[2], bytes[3]]))?,
            peer,
            since,
            security,
            params_at: at(0)?,
            ask_pair: at(1).filter(|_| !matches!(security, Security::Pairing { .. })),
            asked_pair: at(2).map(|at| (asked, at)),
            params: if flag(1) { Params::Open } else { Params::Held },
            bond_lost: flag(2),
            pairing_failed: flag(3),
            told_bond_lost: flag(4),
        })
    }

    /// Held, and asked to pair if it stays unencrypted.
    fn new(link: ConnHandle, peer: PeerAddr, now: Instant) -> Self {
        PhoneLink {
            link,
            peer,
            since: now,
            security: Security::Unsecured,
            params_at: now,
            ask_pair: Some(now + ASK_TO_PAIR_AFTER),
            asked_pair: None,
            params: Params::Held,
            bond_lost: false,
            pairing_failed: false,
            told_bond_lost: false,
        }
    }

    /// The watch's security request, while its outcome is awaited.
    fn requested(&self) -> Option<(Asked, Instant)> {
        self.asked_pair.filter(|&(asked, _)| asked == Asked::Request)
    }

    /// Whether the chip keeps a bond for the phone: a link is encrypted before its pairing completes.
    #[must_use]
    pub fn bonded(&self) -> bool {
        self.security == Security::Secure && self.completing().is_none()
    }

    fn completing(&self) -> Option<(Asked, Instant)> {
        self.asked_pair.filter(|&(asked, _)| asked == Asked::Completion)
    }

    /// Held again as new after lost events, as the same link since a handle is not reused within
    /// a boot (HARDWARE.md), so a request still out may yet be answered.
    fn remade(&self, now: Instant) -> Self {
        PhoneLink {
            asked_pair: self.requested(),
            bond_lost: self.bond_lost,
            told_bond_lost: self.told_bond_lost,
            ..PhoneLink::new(self.link, self.peer, now)
        }
    }

    fn on(&mut self, now: Instant, event: Event, out: &mut Actions) {
        let link = self.link;
        self.lapse(now);
        match event {
            Event::Encryption(id, on) if id == link => {
                if on {
                    self.secure(now);
                } else {
                    match self.security {
                        Security::Unknown => {
                            self.ask_pair = Some(now + ASK_TO_PAIR_AFTER);
                            self.params = Params::Held;
                        }
                        // No outcome of the pairing, which its deadlines still end.
                        Security::Pairing { .. } => return,
                        Security::Unsecured | Security::Secure => {}
                    }
                    self.security = Security::Unsecured;
                }
            }
            // Lost events may have hidden an encryption or a re-pair.
            Event::Resynced(id, encrypted) if id == link => match encrypted {
                Some(true) => self.secure(now),
                Some(false) => match self.security {
                    // A link is never unencrypted once encrypted, so one found so is new.
                    Security::Secure => *self = PhoneLink::new(link, self.peer, now),
                    Security::Unknown => *self = self.remade(now),
                    Security::Unsecured if self.ask_pair.is_none() => *self = self.remade(now),
                    _ => {}
                },
                None if matches!(self.security, Security::Pairing { .. }) => {}
                None => {
                    self.security = Security::Unknown;
                    self.ask_pair = None;
                    self.asked_pair = self.requested().or(self.completing());
                    self.params = Params::Held;
                }
            },
            Event::Pairing(id, step) if id == link => match step {
                PairingStep::Numeric(value) => self.pairing(now, Step::Asking(Ask::Compare(value))),
                PairingStep::PasskeyWanted => self.pairing(now, Step::PasskeyWanted),
                PairingStep::Complete => self.completed(now, out),
                PairingStep::Failed(_) | PairingStep::TimedOut => self.fail_pairing(out),
                PairingStep::LocalKeyMissing => {
                    out.push(Action::TellOldKey(link));
                    self.fail_pairing(out);
                }
                // The phone lost its bond, though the chip has no bond-lost event to answer.
                PairingStep::PeerKeyMissing => {
                    self.bond_lost = true;
                    self.fail_pairing(out);
                }
            },
            Event::BondLost(id) if id == link => {
                self.bond_lost = true;
                out.push(Action::AllowRebond(link));
                self.tell_bond_lost(out);
            }
            Event::ParamsChanged(id) if id == link => self.params_at = now,
            Event::SecurityRefused(id) if id == link && self.requested().is_some() && self.security == Security::Unsecured => {
                self.fail_pairing(out);
            }
            Event::Answer(value, yes) => {
                if let Security::Pairing { step: Step::Asking(Ask::Compare(asked)), .. } = self.security {
                    if asked == value {
                        self.answered(now, yes, out);
                    }
                }
            }
            Event::Passkey(id, key) if id == link => {
                if let Security::Pairing { step: ref mut step @ Step::PasskeyWanted, .. } = self.security {
                    *step = Step::Asking(Ask::Passkey(key));
                    out.push(Action::Passkey(link, key));
                }
            }
            Event::Refuse(id) if id == link => self.refuse(now, out),
            Event::Tick => {
                if let Security::Pairing { step: Step::Awaiting { refuse }, deadline } = self.security {
                    if now >= deadline {
                        if refuse {
                            out.push(Action::ConfirmNumeric(link, false));
                        }
                        self.fail_pairing(out);
                    }
                }
                if let Some((asked, _)) = self.asked_pair.filter(|&(_, at)| now >= at) {
                    self.asked_pair = None;
                    if self.security == Security::Unsecured {
                        self.fail_pairing(out);
                    } else if asked == Asked::Completion {
                        out.push(Action::Paired(link));
                    }
                }
                if self.ask_pair.is_some_and(|at| now >= at) {
                    self.ask_pair = None;
                    self.asked_pair = Some((Asked::Request, now + SECURITY_REQUEST_OUTCOME));
                    out.push(Action::RequestSecurity(link));
                }
            }
            _ => {}
        }
    }

    /// The chip's timeout ends what a pairing asks. Unanswered, a comparison is refused only once
    /// the chip's own outcome is overdue, which a refusal now would race.
    fn lapse(&mut self, now: Instant) {
        if let Security::Pairing { step: step @ (Step::Asking(_) | Step::PasskeyWanted), deadline } = self.security {
            if now >= deadline {
                let refuse = matches!(step, Step::Asking(Ask::Compare(_)));
                self.security = Security::Pairing { step: Step::Awaiting { refuse }, deadline: deadline + NUMERIC_BACKSTOP };
            }
        }
    }

    fn refuse(&mut self, now: Instant, out: &mut Actions) {
        match self.security {
            Security::Pairing { step: Step::Asking(Ask::Compare(_)), .. } => self.answered(now, false, out),
            // No passkey: the chip's timeout ends it.
            Security::Pairing { step: Step::Asking(Ask::Passkey(_)) | Step::PasskeyWanted, deadline } => {
                self.security = Security::Pairing { step: Step::Awaiting { refuse: false }, deadline: deadline + NUMERIC_BACKSTOP };
            }
            _ => {}
        }
    }

    fn answered(&mut self, now: Instant, yes: bool, out: &mut Actions) {
        self.security = Security::Pairing { step: Step::Awaiting { refuse: false }, deadline: now + PAIRING_OUTCOME };
        out.push(Action::ConfirmNumeric(self.link, yes));
    }

    fn pairing(&mut self, now: Instant, step: Step) {
        self.security = Security::Pairing { step, deadline: now + NUMERIC_DEADLINE };
        self.ask_pair = None;
        self.asked_pair = None;
    }

    /// Kept keys used again on a link neither encrypted nor pairing, else a new pairing
    /// (HARDWARE.md, `GAP_PAIRING_COMPLETE`).
    fn completed(&mut self, now: Instant, out: &mut Actions) {
        self.ask_pair = None;
        self.asked_pair = None;
        match self.security {
            Security::Unsecured => {
                self.asked_pair = Some((Asked::Kept, now + SECURITY_REQUEST_OUTCOME));
                out.push(Action::KeptKeys(self.link));
            }
            Security::Pairing { .. } | Security::Secure | Security::Unknown => out.push(Action::Paired(self.link)),
        }
    }

    fn secure(&mut self, now: Instant) {
        self.asked_pair = match self.security {
            Security::Pairing { .. } => Some((Asked::Completion, now + PAIRING_OUTCOME)),
            _ => self.completing(),
        };
        self.security = Security::Secure;
        self.ask_pair = None;
        self.params = Params::Open;
    }

    fn fail_pairing(&mut self, out: &mut Actions) {
        self.security = Security::Unsecured;
        self.ask_pair = None;
        self.asked_pair = None;
        self.params = Params::Open;
        self.pairing_failed = true;
        self.tell_bond_lost(out);
    }

    fn tell_bond_lost(&mut self, out: &mut Actions) {
        if self.bond_lost && self.pairing_failed && !self.told_bond_lost {
            self.told_bond_lost = true;
            out.push(Action::TellBondLost(self.link));
        }
    }
}
