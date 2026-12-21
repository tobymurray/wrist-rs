//! The Bluetooth subsystem's decisions, pure and sans-IO: goals, the machines for the chip, the
//! phone and each peripheral, the planner's interface, and the status every display renders.

pub mod chip;
pub mod engine;
pub mod goals;
pub mod invariants;
pub mod pairing;
pub mod peripheral;
pub mod phone;
pub mod plan;
pub mod profile;
pub mod status;
pub mod tally;
pub mod transition;

use crate::{Activities, ConnHandle, ConnParams, Instant, LinkParams, PeerAddr, MAX_LINKS};

use crate::policy::chip::ChipMachine;
use crate::policy::engine::REFUSALS;
use crate::policy::goals::{Want, MAX_PERIPHERALS};
use crate::policy::pairing::Pairing;
use crate::policy::peripheral::Peripheral;
use crate::policy::phone::Phones;
use crate::policy::plan::{PlanHealth, Verdict};

/// Everything the core knows, which [`status::status`] describes.
#[derive(Clone, Copy, Debug)]
pub struct State {
    pub chip: ChipMachine,
    pub phones: Phones,
    pub pairing: Pairing,
    pub phone_verdict: Verdict,
    /// What the radio runs, as its events last reported it.
    pub radio: Activities,
    /// When connectable advertising last stopped, or the chip became ready without it.
    pub silent_since: Instant,
    pub peers: [Option<Peer>; MAX_PERIPHERALS],
    pub plan: PlanHealth,
    /// Since when the radio has differed from the plan.
    pub drift_since: Option<Instant>,
    pub centrals: Centrals,
}

/// The links this device holds as the central, and the initiation in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Centrals {
    /// Every central link, wanted or not, with the slot its time base gave it.
    pub links: [Option<CentralLink>; MAX_LINKS],
    pub initiating: Option<Initiation>,
    /// A phone's link is settling, so no central link starts (I6).
    pub settling: bool,
    /// Each peripheral's connections spent for now (I2): none of its links starts.
    pub paced: [bool; MAX_PERIPHERALS],
}

/// An initiation in flight: the peripheral it is for, by its slot in [`State::peers`] and its
/// address so that a slot given to another meanwhile does not take it over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Initiation {
    pub slot: usize,
    pub peer: PeerAddr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CentralLink {
    pub link: ConnHandle,
    pub peer: PeerAddr,
    pub slot: u8,
    /// What the link was last asked for: at its connection, or by its last update.
    pub params: ConnParams,
    /// What the chip last reported the link runs, if it has.
    pub granted: Option<LinkParams>,
    pub asks: Asks,
}

/// How a link takes this device's asks for new parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asks {
    /// Asked as wanted, with the chip's refusals running since it last took one.
    Open { refused: u8 },
    /// Asked nothing more until the link goes.
    Closed,
}

impl Asks {
    pub const OPEN: Self = Self::Open { refused: 0 };

    /// The chip took one.
    #[must_use]
    pub fn taken(self) -> Self {
        if self == Self::Closed { self } else { Self::OPEN }
    }

    /// The chip refused one, not busy: closed at [`REFUSALS`] running.
    #[must_use]
    pub fn refused(self) -> Self {
        match self {
            Self::Open { refused } if refused + 1 < REFUSALS => Self::Open { refused: refused + 1 },
            _ => Self::Closed,
        }
    }
}

impl Centrals {
    pub const NONE: Self = Self { links: [None; MAX_LINKS], initiating: None, settling: false, paced: [false; MAX_PERIPHERALS] };

    #[must_use]
    pub fn link(&self, link: ConnHandle) -> Option<&CentralLink> {
        self.links.iter().flatten().find(|l| l.link == link)
    }

    #[must_use]
    pub fn in_slot(&self, slot: u8) -> Option<&CentralLink> {
        self.links.iter().flatten().find(|l| l.slot == slot)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Peer {
    pub want: Want,
    pub machine: Peripheral,
}

/// The peer at the other end of a link the core holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    Phone(PeerAddr),
    Strap(PeerAddr),
}

impl State {
    #[must_use]
    pub fn holder(&self, link: ConnHandle) -> Option<Holder> {
        match self.phones.held(link) {
            Some(l) => Some(Holder::Phone(l.peer)),
            None => self.centrals.link(link).map(|c| Holder::Strap(c.peer)),
        }
    }

    pub const OFF: Self = Self {
        chip: ChipMachine::OFF,
        phones: Phones::OFF,
        pairing: Pairing::UNREAD,
        phone_verdict: Verdict::NotWanted,
        radio: Activities::IDLE,
        silent_since: Instant(0),
        peers: [None; MAX_PERIPHERALS],
        plan: PlanHealth::Ok,
        drift_since: None,
        centrals: Centrals::NONE,
    };
}

/// Little-endian values written one after another, each as many bytes as asked; what does not
/// fit is dropped.
pub(crate) struct Le<'a> {
    pub out: &'a mut [u8],
    pub len: usize,
}

impl Le<'_> {
    #[inline(never)]
    #[allow(clippy::cast_possible_truncation)]
    pub fn put(&mut self, value: u64, bytes: usize) {
        for i in 0..bytes {
            if let Some(b) = self.out.get_mut(self.len) {
                *b = (value >> (8 * i)) as u8;
            }
            self.len += 1;
        }
    }
}
