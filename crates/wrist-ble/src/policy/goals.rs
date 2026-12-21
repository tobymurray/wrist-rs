use crate::{Millis, PeerAddr, Slots};

use crate::policy::profile::Profile;

/// The most peripherals wanted at once.
pub const MAX_PERIPHERALS: usize = 3;

/// What the user and the rest of the device want of Bluetooth, never chip state.
#[derive(Clone, Copy, Debug)]
pub struct Goals {
    pub radio_on: bool,
    pub phone: PhoneGoal,
    pub peripherals: [Option<Want>; MAX_PERIPHERALS],
    pub scan: Option<ScanGoal>,
    pub power: Power,
    pub workout: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Power {
    Cable,
    Battery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PhoneGoal {
    /// A phone's connection is wanted: the core advertises for it, to whoever
    /// [`crate::policy::pairing::Pairing`] admits.
    pub discoverable: bool,
    /// A second phone's is wanted beside the first's link.
    pub beside: bool,
    /// The power source whose timing the link is asked for: the cable's during a transfer.
    pub link: Power,
}

/// One peripheral the user chose.
#[derive(Clone, Copy, Debug)]
pub struct Want {
    pub profile: &'static Profile,
    pub peer: PeerAddr,
    /// Lower is kept first when not all fit.
    pub priority: u8,
}

/// A scan, run once for `duration`: every `interval`, listening for `window`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScanGoal {
    pub duration: Millis,
    pub interval: Slots,
    pub window: Slots,
}

impl Goals {
    pub const OFF: Self = Self {
        radio_on: false,
        phone: PhoneGoal { discoverable: true, beside: false, link: Power::Battery },
        peripherals: [None; MAX_PERIPHERALS],
        scan: None,
        power: Power::Battery,
        workout: false,
    };
}
