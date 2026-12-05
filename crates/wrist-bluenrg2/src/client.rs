//! The local device as a GATT client: what each procedure's responses carry, and the outcome
//! they add up to when the chip ends the procedure.

use bluenrg2::{Characteristic, Uuid, VendorEvent};
use wrist_ble::{AttRef, BluetoothUuid, CharRef, ConnHandle, DiscoverWhat, Failure, FailureKind, Op, Outcome, Payload, ServiceRef};

/// The Client Characteristic Configuration descriptor and a characteristic declaration (Core
/// Vol 3 Part G 3.3).
const CCCD: u16 = 0x2902;
const DECLARATION: u16 = 0x2803;

/// ATT's "attribute not found" (Core Vol 3 Part F 3.4.1.1): a discovery that found nothing.
const NOT_FOUND: u8 = 0x0A;

/// The most pieces one packet carries here.
pub const MAX_PIECES: usize = 8;

/// One thing a response tells the procedure under way on its link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece {
    Service { start: u16, end: u16 },
    Declaration { declaration: u16, value: u16, uuid: Uuid },
    Attribute { handle: u16, uuid: Uuid },
    /// A read's answer, its value apart (see [`value`]).
    Value,
    /// The peer answered with an ATT error.
    Error(u8),
    /// The chip ended the procedure, with its status.
    Complete(u8),
    /// ATT's timeout passed with no answer.
    Timeout,
    /// The chip's stack broke off the link's exchange: no answer or end follows.
    Broken,
}

/// `ACI_HAL_FW_ERROR`'s vendor event code (ST's `bluenrg1_events.c`).
pub const FW_ERROR: u16 = 0x0006;
/// The error types whose data begins with the link's handle (ST's `bluenrg1_events.c`).
const FW_ERROR_ON_LINK: [u8; 3] = [0x01, 0x02, 0x03];

/// A broken exchange ends its procedure as its deadline would, at once.
pub const BROKEN: Failure = Failure { kind: FailureKind::Timeout, native: FW_ERROR };

/// The link `e` says the chip's stack broke off, if it is an `ACI_HAL_FW_ERROR` that names one.
#[must_use]
pub fn broken(e: &VendorEvent) -> Option<ConnHandle> {
    let VendorEvent::Unknown { code: FW_ERROR, params: [kind, len, lo, hi, ..], .. } = *e else { return None };
    (FW_ERROR_ON_LINK.contains(kind) && *len >= 2).then(|| bluenrg2::conn_handle(u16::from_le_bytes([*lo, *hi])))?
}

/// A read's value, from `e`'s answer to it.
#[must_use]
pub fn value(e: &VendorEvent) -> Option<Payload> {
    match *e {
        VendorEvent::ReadResponse { value, .. } => Payload::new(value),
        _ => None,
    }
}

/// The pieces `e` carries, and the link they are for; empty for an event no procedure reads.
#[must_use]
pub fn pieces(e: &VendorEvent) -> (Option<ConnHandle>, [Option<Piece>; MAX_PIECES]) {
    let mut out = [None; MAX_PIECES];
    let mut put = |p: Piece| {
        if let Some(slot) = out.iter_mut().find(|s| s.is_none()) {
            *slot = Some(p);
        }
    };
    let link = match *e {
        VendorEvent::FindByTypeValueResponse { handle, ranges, .. } => {
            ranges.iter().for_each(|(start, end)| put(Piece::Service { start, end }));
            Some(handle)
        }
        VendorEvent::ReadByTypeResponse { handle, characteristics, .. } => {
            characteristics.iter().for_each(|c: Characteristic| put(Piece::Declaration { declaration: c.declaration, value: c.value, uuid: c.uuid }));
            Some(handle)
        }
        VendorEvent::FindInfoResponse { handle, descriptors, .. } => {
            descriptors.iter().for_each(|(handle, uuid)| put(Piece::Attribute { handle, uuid }));
            Some(handle)
        }
        VendorEvent::ReadResponse { handle, value, .. } => {
            let _ = value;
            put(Piece::Value);
            Some(handle)
        }
        VendorEvent::GattErrorResponse { handle, error, .. } => {
            put(Piece::Error(error));
            Some(handle)
        }
        VendorEvent::GattProcComplete { handle, status, .. } => {
            put(Piece::Complete(status.into_inner()));
            Some(handle)
        }
        VendorEvent::GattProcTimeout { handle, .. } => {
            put(Piece::Timeout);
            Some(handle)
        }
        _ => None,
    };
    (link, out)
}

/// Whether the chip's UUID is `u`.
#[must_use]
pub fn same(u: &BluetoothUuid, v: Uuid) -> bool {
    match v {
        Uuid::U16(x) => matches!(u, BluetoothUuid::Uuid16(_)) && u.as_le_slice() == x.to_le_bytes(),
        Uuid::U128(b) => u.to_u128().to_le_bytes() == b,
    }
}

/// What a procedure under way has found so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gathered {
    what: Asked,
    service: Option<ServiceRef>,
    value: Option<u16>,
    cccd: Option<u16>,
    /// A declaration came after the characteristic's value: no descriptor of its is past it.
    passed: bool,
    read: Option<Payload>,
    not_found: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    Service,
    Characteristic(BluetoothUuid),
    Cccd(CharRef),
    Read,
    Done,
}

impl Gathered {
    /// For `op`, if it is a procedure the chip ends with `ACI_GATT_PROC_COMPLETE`.
    #[must_use]
    pub fn of(op: &Op) -> Option<Self> {
        let what = match *op {
            Op::Discover(_, DiscoverWhat::Service(_)) => Asked::Service,
            Op::Discover(_, DiscoverWhat::Characteristic(_, uuid)) => Asked::Characteristic(uuid),
            Op::Discover(_, DiscoverWhat::Cccd(_, c)) => Asked::Cccd(c),
            Op::Read(..) => Asked::Read,
            Op::Write(..) | Op::Subscribe(..) => Asked::Done,
            _ => return None,
        };
        Some(Self { what, service: None, value: None, cccd: None, passed: false, read: None, not_found: false })
    }

    /// A read's value taken in.
    pub fn read(&mut self, v: Payload) {
        if self.what == Asked::Read {
            self.read = Some(v);
        }
    }

    /// `p` taken in; the procedure's end once the chip has ended it.
    pub fn take(&mut self, p: Piece) -> Option<Result<Outcome, Failure>> {
        match (self.what, p) {
            (Asked::Service, Piece::Service { start, end }) if self.service.is_none() => {
                self.service = Some(ServiceRef { start: AttRef(start), end: AttRef(end) });
            }
            (Asked::Characteristic(uuid), Piece::Declaration { value, uuid: found, .. }) if self.value.is_none() && same(&uuid, found) => {
                self.value = Some(value);
            }
            (Asked::Cccd(c), Piece::Attribute { handle, uuid }) if handle > c.value.0 && !self.passed && self.cccd.is_none() => match uuid {
                Uuid::U16(CCCD) => self.cccd = Some(handle),
                Uuid::U16(DECLARATION) => self.passed = true,
                _ => {}
            },
            (_, Piece::Error(NOT_FOUND)) => self.not_found = true,
            (_, Piece::Error(e)) => return Some(Err(Failure { kind: FailureKind::PeerRejected, native: u16::from(e) })),
            (_, Piece::Timeout) => return Some(Err(Failure { kind: FailureKind::Timeout, native: 0 })),
            (_, Piece::Broken) => return Some(Err(BROKEN)),
            (_, Piece::Complete(0)) => return Some(Ok(self.outcome())),
            // A discovery that ends on "not found" found nothing, whatever status the chip ends it with.
            (_, Piece::Complete(_)) if self.not_found => return Some(Ok(self.outcome())),
            (_, Piece::Complete(s)) => return Some(Err(Failure { kind: FailureKind::Unknown, native: u16::from(s) })),
            _ => {}
        }
        None
    }

    fn outcome(&self) -> Outcome {
        match self.what {
            Asked::Service => Outcome::Service(self.service),
            Asked::Characteristic(_) => Outcome::Characteristic(self.value.map(|v| CharRef { value: AttRef(v), cccd: None })),
            Asked::Cccd(c) => Outcome::Characteristic(self.cccd.map(|h| CharRef { value: c.value, cccd: Some(AttRef(h)) })),
            Asked::Read => Outcome::Value(self.read.unwrap_or(Payload::EMPTY)),
            Asked::Done => Outcome::Done,
        }
    }
}
