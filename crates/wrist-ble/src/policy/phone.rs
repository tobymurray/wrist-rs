//! The phone's link, with this device as the peripheral.

use crate::{ConnHandle, ConnParams, Instant, Millis, PairingStep, PeerAddr};

/// A link left unencrypted this long is asked to pair: well past a bonded central's own
/// encryption start (HARDWARE.md).
pub const ASK_TO_PAIR_AFTER: Millis = Millis::secs(5);


/// A numeric comparison waits this long for the user: the Security Manager's own timeout (Core 6.0
/// Vol 3 Part H §3.4).
pub const NUMERIC_DEADLINE: Millis = Millis::secs(30);

/// A comparison still open this long past [`NUMERIC_DEADLINE`] lost the chip's outcome, so it is
/// refused and counted failed.
pub const NUMERIC_BACKSTOP: Millis = Millis::secs(30);

/// A pairing with no outcome this long after its comparison was answered or timed out has failed:
/// the Security Manager's own timeout (Core Vol 3 Part H §3.4).
pub const PAIRING_OUTCOME: Millis = Millis::secs(30);

/// A security request with no outcome this long after it has failed: past the chip's own report of
/// an unanswered one, which a link whose earlier pairing timed out never gets (HARDWARE.md).
pub const SECURITY_REQUEST_OUTCOME: Millis = Millis::secs(35);

/// No central start this soon after the phone connects or its parameters change.
pub const SETTLE: Millis = Millis::secs(3);

/// Whether an L2CAP connection parameter update request may carry `p` (Core 6.0 Vol 3 Part A
/// §4.20), its supervision timeout above the floor of Vol 6 Part B §4.5.2.
#[must_use]
pub fn askable(p: &ConnParams) -> bool {
    let (min, max, timeout) = (p.interval_min.as_u16(), p.interval_max.as_u16(), p.timeout.as_u16());
    (6..=3_200).contains(&min) && min <= max && max <= 3_200 && p.latency < 500 && (10..=3_200).contains(&timeout) && u32::from(timeout) * 4 > (1 + u32::from(p.latency)) * u32::from(max)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Phone {
    /// The radio is off.
    #[default]
    Off,
    /// No phone link.
    Discoverable,
    Up(PhoneLink),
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
    /// When a security request, or a pairing the central began, with no outcome yet has failed.
    asked_pair: Option<Instant>,
    params: Params,
    bond_lost: bool,
    pairing_failed: bool,
    told_bond_lost: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Security {
    Unsecured,
    /// Until `deadline` the comparison waits for an answer, and the chip's timeout ends it there;
    /// once answered, the outcome.
    Pairing { value: u32, deadline: Instant, answered: bool },
    Secure,
    /// A resync found the link and the chip could not say whether it is encrypted.
    Unknown,
}

/// Whether this device may ask the phone for parameters: only once the link is encrypted, or its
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
    /// The user's answer to a numeric comparison.
    Answer(bool),
    Tick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    RequestSecurity(ConnHandle),
    ConfirmNumeric(ConnHandle, bool),
    AllowRebond(ConnHandle),
    /// Tell the user the phone lost its bond: once a link, whichever of the chip's bond-lost
    /// event and the failed pairing came first.
    TellBondLost(ConnHandle),
    /// Tell the user the phone holds a key this device has lost: the phone must forget it.
    TellOldKey(ConnHandle),
}

/// At most two actions from one step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Actions([Option<Action>; 2]);

impl Actions {
    fn push(&mut self, a: Action) {
        if let Some(slot) = self.0.iter_mut().find(|s| s.is_none()) {
            *slot = Some(a);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = Action> + '_ {
        self.0.iter().flatten().copied()
    }
}

impl Phone {
    #[must_use]
    pub fn step(self, now: Instant, event: Event) -> (Self, Actions) {
        let mut out = Actions::default();
        let next = match (self, event) {
            (_, Event::RadioOff) => Phone::Off,
            (Phone::Off, Event::RadioOn) => Phone::Discoverable,
            (Phone::Discoverable, Event::LinkUp(link, peer)) => Phone::Up(PhoneLink::new(link, peer, now)),
            (Phone::Up(l), Event::LinkDown(id)) if l.link == id => Phone::Discoverable,
            (Phone::Up(mut l), e) => {
                l.on(now, e, &mut out);
                Phone::Up(l)
            }
            (p, _) => p,
        };
        (next, out)
    }

    /// When the machine next acts by time alone.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        let Phone::Up(l) = self else { return None };
        let numeric = match l.security {
            Security::Pairing { deadline, answered: false, .. } => Some(deadline + NUMERIC_BACKSTOP),
            Security::Pairing { deadline, answered: true, .. } => Some(deadline),
            _ => None,
        };
        [l.ask_pair, l.asked_pair, numeric].into_iter().flatten().min()
    }

    /// Whether this device may ask the phone for new parameters now.
    #[must_use]
    pub fn may_ask_params(&self, _now: Instant) -> bool {
        matches!(self, Phone::Up(l) if l.params == Params::Open)
    }

    /// No central start before this.
    #[must_use]
    pub fn settled_at(&self) -> Option<Instant> {
        match self {
            Phone::Up(l) => Some(l.params_at + SETTLE),
            _ => None,
        }
    }

    #[must_use]
    pub fn link(&self) -> Option<ConnHandle> {
        match self {
            Phone::Up(l) => Some(l.link),
            _ => None,
        }
    }
}

impl PhoneLink {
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

    /// Held again as new after lost events, as the same link since a handle is not reused within
    /// a boot (HARDWARE.md).
    fn remade(&self, now: Instant) -> Self {
        PhoneLink {
            bond_lost: self.bond_lost,
            told_bond_lost: self.told_bond_lost,
            ..PhoneLink::new(self.link, self.peer, now)
        }
    }

    fn on(&mut self, now: Instant, event: Event, out: &mut Actions) {
        let link = self.link;
        match event {
            Event::Encryption(id, on) if id == link => {
                if on {
                    self.secure();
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
            // Lost events may have hidden an encryption, a re-pair or a new link on this handle.
            Event::Resynced(id, encrypted) if id == link => match encrypted {
                Some(true) => self.secure(),
                Some(false) => match self.security {
                    // A link is never unencrypted once encrypted, so one found so is new.
                    Security::Secure => *self = PhoneLink::new(link, self.peer, now),
                    // Lost events may hide the outcome or a new link, so it starts again as new.
                    Security::Unknown => *self = self.remade(now),
                    Security::Unsecured if self.ask_pair.is_none() => *self = self.remade(now),
                    _ => {}
                },
                None if matches!(self.security, Security::Pairing { .. }) => {}
                None => {
                    self.security = Security::Unknown;
                    self.ask_pair = None;
                    self.asked_pair = None;
                    self.params = Params::Held;
                }
            },
            Event::Pairing(id, step) if id == link => match step {
                PairingStep::Numeric(value) => {
                    self.security = Security::Pairing { value, deadline: now + NUMERIC_DEADLINE, answered: false };
                    self.ask_pair = None;
                    self.asked_pair = None;
                }
                PairingStep::Complete | PairingStep::PasskeyWanted => {
                    self.ask_pair = None;
                    if self.security == Security::Unsecured {
                        self.asked_pair = Some(now + SECURITY_REQUEST_OUTCOME);
                    }
                }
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
            Event::SecurityRefused(id) if id == link && self.asked_pair.is_some() && self.security == Security::Unsecured => self.fail_pairing(out),
            Event::Answer(yes) => {
                if let Security::Pairing { ref mut deadline, answered: ref mut a @ false, .. } = self.security {
                    *a = true;
                    *deadline = now + PAIRING_OUTCOME;
                    out.push(Action::ConfirmNumeric(link, yes));
                }
            }
            Event::Tick => {
                match self.security {
                    Security::Pairing { deadline, answered: false, .. } if now >= deadline + NUMERIC_BACKSTOP => {
                        out.push(Action::ConfirmNumeric(link, false));
                        self.fail_pairing(out);
                    }
                    Security::Pairing { deadline, answered: true, .. } if now >= deadline => self.fail_pairing(out),
                    _ => {}
                }
                if self.asked_pair.is_some_and(|at| now >= at) {
                    self.asked_pair = None;
                    if self.security == Security::Unsecured {
                        self.fail_pairing(out);
                    }
                }
                if self.ask_pair.is_some_and(|at| now >= at) {
                    self.ask_pair = None;
                    self.asked_pair = Some(now + SECURITY_REQUEST_OUTCOME);
                    out.push(Action::RequestSecurity(link));
                }
            }
            _ => {}
        }
    }

    fn secure(&mut self) {
        self.security = Security::Secure;
        self.ask_pair = None;
        self.asked_pair = None;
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
