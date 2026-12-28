//! The watch's GATT server: Device Information, the console in the Nordic UART Service's shape,
//! the battery, the current time, and the sync service.

use gatt_values::current_time::{self, CurrentTime, Invalid, LocalTimeInformation};
use gatt_values::battery;
use wrist_ble::bt_hci::uuid::BluetoothUuid128;
use wrist_ble::policy::phone::{PhoneLink, Security, MAX_PHONES};
use wrist_ble::policy::State;
use wrist_ble::{BluetoothUuid, Cccd, CharDecl, Check, ConnHandle, Instant, Permission, Props, RadioEvent, ServerAttr, ServiceDecl, Write, WriteAt, Writes};

use super::Transfer;
use crate::bonds::Listing;
use crate::commands::Command;
use crate::gatt::Handles;

/// The longest Device Information string kept.
const MAX_STRING: usize = 32;

pub const CONSOLE_VALUE_LEN: usize = wrist_ble::ATT_MAX_VALUE;
#[allow(clippy::cast_possible_truncation, reason = "under one MTU")]
const CONSOLE_MAX_LEN: u16 = CONSOLE_VALUE_LEN as u16;
/// The most of the console's output one notification carries.
pub const CONSOLE_NOTIFY_LEN: usize = crate::gatt::NOTIFY_MAX_VALUE;
const _: () = assert!(CONSOLE_NOTIFY_LEN <= CONSOLE_VALUE_LEN);

/// `6E40000x-B5A3-F393-E0A9-E50E24DCCA9E`, little-endian, with `x` = `last`.
const fn nus(last: u8) -> BluetoothUuid {
    let mut b = [0x9E, 0xCA, 0xDC, 0x24, 0x0E, 0xE5, 0xA9, 0xE0, 0x93, 0xF3, 0xA3, 0xB5, 0x00, 0x00, 0x40, 0x6E];
    b[12] = last;
    BluetoothUuid::Uuid128(BluetoothUuid128::from_le_bytes(b))
}

const fn string(uuid: u16, value: &'static [u8]) -> CharDecl {
    let len = if value.len() < MAX_STRING { value.len() } else { MAX_STRING };
    #[allow(clippy::cast_possible_truncation, reason = "at most MAX_STRING")]
    let max_len = len as u16;
    CharDecl { uuid: BluetoothUuid::from_u16(uuid), props: Props::READ, write: None, max_len, value }
}

/// Device Information (Bluetooth SIG assigned numbers): manufacturer, model, and `firmware`.
#[must_use]
pub const fn device_information(firmware: &'static [u8]) -> [CharDecl; 3] {
    [string(0x2A29, b"wrist-rs"), string(0x2A24, b"UNA Watch"), string(0x2A26, firmware)]
}

pub const DEVICE_INFORMATION: BluetoothUuid = BluetoothUuid::from_u16(0x180A);

/// The console: the central writes commands and image bytes to RX, and the watch notifies its
/// output on TX; RX's writes and their permission are measured in HARDWARE.md's Bluetooth module.
pub const CONSOLE: ServiceDecl = ServiceDecl {
    name: "console",
    uuid: nus(0x01),
    chars: &[
        CharDecl {
            uuid: nus(0x02),
            props: Props::NONE,
            write: Some(Write { writes: Writes::Both, permission: Permission::Authenticated, check: Check::After }),
            max_len: CONSOLE_MAX_LEN,
            value: &[],
        },
        CharDecl { uuid: nus(0x03), props: Props::NOTIFY, write: None, max_len: CONSOLE_MAX_LEN, value: &[] },
    ],
};

pub const BATTERY: ServiceDecl = ServiceDecl {
    name: "battery",
    uuid: BluetoothUuid::from_u16(battery::SERVICE),
    chars: &[CharDecl {
        uuid: BluetoothUuid::from_u16(battery::Level::UUID),
        props: Props::READ.with(Props::NOTIFY),
        write: None,
        max_len: 1,
        value: &[],
    }],
};

/// A peer sets the clock; neither value is readable, since one read back would be as old as its
/// last write.
pub const CURRENT_TIME: ServiceDecl = ServiceDecl {
    name: "current time",
    uuid: BluetoothUuid::from_u16(current_time::SERVICE),
    chars: &[time_char(CurrentTime::UUID, 10), time_char(LocalTimeInformation::UUID, 2)],
};

const fn time_char(uuid: u16, max_len: u16) -> CharDecl {
    CharDecl {
        uuid: BluetoothUuid::from_u16(uuid),
        props: Props::NONE,
        write: Some(Write { writes: Writes::WithResponse, permission: Permission::Authenticated, check: Check::Before }),
        max_len,
        value: &[],
    }
}

/// The service a phone finds the watch by and syncs over.
pub const SYNC: ServiceDecl = ServiceDecl {
    name: "sync",
    uuid: BluetoothUuid::from_u128(wrist_sync_proto::SERVICE),
    chars: &[
        CharDecl {
            uuid: BluetoothUuid::from_u128(wrist_sync_proto::CONTROL),
            props: Props::NONE,
            write: Some(Write { writes: Writes::Both, permission: Permission::Authenticated, check: Check::After }),
            max_len: CONSOLE_MAX_LEN,
            value: &[],
        },
        CharDecl { uuid: BluetoothUuid::from_u128(wrist_sync_proto::EVENTS), props: Props::NOTIFY, write: None, max_len: CONSOLE_MAX_LEN, value: &[] },
    ],
};

/// The watch's services, in the order the driver adds them, with `device_information`'s
/// characteristics. A service added later goes last, so that the handles a central has cached
/// for the others stay theirs.
#[must_use]
pub const fn services(device_information: &'static [CharDecl; 3]) -> [ServiceDecl; 5] {
    [ServiceDecl { name: "Device Information", uuid: DEVICE_INFORMATION, chars: device_information }, CONSOLE, BATTERY, CURRENT_TIME, SYNC]
}

/// The characteristics in the table [`services`] gives.
pub const RX: ServerAttr = ServerAttr(3);
pub const TX: ServerAttr = ServerAttr(4);
pub const BATTERY_LEVEL: ServerAttr = ServerAttr(5);
pub const CURRENT_TIME_VALUE: ServerAttr = ServerAttr(6);
pub const LOCAL_TIME: ServerAttr = ServerAttr(7);
pub const CONTROL: ServerAttr = ServerAttr(8);
pub const EVENTS: ServerAttr = ServerAttr(9);

/// What a peer's write to the current time asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeSet {
    /// The local date and time.
    Local(CurrentTime),
    /// Local time's offset from UTC, in minutes east.
    Offset(i16),
}

/// What `data` written at `at` into `attr` asks of the clock; `None` for a characteristic that is
/// not the time's.
#[must_use]
pub fn time_set(attr: ServerAttr, at: WriteAt, data: &[u8]) -> Option<Result<TimeSet, Invalid>> {
    let whole = if at == WriteAt::Value { data } else { &[] };
    match attr {
        CURRENT_TIME_VALUE => Some(CurrentTime::try_from(whole).map(TimeSet::Local)),
        LOCAL_TIME => Some(LocalTimeInformation::try_from(whole).and_then(|l| l.utc_offset_minutes().map(TimeSet::Offset).ok_or(Invalid::Unknown))),
        _ => None,
    }
}

/// The link that wrote to RX or subscribed to TX in `event`.
#[must_use]
pub fn console_use(event: &RadioEvent) -> Option<ConnHandle> {
    match *event {
        RadioEvent::ServerWrite { link, attr: RX, .. } | RadioEvent::ServerSubscribe { link, attr: TX, .. } => Some(link),
        _ => None,
    }
}

/// What the chip's Battery Level holds since its server was built: `None` for its empty start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Battery {
    held: Option<battery::Level>,
}

impl Battery {
    /// The command that brings Battery Level to `shown`; `None` when the chip holds it already or
    /// an image transfer is claimed or under way.
    #[must_use]
    pub fn update(&self, shown: battery::Level, server: &Handles, transfer: Transfer) -> Option<Command> {
        if self.held == Some(shown) || transfer != Transfer::None {
            return None;
        }
        let (service, char) = server.get(BATTERY_LEVEL)?;
        crate::gatt::set_value(service, char, &<[u8; 1]>::from(shown))
    }

    /// The chip took `level`.
    pub fn took(&mut self, level: battery::Level) {
        self.held = Some(level);
    }
}

/// Whether the console's link is subscribed to TX: by its own write, or by its bond's, read back
/// once the link is encrypted (HARDWARE.md). The console is one, and the phone link held longest
/// has it ([`wrist_ble::policy::phone::Phones::first`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Subscription {
    /// The console's link and when it came up, as a restarted chip gives its handles again.
    link: Option<(ConnHandle, Instant)>,
    on: bool,
    read: Read,
}

/// The read-back of TX's descriptor on the followed link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    /// Wanted, after this many reads that failed.
    Due(u8),
    Asked(u8),
    Done,
}

impl Default for Read {
    fn default() -> Self {
        Self::Due(0)
    }
}

/// Reads of the descriptor on one link before its subscription is left as written.
const READS: u8 = 3;

impl Subscription {
    fn follow(&mut self, state: &State) -> Option<ConnHandle> {
        let link = state.phones.first().map(|l| (l.link, l.since));
        if link != self.link {
            *self = Self { link, ..Self::default() };
        }
        link.map(|(l, _)| l)
    }

    /// `event`, after `state` took it: a write of TX's descriptor on the console's link, or events
    /// lost, among them perhaps such a write, so the descriptor is read again.
    pub fn saw(&mut self, state: &State, event: &RadioEvent) {
        let phone = self.follow(state);
        match *event {
            RadioEvent::ServerSubscribe { link, attr: TX, cccd } if phone == Some(link) => {
                self.on = cccd == Cccd::Notify;
                if let Read::Asked(_) = self.read {
                    self.read = Read::Done;
                }
            }
            RadioEvent::EventsLost(_) => self.read = Read::Due(0),
            _ => {}
        }
    }

    /// The link whose descriptor to read now: the console's, encrypted, until a read answers.
    pub fn due(&mut self, state: &State) -> Option<ConnHandle> {
        let link = self.follow(state).filter(|_| encrypted(state))?;
        let Read::Due(failed) = self.read else { return None };
        self.read = Read::Asked(failed);
        Some(link)
    }

    /// What the read asked for on `link` answered: the descriptor, or `None` for none.
    pub fn read(&mut self, state: &State, link: ConnHandle, cccd: Option<Cccd>) {
        let Read::Asked(failed) = self.read else { return };
        if self.follow(state) != Some(link) {
            return;
        }
        match cccd {
            Some(c) => (self.on, self.read) = (c == Cccd::Notify, Read::Done),
            None if failed + 1 < READS => self.read = Read::Due(failed + 1),
            None => self.read = Read::Done,
        }
    }

    /// Whether the console's output goes to its link: subscribed over an encrypted link.
    #[must_use]
    pub fn mirror(&self, state: &State) -> bool {
        let mut now = *self;
        now.follow(state).is_some() && now.on && encrypted(state)
    }
}

fn encrypted(state: &State) -> bool {
    matches!(state.phones.first(), Some(PhoneLink { security: Security::Secure, .. }))
}

/// Service Changed over each encrypted link until every bond has confirmed it or paired since; the
/// chip's own goes only before encryption, once (HARDWARE.md).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    owed: bool,
    asked: [Option<Asked>; MAX_PHONES],
    told: [Option<bluenrg2::Address>; Listing::CAPACITY],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Asked {
    link: ConnHandle,
    since: Instant,
    bond: Option<bluenrg2::Address>,
    sent: bool,
}

impl Changed {
    #[must_use]
    pub fn new(stored: u32, table: u32) -> Self {
        Self { owed: stored != table, ..Self::default() }
    }

    /// The encrypted link to indicate now, once each, `bond` naming each link's bond if known; none
    /// whose bond is told.
    pub fn due(&mut self, state: &State, bond: impl Fn(ConnHandle) -> Option<bluenrg2::Address>) -> Option<ConnHandle> {
        if !self.owed {
            return None;
        }
        let l = state.phones.links().find(|l| l.security == Security::Secure && self.asked(state, l.link).is_none() && bond(l.link).is_none_or(|b| !self.told.contains(&Some(b))))?;
        let slot = self.asked.iter_mut().find(|a| !a.is_some_and(|a| state.phones.held(a.link).is_some_and(|h| (h.link, h.since) == (a.link, a.since))))?;
        *slot = Some(Asked { link: l.link, since: l.since, bond: bond(l.link), sent: false });
        Some(l.link)
    }

    pub fn sent(&mut self, state: &State, link: ConnHandle) {
        if let Some(a) = self.asked(state, link) {
            a.sent = true;
        }
    }

    /// The central on `link` confirmed an indication, ours if the chip took it.
    pub fn confirmed(&mut self, state: &State, link: ConnHandle) {
        if let Some(b) = self.asked(state, link).filter(|a| a.sent).and_then(|a| a.bond) {
            self.tell(b);
        }
    }

    /// The chip lists `now`, having listed `before`: a bond made since has discovered the table.
    pub fn listed(&mut self, before: Option<&Listing>, now: &Listing) {
        let Some(before) = before else { return };
        for b in bluenrg2::bonded_devices(now.params()).filter(|b| !bluenrg2::bonded_devices(before.params()).any(|o| o == *b)) {
            self.tell(b);
        }
    }

    /// Whether every bond in `bonds` has now been told, once, so the table is stored.
    pub fn settled(&mut self, bonds: Option<&Listing>) -> bool {
        let all = self.owed && bonds.is_some_and(|l| bluenrg2::bonded_devices(l.params()).all(|b| self.told.contains(&Some(b))));
        self.owed &= !all;
        all
    }

    fn asked(&mut self, state: &State, link: ConnHandle) -> Option<&mut Asked> {
        let since = state.phones.held(link)?.since;
        self.asked.iter_mut().flatten().find(|a| (a.link, a.since) == (link, since))
    }

    fn tell(&mut self, b: bluenrg2::Address) {
        if !self.told.contains(&Some(b)) {
            if let Some(slot) = self.told.iter_mut().find(|t| t.is_none()) {
                *slot = Some(b);
            }
        }
    }
}
