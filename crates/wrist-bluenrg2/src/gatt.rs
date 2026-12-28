//! A declared GATT server as the chip's commands, and the handles the chip gives it.

use bluenrg2::hal::LinkStatus;
use bluenrg2::{enc_key_size, evt_mask, opcode, permission, service_type, update_type, uuid_type, value_length};
use wrist_ble::{BluetoothUuid, Cccd, CharDecl, Check, ConnHandle, Lost, Payload, Permission, Props, RadioEvent, ServerAttr, ServerTable, ServiceDecl, WriteAnswer, WriteAsk, WriteAt, ATT_MAX_VALUE};

use crate::commands::{Command, MAX_PARAMS};

/// The most characteristics a server here holds.
pub const MAX_CHARS: usize = 16;

const AUTHENTICATED_WRITE: u8 = 0x28;

/// The chip's UUID type and the bytes, little-endian; a 32-bit UUID goes as its 128 bits.
fn uuid(u: &BluetoothUuid) -> (u8, [u8; 16], usize) {
    match u {
        BluetoothUuid::Uuid16(_) => {
            let mut b = [0; 16];
            b[..2].copy_from_slice(u.as_le_slice());
            (uuid_type::U16, b, 2)
        }
        _ => (uuid_type::U128, u.to_u128().to_le_bytes(), 16),
    }
}

fn notifies(c: &CharDecl) -> bool {
    c.props.has(Props::NOTIFY) || c.props.has(Props::INDICATE)
}

/// The attribute records a service takes: its declaration, two per characteristic and a
/// configuration descriptor for each that notifies or indicates.
#[must_use]
pub fn records(s: &ServiceDecl) -> usize {
    1 + s.chars.iter().map(|c| 2 + usize::from(notifies(c))).sum::<usize>()
}

/// `ACI_GATT_ADD_SERVICE` for `s`; `None` for one with more records than the command holds.
#[must_use]
pub fn add_service(s: &ServiceDecl) -> Option<Command> {
    let (kind, bytes, n) = uuid(&s.uuid);
    let bytes = &bytes[..n];
    let records = u8::try_from(records(s)).ok()?;
    Command::new(opcode::ACI_GATT_ADD_SERVICE, &[&[kind], bytes, &[service_type::PRIMARY, records]])
}

/// `ACI_GATT_ADD_CHAR` for `c` in the service at `service`, its value variable up to its length
/// and every write reported; `None` for a length past [`ATT_MAX_VALUE`], which [`set_value`] would
/// refuse.
#[must_use]
pub fn add_char(service: u16, c: &CharDecl) -> Option<Command> {
    let (kind, bytes, n) = uuid(&c.uuid);
    let bytes = &bytes[..n];
    if usize::from(c.max_len) > ATT_MAX_VALUE {
        return None;
    }
    let (security, events) = match c.write {
        None => (permission::NONE, evt_mask::NONE),
        Some(w) => {
            let security = match w.permission {
                Permission::Open => permission::NONE,
                Permission::Encrypted => permission::ENCRY_WRITE,
                Permission::Authenticated => AUTHENTICATED_WRITE,
            };
            let events = match w.check {
                Check::After => evt_mask::ATTRIBUTE_WRITE,
                Check::Before => evt_mask::WRITE_PERMIT,
            };
            (security, events)
        }
    };
    Command::new(
        opcode::ACI_GATT_ADD_CHAR,
        &[
            &service.to_le_bytes(),
            &[kind],
            bytes,
            &c.max_len.to_le_bytes(),
            &[c.properties(), security, events, enc_key_size::MIN, value_length::VARIABLE],
        ],
    )
}

/// `ACI_GATT_UPDATE_CHAR_VALUE`: the characteristic at `char` in the service at `service` holds
/// `value` from its start, and a subscribed peer is notified; `None` for a value longer than
/// [`ATT_MAX_VALUE`].
#[must_use]
pub fn set_value(service: u16, char: u16, value: &[u8]) -> Option<Command> {
    let len = u8::try_from(value.len()).ok().filter(|&l| usize::from(l) <= ATT_MAX_VALUE)?;
    Command::new(opcode::ACI_GATT_UPDATE_CHAR_VALUE, &[&service.to_le_bytes(), &char.to_le_bytes(), &[0, len], value])
}

/// The longest value [`notify`] carries: `ACI_GATT_UPDATE_CHAR_VALUE_EXT`'s parameters, at most
/// [`MAX_PARAMS`], less what comes before the value.
pub const NOTIFY_MAX_VALUE: usize = MAX_PARAMS - 12;

/// `ACI_GATT_UPDATE_CHAR_VALUE_EXT`: the characteristic at `char` in the service at `service`
/// holds `value` from its start, and `link` alone is notified of it, if subscribed; `None` for a
/// value longer than [`NOTIFY_MAX_VALUE`].
#[must_use]
pub fn notify(link: ConnHandle, service: u16, char: u16, value: &[u8]) -> Option<Command> {
    update_ext(link, update_type::NOTIFICATION, service, char, value)
}

fn update_ext(link: ConnHandle, kind: u8, service: u16, char: u16, value: &[u8]) -> Option<Command> {
    let len = u8::try_from(value.len()).ok().filter(|&l| usize::from(l) <= NOTIFY_MAX_VALUE)?;
    Command::new(
        opcode::ACI_GATT_UPDATE_CHAR_VALUE_EXT,
        &[&link.raw().to_le_bytes(), &service.to_le_bytes(), &char.to_le_bytes(), &[kind], &u16::from(len).to_le_bytes(), &[0, 0, len], value],
    )
}

/// GATT's own service and its Service Changed declaration, as `ACI_GATT_INIT` adds them (PM0257,
/// the default services).
const GATT_SERVICE: u16 = 0x0001;
const SERVICE_CHANGED: u16 = 0x0002;

/// Service Changed, every handle, indicated to `link` alone if it subscribed.
#[must_use]
pub fn service_changed(link: ConnHandle) -> Option<Command> {
    update_ext(link, update_type::INDICATION, GATT_SERVICE, SERVICE_CHANGED, &[0x01, 0x00, 0xFF, 0xFF])
}

/// What a central keeps of `server` between connections: the UUIDs and each characteristic's
/// properties, from which the handles follow, hashed (FNV-1a); values aside.
#[must_use]
pub fn fingerprint(server: &ServerTable) -> u32 {
    let mut h = 0x811C_9DC5_u32;
    let mut add = |head: &[u8], u: &BluetoothUuid| {
        let (_, bytes, n) = uuid(u);
        for &b in head.iter().chain(&bytes[..n]) {
            h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
        }
    };
    for s in server.services {
        add(&[0], &s.uuid);
        for c in s.chars {
            add(&[1, c.properties()], &c.uuid);
        }
    }
    h
}

/// `ACI_GATT_WRITE_RESP`: `link`'s write of `data` into the value at handle `value` taken or
/// refused; `None` for data longer than [`ATT_MAX_VALUE`].
#[must_use]
pub fn answer_write(link: ConnHandle, value: u16, data: &[u8], answer: WriteAnswer) -> Option<Command> {
    let len = u8::try_from(data.len()).ok().filter(|&l| usize::from(l) <= ATT_MAX_VALUE)?;
    let answer = match answer {
        WriteAnswer::Take => [0, 0],
        WriteAnswer::Refuse(error) => [1, error],
    };
    Command::new(opcode::ACI_GATT_WRITE_RESP, &[&link.raw().to_le_bytes(), &value.to_le_bytes(), &answer, &[len], data])
}

/// [`set_value`] with what `c` holds from the start, cut to its length; `None` for none.
#[must_use]
pub fn initial(service: u16, char: u16, c: &CharDecl) -> Option<Command> {
    let value = &c.value[..c.value.len().min(usize::from(c.max_len))];
    if value.is_empty() {
        return None;
    }
    set_value(service, char, value)
}

/// The first handle the chip gives a service of ours, after GATT's and GAP's own (HARDWARE.md,
/// the GATT table's handles).
pub const FIRST_HANDLE: u16 = 0x000C;

/// Which attribute of a characteristic a handle is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Value,
    /// Its client characteristic configuration descriptor.
    Config,
}

/// The chip's handles for each characteristic of a server, in [`ServerAttr`] order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Handles {
    /// The service's handle, the characteristic's declaration handle, and whether it has a
    /// configuration descriptor.
    chars: [(u16, u16, bool); MAX_CHARS],
    len: usize,
}

impl Handles {
    /// The next characteristic, `c`, as the chip answered `ACI_GATT_ADD_CHAR`; false once full.
    pub fn push(&mut self, service: u16, declaration: u16, c: &CharDecl) -> bool {
        let Some(slot) = self.chars.get_mut(self.len) else { return false };
        *slot = (service, declaration, notifies(c));
        self.len += 1;
        true
    }

    /// The handles the chip gives `server` when its services are added in order from `first`,
    /// each taking [`records`]; `None` for one with more characteristics than fit.
    #[must_use]
    pub fn expected(server: &ServerTable, first: u16) -> Option<Self> {
        let mut h = Self::default();
        let mut service = first;
        for s in server.services {
            let mut next = service.checked_add(1)?;
            for c in s.chars {
                if !h.push(service, next, c) {
                    return None;
                }
                next = next.checked_add(2 + u16::from(notifies(c)))?;
            }
            service = next;
        }
        Some(h)
    }

    /// The service's handle and the characteristic's declaration handle.
    #[must_use]
    pub fn get(&self, attr: ServerAttr) -> Option<(u16, u16)> {
        self.chars[..self.len].get(usize::from(attr.0)).map(|&(s, d, _)| (s, d))
    }

    /// The handle of `attr`'s value.
    #[must_use]
    pub fn value(&self, attr: ServerAttr) -> Option<u16> {
        self.get(attr)?.1.checked_add(1)
    }

    /// The handle of `attr`'s configuration descriptor; `None` for one without.
    #[must_use]
    pub fn config(&self, attr: ServerAttr) -> Option<u16> {
        let &(_, decl, config) = self.chars[..self.len].get(usize::from(attr.0))?;
        config.then(|| decl.checked_add(2)).flatten()
    }

    /// The characteristic a handle the chip reports belongs to, and which part of it.
    #[must_use]
    pub fn find(&self, handle: u16) -> Option<(ServerAttr, Part)> {
        self.chars[..self.len].iter().enumerate().find_map(|(i, &(_, decl, config))| {
            let part = match handle.checked_sub(decl)? {
                1 => Part::Value,
                2 if config => Part::Config,
                _ => return None,
            };
            Some((ServerAttr(u8::try_from(i).ok()?), part))
        })
    }

    /// What a peer's write of `data` from `offset` into the local handle `attr` means: a value
    /// written, a subscription changed, or `None` for a handle outside the server; a piece too long
    /// for a [`Payload`] is lost ([`Lost::TooLong`]).
    #[must_use]
    pub fn written(&self, link: ConnHandle, attr: u16, offset: u16, more: bool, data: &[u8]) -> Option<RadioEvent> {
        let (attr, part) = self.find(attr)?;
        Some(match part {
            Part::Value => Payload::new(data).map_or(RadioEvent::EventsLost(Lost::TooLong), |data| RadioEvent::ServerWrite { link, attr, offset, more, data }),
            Part::Config => RadioEvent::ServerSubscribe { link, attr, cccd: cccd(data) },
        })
    }

    /// A peer's request to write `data` at `at` into the local handle `attr`; `None` for a handle
    /// that is no characteristic's value here.
    #[must_use]
    pub fn asked(&self, link: ConnHandle, attr: u16, at: WriteAt, data: &[u8]) -> Option<RadioEvent> {
        match self.find(attr)? {
            (attr, Part::Value) => Some(Payload::new(data).map_or(RadioEvent::EventsLost(Lost::TooLong), |data| RadioEvent::ServerWriteAsked(WriteAsk { link, attr, at, data }))),
            (_, Part::Config) => None,
        }
    }
}

/// `ACI_GATT_READ_HANDLE_VALUE` of `link`'s two bytes of `attr`'s configuration descriptor, placed
/// as `link` is among `links`; `None` for an attribute without one or a link not among them.
#[must_use]
pub fn read_config(server: &Handles, attr: ServerAttr, links: &LinkStatus, link: ConnHandle) -> Option<Command> {
    let handle = server.config(attr)?;
    let index = links.index(link)?;
    let offset = u16::try_from(2 * index).ok()?;
    Command::new(opcode::ACI_GATT_READ_HANDLE_VALUE, &[&handle.to_le_bytes(), &offset.to_le_bytes(), &2u16.to_le_bytes()])
}

/// The configuration in the reply to [`read_config`]; `None` for a reply without its two bytes.
#[must_use]
pub fn config_read(params: &[u8]) -> Option<Cccd> {
    bluenrg2::handle_value(params).filter(|v| v.len() == 2).map(cccd)
}

/// A configuration descriptor's value (Core Vol 3 Part G §3.3.3.3), notifications first when both are on.
fn cccd(value: &[u8]) -> Cccd {
    match value.first() {
        Some(b) if b & 0x01 != 0 => Cccd::Notify,
        Some(b) if b & 0x02 != 0 => Cccd::Indicate,
        _ => Cccd::Off,
    }
}
