//! The devices around the watch, as the fake chip meets them on air.

use wrist_ble::{AddrKind, BdAddr, BluetoothUuid, Duration, Interval, LinkParams, Micros, Millis, ParamRange, PeerAddr};

/// What a phone's Bluetooth stack does as this device's central.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Os {
    /// macOS: a bonded Mac encrypts soon after connecting.
    Mac,
    /// Android 14 joining from nRF Connect: connects at 45 ms, unbonded runs 7.5 ms for a third
    /// of a second and goes back, and encrypts as `BlueZ` does.
    Android,
    /// Android 17: connects at 18.75 ms and moves itself to 48.75 ms, bonded or not; never 7.5 ms,
    /// and no data length change (`fixtures/traces/android17-*.log`).
    Android17,
    /// `BlueZ`: reads the features before encrypting (`fixtures/bluez-reconnects.txt`).
    Linux,
}

/// Whose keys survive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Keys {
    Bonded,
    /// The phone has none, and pairs: a bond the chip keeps with it is replaced with no bond-lost
    /// event, as one paired again from the phone's settings is (HARDWARE.md).
    None,
    /// The phone forgot the watch, the chip kept its keys: asked to pair, it tries and fails.
    PhoneLost,
    /// The chip forgot the phone: its encryption fails with PIN or Key Missing and the link
    /// stays up unencrypted.
    ChipLost,
}

/// A phone's answer to this device's parameter request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Answers {
    /// Within its own range.
    Grants,
    Refuses,
    /// Never: the chip gives up waiting.
    Ignores,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Phone {
    pub os: Os,
    pub addr: PeerAddr,
    pub keys: Keys,
    /// A phone holding keys encrypts without the watch asking for security.
    pub encrypts_unasked: bool,
    /// The person at the phone confirms a numeric comparison this long after it shows.
    pub confirms_after: Option<Millis>,
    /// How the phone answers this device's parameter request.
    pub asks: Answers,
    /// Subscribes to the console once encrypted, unless its bond holds the subscription already.
    pub console: bool,
    /// Connects from a new resolvable private address each time, `addr` its identity.
    pub private: bool,
    /// The identity key its private addresses are made with, given to the chip as it pairs.
    pub irk: u8,
}

impl Phone {
    #[must_use]
    pub fn new(os: Os, n: u8) -> Self {
        Self {
            os,
            addr: PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([n, 0x10, 0x20, 0x30, 0x40, 0xC0]) },
            keys: Keys::Bonded,
            encrypts_unasked: true,
            confirms_after: Some(Millis::secs(4)),
            asks: Answers::Grants,
            console: true,
            private: false,
            irk: 0,
        }
    }

    /// When the bonded phone starts and finishes encrypting, after connecting.
    pub(crate) fn encryption(self) -> ((u32, u32), (u32, u32)) {
        match self.os {
            Os::Mac => ((30, 60), (160, 270)),
            Os::Android | Os::Linux => ((45, 65), (197, 559)),
            Os::Android17 => ((40, 60), (165, 180)),
        }
    }

    /// The link the phone connects with, as the captures of its OS show it most often
    /// (`fixtures/traces`).
    pub(crate) fn connects(self) -> LinkParams {
        let (units, timeout) = match self.os {
            Os::Mac => (24, 72),
            Os::Android => (36, 500),
            Os::Android17 => (15, 500),
            Os::Linux => (24, 500),
        };
        LinkParams { interval: Duration::from_u16(units), latency: 0, timeout: Duration::from_u16(timeout) }
    }

    /// When the phone changes the link's data length after connecting, as at its connect interval
    /// in `fixtures` whatever the interval, and the payload it then sends.
    pub(crate) fn data_length(self) -> Option<((u32, u32), (u16, Micros))> {
        match self.os {
            Os::Mac => Some(((633, 1_038), (251, Micros(2120)))),
            Os::Android => Some(((194, 273), (123, Micros(1096)))),
            Os::Android17 => None,
            Os::Linux => Some(((63, 182), (251, Micros(2120)))),
        }
    }

    /// The interval granted for a request: the longest multiple of 15 ms in range, as `BlueZ` and
    /// Android chose.
    #[must_use]
    pub fn grant(self, min: Interval, max: Interval) -> Interval {
        let (lo, hi) = (min.as_u16(), max.as_u16());
        let best = hi / 12 * 12;
        Interval::from_u16(if best >= lo { best } else { hi })
    }
}

/// A heart-rate strap, or any sensor serving one characteristic to notify.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Sensor {
    pub addr: PeerAddr,
    pub adv_every: Millis,
    pub service: BluetoothUuid,
    pub characteristic: BluetoothUuid,
    /// The service appears this long after the sensor starts.
    pub service_after: Millis,
    pub reading_every: Millis,
    /// Of the readings due, the share delivered.
    pub delivers_percent: u8,
    /// Asks the central for these parameters this long after connecting.
    pub asks: Option<(Millis, ParamRange)>,
    /// Connections that fail as they are set up (0x3E), per thousand.
    pub not_established_permille: u16,
    /// Refuses the central's updates, which then complete with an error.
    pub refuses_updates: bool,
    /// Hangs up (0x13) this long after each link forms.
    pub hangs_up_after: Option<Millis>,
    pub value: u8,
}

impl Sensor {
    #[must_use]
    pub fn strap(n: u8) -> Self {
        Self {
            addr: PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([n, 0x51, 0x52, 0x53, 0x54, 0x55]) },
            adv_every: Millis(250),
            service: BluetoothUuid::from_u16(0x180D),
            characteristic: BluetoothUuid::from_u16(0x2A37),
            service_after: Millis(0),
            reading_every: Millis::secs(1),
            delivers_percent: 100,
            asks: None,
            not_established_permille: 0,
            refuses_updates: false,
            hangs_up_after: None,
            value: 72,
        }
    }
}
