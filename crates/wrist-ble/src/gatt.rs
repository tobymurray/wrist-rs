use crate::BluetoothUuid;

/// An attribute on a peer's GATT server, as the driver reported it in a discovery outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AttRef(pub u16);

/// A peer's service, from its first attribute to its last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ServiceRef {
    pub start: AttRef,
    pub end: AttRef,
}

/// A peer's characteristic: its value and, if it has one, its configuration descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CharRef {
    pub value: AttRef,
    pub cccd: Option<AttRef>,
}

/// A characteristic of the local GATT server: its position in [`ServerTable`], counting every
/// service's characteristics in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ServerAttr(pub u8);

/// Characteristic properties (Core Vol 3 Part G §3.3.1.1) other than the writes, which [`Write`]
/// declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Props(u8);

impl Props {
    pub const NONE: Self = Self(0);
    /// Anyone may read it.
    pub const READ: Self = Self(0x02);
    pub const NOTIFY: Self = Self(0x10);
    pub const INDICATE: Self = Self(0x20);

    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Writes {
    WithResponse,
    WithoutResponse,
    Both,
}

impl Writes {
    const fn bits(self) -> u8 {
        match self {
            Self::WithResponse => 0x08,
            Self::WithoutResponse => 0x04,
            Self::Both => 0x0C,
        }
    }
}

/// What a peer must have done before it may write a characteristic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Permission {
    Open,
    Encrypted,
    /// Encrypted with keys from an authenticated (MITM-protected) pairing.
    Authenticated,
}

/// When the firmware hears of a peer's write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Check {
    /// Once the value holds it ([`crate::RadioEvent::ServerWrite`]).
    After,
    /// Before: the firmware takes or refuses it ([`crate::RadioEvent::ServerWriteAsked`]).
    Before,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Write {
    pub writes: Writes,
    pub permission: Permission,
    pub check: Check,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharDecl {
    pub uuid: BluetoothUuid,
    pub props: Props,
    /// `None` for one no peer may write.
    pub write: Option<Write>,
    pub max_len: u16,
    /// What it holds from the start; empty for none.
    pub value: &'static [u8],
}

impl CharDecl {
    /// Its properties as its declaration carries them.
    #[must_use]
    pub const fn properties(&self) -> u8 {
        match self.write {
            Some(w) => self.props.0 | w.writes.bits(),
            None => self.props.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceDecl {
    /// What the log calls it.
    pub name: &'static str,
    pub uuid: BluetoothUuid,
    pub chars: &'static [CharDecl],
}

/// The local GATT server, declared once; the driver maps each [`ServerAttr`] to its handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerTable {
    pub services: &'static [ServiceDecl],
}

impl ServerTable {
    /// The characteristic `attr` names, if the table has it.
    #[must_use]
    pub fn get(&self, attr: ServerAttr) -> Option<&'static CharDecl> {
        self.services.iter().flat_map(|s| s.chars.iter()).nth(usize::from(attr.0))
    }
}
