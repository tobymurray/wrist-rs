//! The Bluetooth subsystem's decisions, pure and sans-IO: goals, the machines for the chip, the
//! phone and each peripheral, the planner's interface, and the status every display renders.

pub mod chip;
pub mod engine;
pub mod goals;
pub mod invariants;
pub mod peripheral;
pub mod phone;
pub mod plan;
pub mod profile;
pub mod status;
pub mod tally;
pub mod transition;

use crate::{Activities, ConnHandle, ConnParams, Instant, PeerAddr, MAX_LINKS};

use crate::policy::chip::ChipMachine;
use crate::policy::goals::{Want, MAX_PERIPHERALS};
use crate::policy::peripheral::Peripheral;
use crate::policy::phone::Phone;
use crate::policy::plan::{PlanHealth, Verdict};

/// Everything the core knows, which [`status::status`] describes.
#[derive(Clone, Copy, Debug)]
pub struct State {
    pub chip: ChipMachine,
    pub phone: Phone,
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
    /// The peripheral an initiation in flight is for, by its slot in [`State::peers`] and its
    /// address, so a slot given to another peripheral meanwhile does not take it over.
    pub initiating: Option<(usize, PeerAddr)>,
    /// No central link starts while the phone's link settles (I6): within [`phone::SETTLE`] of
    /// its connecting or its last new parameters, or while an update of it is under way.
    pub settling: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CentralLink {
    pub link: ConnHandle,
    pub peer: PeerAddr,
    pub slot: u8,
    /// What the link was last asked for: at its connection, or by its last update.
    pub params: ConnParams,
    /// The peer refused an update: the link is kept as it is until it goes.
    pub held: bool,
}

impl Centrals {
    pub const NONE: Self = Self { links: [None; MAX_LINKS], initiating: None, settling: false };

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

impl State {
    pub const OFF: Self = Self {
        chip: ChipMachine::OFF,
        phone: Phone::Off,
        phone_verdict: Verdict::NotWanted,
        radio: Activities::IDLE,
        silent_since: Instant(0),
        peers: [None; MAX_PERIPHERALS],
        plan: PlanHealth::Ok,
        drift_since: None,
        centrals: Centrals::NONE,
    };
}
