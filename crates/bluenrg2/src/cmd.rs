//! ST's commands as bt-hci commands, for a bt-hci `ExternalController` to send and match to
//! their replies. Layouts from ST's `bluenrg1_types.h`.
//!
//! A [`SyncCmd`] is answered with a Command Complete and returns what it carries; an [`AsyncCmd`]
//! with a Command Status, its result in later events. The standard HCI commands are bt-hci's own.
//! `ACI_GAP_GET_BONDED_DEVICES`, `ACI_GATT_READ_HANDLE_VALUE` and `ACI_HAL_UPDATER_READ_DATA_BLK`
//! have none here: their replies vary in length, which a `SyncCmd`'s can't. Send those with
//! [`command`](crate::command).
//!
//! A refusal arrives as bt-hci's `Error`, which names ST's codes from 0x40 wrongly or not at all;
//! [`BleStatus`] converts from it. bt-hci's `ExternalController` panics on a reply longer than the
//! command's return type.
//!
//! ```
//! use bluenrg2::bt_hci::cmd::{Cmd, Error, SyncCmd};
//! use bluenrg2::bt_hci::controller::ControllerCmdSync;
//! use bluenrg2::cmd::{AciGattAddService, AciGattInit, ServiceHandle, ServiceType};
//! use bluenrg2::{BleStatus, Uuid};
//!
//! /// Adds a primary Heart Rate service of up to four attributes.
//! async fn heart_rate<C>(chip: &C) -> Result<ServiceHandle, BleStatus>
//! where
//!     C: ControllerCmdSync<AciGattInit> + ControllerCmdSync<AciGattAddService>,
//! {
//!     let refused = |e| match e {
//!         Error::Hci(e) => BleStatus::from(e),
//!         Error::Io(_) => BleStatus::HARDWARE_FAILURE,
//!     };
//!     AciGattInit::new().exec(chip).await.map_err(refused)?;
//!     let service = AciGattAddService::new(Uuid::U16(0x180D), ServiceType::Primary, 4);
//!     service.exec(chip).await.map_err(refused)
//! }
//! ```

use core::ops::BitOr;

use bt_hci::cmd::{AsyncCmd, Cmd, Opcode, SyncCmd};
use bt_hci::transport::{PacketKind, PacketToController};
use bt_hci::{FixedSizeValue, FromHciBytesError, WriteHci};

use crate::hal::{AnchorPeriod, FirmwareDetails, LinkStatus};
use crate::{
    access, evt_mask, gap_role, opcode, permission, privacy, props, service_type, uuid_type,
    Address, AuthenticationRequirement, BleStatus, ConnHandle, DisconnectReason, Duration, Passkey,
    SecurityLevel, Uuid,
};

/// bt-hci's error holds the status whole, ST's codes too.
impl From<bt_hci::param::Error> for BleStatus {
    fn from(e: bt_hci::param::Error) -> Self {
        Self::new(e.to_status().into_inner())
    }
}

/// Bytes a command carries behind their count, at most `MAX` of them, so that the command's
/// parameters fit their one-byte length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Value<'a, const MAX: usize>(&'a [u8]);

impl<'a, const MAX: usize> Value<'a, MAX> {
    pub const EMPTY: Self = Self(&[]);

    /// `None` past `MAX` bytes.
    #[must_use]
    pub const fn new(value: &'a [u8]) -> Option<Self> {
        const { assert!(MAX <= u8::MAX as usize) };
        if value.len() <= MAX {
            Some(Self(value))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn get(self) -> &'a [u8] {
        self.0
    }
}

/// Bytes for [`AciHalUpdaterProgDataBlk`], which counts them in two bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Block<'a>(&'a [u8]);

impl<'a> Block<'a> {
    /// The most the command has room for; the chip may take less
    /// ([`AciHalGetUpdaterBufsize`]).
    pub const MAX: usize = 249;

    /// `None` past [`Self::MAX`] bytes.
    #[must_use]
    pub const fn new(data: &'a [u8]) -> Option<Self> {
        if data.len() <= Self::MAX {
            Some(Self(data))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn get(self) -> &'a [u8] {
        self.0
    }
}

/// One structure of advertising data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct AdStructure<'a> {
    ad_type: u8,
    value: &'a [u8],
}

impl<'a> AdStructure<'a> {
    /// The longest value the 31 bytes of advertising data hold, behind its length and type.
    pub const MAX: usize = 29;

    /// `value` as an AD type ([`ad`](crate::ad)); `None` past [`Self::MAX`] bytes.
    #[must_use]
    pub const fn new(ad_type: u8, value: &'a [u8]) -> Option<Self> {
        if value.len() <= Self::MAX {
            Some(Self { ad_type, value })
        } else {
            None
        }
    }

    #[must_use]
    pub const fn ad_type(self) -> u8 {
        self.ad_type
    }

    #[must_use]
    pub const fn value(self) -> &'a [u8] {
        self.value
    }
}

/// The answer to a request to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum WriteAnswer {
    Allow,
    /// With an ATT error for the client: 0x80 to 0x9F an application's, 0xE0 to 0xFF a profile's.
    Refuse(u8),
}

/// The most bytes a parameter takes.
trait Longest {
    const MAX: usize;
}

macro_rules! longest {
    ($([$($generics:tt)*] $ty:ty: $max:expr,)+) => {
        $(impl $($generics)* Longest for $ty { const MAX: usize = $max; })+
    };
}

longest! {
    [] u8: 1,
    [] u16: 2,
    [] u32: 4,
    [] bool: 1,
    [<const US: u32>] Duration<US>: 2,
    [] ConnHandle: 2,
    [] DisconnectReason: 1,
    [] ServiceHandle: 2,
    [] CharHandle: 2,
    [] DescHandle: 2,
}

/// `WriteHci` from the bytes `$part`s give, in order, `$max` at the most.
macro_rules! write_parts {
    ([$($generics:tt)*] $ty:ty: $max:expr, |$self:ident| $($part:expr),+) => {
        longest!([$($generics)*] $ty: $max,);

        impl $($generics)* WriteHci for $ty {
            fn size(&self) -> usize {
                let $self = self;
                0 $(+ $part.len())+
            }

            fn write_hci<W: embedded_io::Write>(&self, mut writer: W) -> Result<(), W::Error> {
                let $self = self;
                $(writer.write_all($part)?;)+
                Ok(())
            }

            async fn write_hci_async<W: embedded_io_async::Write>(
                &self,
                mut writer: W,
            ) -> Result<(), W::Error> {
                let $self = self;
                $(writer.write_all($part).await?;)+
                Ok(())
            }
        }
    };
}

/// A bitmask of a type of its own, so that no other of ST's bytes can stand in its place.
macro_rules! masks {
    ($($(#[$doc:meta])* $name:ident = $module:ident { $($bit:ident),+ })+) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct $name(u8);

        impl $name {
            $(
                #[doc = concat!("[`", stringify!($module), "::", stringify!($bit), "`].")]
                pub const $bit: Self = Self($module::$bit);
            )+

            #[must_use]
            pub const fn new(bits: u8) -> Self {
                Self(bits)
            }

            #[must_use]
            pub const fn into_inner(self) -> u8 {
                self.0
            }

            /// `|`, for a `const` too.
            #[must_use]
            pub const fn union(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }
        }

        impl BitOr for $name {
            type Output = Self;

            fn bitor(self, other: Self) -> Self {
                self.union(other)
            }
        }

        write_parts!([] $name: 1, |m| &[m.0]);
    )+};
}

masks! {
    /// A characteristic's properties ([`props`]).
    Properties = props {
        BROADCAST, READ, WRITE_WITHOUT_RESPONSE, WRITE, NOTIFY, INDICATE,
        AUTHENTICATED_SIGNED_WRITES, EXTENDED_PROPERTIES
    }
    /// What an attribute asks of a link ([`permission`]).
    Permissions = permission {
        NONE, AUTHEN_READ, AUTHOR_READ, ENCRY_READ, AUTHEN_WRITE, AUTHOR_WRITE, ENCRY_WRITE
    }
    /// The events an attribute raises ([`evt_mask`]).
    EvtMask = evt_mask { NONE, ATTRIBUTE_WRITE, WRITE_PERMIT, READ_PERMIT }
    /// What a client may do with a descriptor ([`access`]).
    Access = access { NONE, READ, WRITE, WRITE_WITHOUT_RESPONSE, SIGNED_WRITE }
    /// The device's GAP roles ([`gap_role`]).
    GapRoles = gap_role { PERIPHERAL, BROADCASTER, CENTRAL, OBSERVER }
}

/// A service's type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ServiceType {
    Primary = service_type::PRIMARY as isize,
    Secondary = service_type::SECONDARY as isize,
}

/// `ACI_GAP_INIT`'s privacy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Privacy {
    Disabled = privacy::DISABLED as isize,
    Host = 0x01,
    Controller = 0x02,
}

/// The address the chip goes by. bt-hci's `AddrKind` gives 3 another meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum OwnAddress {
    Public = 0x00,
    Random = 0x01,
    /// Only with [`Privacy`] enabled.
    ResolvablePrivate = 0x02,
    /// Only with [`Privacy`] enabled.
    NonResolvablePrivate = 0x03,
}

// The count fits: `new` holds it under `MAX`.
#[allow(clippy::cast_possible_truncation)]
const fn count(value: &[u8]) -> u8 {
    value.len() as u8
}

write_parts!([<const MAX: usize>] Value<'_, MAX>: 1 + MAX, |v| &[count(v.0)], v.0);
write_parts!([] Block<'_>: 2 + Block::MAX, |b| &[count(b.0), 0], b.0);
// The structure's length, itself included, then the structure, its own length first.
write_parts!([] AdStructure<'_>: 3 + AdStructure::MAX, |s| &[
    count(s.value) + 2,
    count(s.value) + 1,
    s.ad_type
], s.value);
write_parts!([] WriteAnswer: 2, |a| &match a {
    WriteAnswer::Allow => [0x00, 0x00],
    WriteAnswer::Refuse(error) => [0x01, *error],
});
write_parts!([] Uuid: 17, |u| &u.typed().0[..u.typed().1]);
write_parts!([] AuthenticationRequirement: 12, |a| &a.params());
write_parts!([] Passkey: 4, |p| &p.get().to_le_bytes());
write_parts!([] Address: 7, |a| &[a.kind.as_raw()], a.addr.raw());
write_parts!([] ServiceType: 1, |t| &[*t as u8]);
write_parts!([] Privacy: 1, |p| &[*p as u8]);
write_parts!([] OwnAddress: 1, |a| &[*a as u8]);

impl Uuid {
    /// As ST's commands take a UUID, its [`uuid_type`] first, and the length of that.
    fn typed(&self) -> ([u8; 17], usize) {
        let mut out = [0; 17];
        let len = match self {
            Self::U16(uuid) => {
                out[0] = uuid_type::U16;
                out[1..3].copy_from_slice(&uuid.to_le_bytes());
                3
            }
            Self::U128(uuid) => {
                out[0] = uuid_type::U128;
                out[1..].copy_from_slice(uuid);
                17
            }
        };
        (out, len)
    }
}

/// A reply bt-hci copies out of the packet whole.
macro_rules! reply {
    ($ty:ty { $($field:ty),+ }) => {
        // No padding, and any bytes are a value.
        const _: () = assert!(size_of::<$ty>() == 0 $(+ size_of::<$field>())+);
        // SAFETY: `repr(C)` or `repr(transparent)`, integers and arrays or wrappers of them only, and
        // unpadded by the assertion.
        unsafe impl FixedSizeValue for $ty {
            fn is_valid(_: &[u8]) -> bool {
                true
            }
        }
    };
}

/// A service of the chip's own server, by its declaration's attribute handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(transparent)]
pub struct ServiceHandle(u16);

impl ServiceHandle {
    #[must_use]
    pub const fn new(declaration: u16) -> Self {
        Self(declaration)
    }

    #[must_use]
    pub const fn raw(self) -> u16 {
        self.0
    }
}

/// A characteristic of the chip's own server, by its declaration's attribute handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(transparent)]
pub struct CharHandle(u16);

impl CharHandle {
    #[must_use]
    pub const fn new(declaration: u16) -> Self {
        Self(declaration)
    }

    #[must_use]
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// Its value's attribute handle: the declaration's next.
    #[must_use]
    pub const fn value(self) -> u16 {
        self.0.wrapping_add(1)
    }
}

/// A descriptor of the chip's own server, by its attribute handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(transparent)]
pub struct DescHandle(u16);

impl DescHandle {
    #[must_use]
    pub const fn new(handle: u16) -> Self {
        Self(handle)
    }

    #[must_use]
    pub const fn raw(self) -> u16 {
        self.0
    }
}

/// The handles `ACI_GAP_INIT` gives the GAP service it adds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(C)]
#[non_exhaustive]
pub struct GapHandles {
    pub service: ServiceHandle,
    pub device_name: CharHandle,
    pub appearance: CharHandle,
}

reply!(ServiceHandle { u16 });
reply!(CharHandle { u16 });
reply!(DescHandle { u16 });
reply!(GapHandles { ServiceHandle, CharHandle, CharHandle });
reply!(FirmwareDetails { [u8; 3], u8, u16, [u8; 3], u8, u16, u16 });
reply!(AnchorPeriod { u32, u32 });
reply!(LinkStatus { [u8; 8], [u16; 8] });
reply!(SecurityLevel { u8, u8 });

/// A command: its struct, its parameters' and how it is answered.
macro_rules! aci {
    (
        $(#[$doc:meta])*
        $name:ident = $opcode:ident $answer:tt
    ) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct $name(());

        impl $name {
            #[must_use]
            pub const fn new() -> Self {
                Self(())
            }
        }

        aci!(@impl [] $name, (), $opcode, $answer);
    };
    (
        $(#[$doc:meta])*
        $name:ident = $opcode:ident($params:ty) $answer:tt
    ) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct $name($params);

        impl $name {
            #[must_use]
            pub const fn new(params: $params) -> Self {
                const { assert!(<$params as Longest>::MAX <= u8::MAX as usize) };
                Self(params)
            }
        }

        aci!(@impl [] $name, $params, $opcode, $answer);
    };
    (
        $(#[$doc:meta])*
        $name:ident $(<$l:lifetime>)? = $opcode:ident $params:ident {
            $($(#[$field_doc:meta])* $field:ident: $ty:ty,)+
        } $answer:tt
    ) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct $name $(<$l>)? ($params $(<$l>)?);

        #[doc = concat!("[`", stringify!($name), "`]'s parameters, in ST's order.")]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct $params $(<$l>)? {
            $($(#[$field_doc])* pub $field: $ty,)+
        }

        impl $(<$l>)? $name $(<$l>)? {
            #[allow(clippy::too_many_arguments)]
            #[must_use]
            pub const fn new($($field: $ty),+) -> Self {
                // Their length is one byte.
                const { assert!(0 $(+ <$ty as Longest>::MAX)+ <= u8::MAX as usize) };
                Self($params { $($field),+ })
            }
        }

        impl $(<$l>)? From<$params $(<$l>)?> for $name $(<$l>)? {
            fn from(params: $params $(<$l>)?) -> Self {
                Self(params)
            }
        }

        impl $(<$l>)? WriteHci for $params $(<$l>)? {
            fn size(&self) -> usize {
                0 $(+ self.$field.size())+
            }

            fn write_hci<W: embedded_io::Write>(&self, mut writer: W) -> Result<(), W::Error> {
                $(self.$field.write_hci(&mut writer)?;)+
                Ok(())
            }

            async fn write_hci_async<W: embedded_io_async::Write>(
                &self,
                mut writer: W,
            ) -> Result<(), W::Error> {
                $(self.$field.write_hci_async(&mut writer).await?;)+
                Ok(())
            }
        }

        aci!(@impl [$(<$l>)?] $name $(<$l>)?, $params $(<$l>)?, $opcode, $answer);
    };
    (@impl [$($generics:tt)*] $name:ty, $params:ty, $opcode:ident, $answer:tt) => {
        impl $($generics)* Cmd for $name {
            const OPCODE: Opcode = Opcode(opcode::$opcode);
            type Params = $params;

            fn params(&self) -> &$params {
                &self.0
            }
        }

        impl $($generics)* WriteHci for $name {
            fn size(&self) -> usize {
                3 + WriteHci::size(&self.0)
            }

            fn write_hci<W: embedded_io::Write>(&self, mut writer: W) -> Result<(), W::Error> {
                writer.write_all(&self.header())?;
                WriteHci::write_hci(&self.0, writer)
            }

            async fn write_hci_async<W: embedded_io_async::Write>(
                &self,
                mut writer: W,
            ) -> Result<(), W::Error> {
                writer.write_all(&self.header()).await?;
                WriteHci::write_hci_async(&self.0, writer).await
            }
        }

        impl $($generics)* PacketToController for $name {
            const KIND: PacketKind = PacketKind::Cmd;

            fn size(&self) -> usize {
                WriteHci::size(self)
            }

            fn write_hci<W: embedded_io::Write>(&self, writer: W) -> Result<(), W::Error> {
                WriteHci::write_hci(self, writer)
            }

            async fn write_hci_async<W: embedded_io_async::Write>(
                &self,
                writer: W,
            ) -> Result<(), W::Error> {
                WriteHci::write_hci_async(self, writer).await
            }
        }

        aci!(@answer [$($generics)*] $name, $answer);
    };
    (@answer [$($generics:tt)*] $name:ty, (status)) => {
        impl $($generics)* AsyncCmd for $name {}
    };
    (@answer [$($generics:tt)*] $name:ty, ($ret:ty)) => {
        impl $($generics)* SyncCmd for $name {
            type Return = $ret;
            type Handle = ();
            type ReturnBuf = [u8; size_of::<$ret>()];

            fn param_handle(&self) {}

            fn return_handle(_: &[u8]) -> Result<(), FromHciBytesError> {
                Ok(())
            }
        }
    };
}

aci! {
    /// `ACI_HAL_GET_FW_BUILD_NUMBER`.
    AciHalGetFwBuildNumber = ACI_HAL_GET_FW_BUILD_NUMBER (u16)
}
aci! {
    /// `ACI_HAL_GET_FIRMWARE_DETAILS`.
    AciHalGetFirmwareDetails = ACI_HAL_GET_FIRMWARE_DETAILS (FirmwareDetails)
}
aci! {
    /// `ACI_HAL_WRITE_CONFIG_DATA`.
    AciHalWriteConfigData<'a> = ACI_HAL_WRITE_CONFIG_DATA AciHalWriteConfigDataParams {
        /// One of [`config`](crate::config).
        offset: u8,
        value: Value<'a, 253>,
    } (())
}
aci! {
    /// `ACI_HAL_SET_TX_POWER_LEVEL`.
    AciHalSetTxPowerLevel = ACI_HAL_SET_TX_POWER_LEVEL AciHalSetTxPowerLevelParams {
        high_power: bool,
        /// 0 to 7.
        pa_level: u8,
    } (())
}
aci! {
    /// `ACI_HAL_GET_LINK_STATUS`.
    AciHalGetLinkStatus = ACI_HAL_GET_LINK_STATUS (LinkStatus)
}
aci! {
    /// `ACI_HAL_GET_ANCHOR_PERIOD`.
    AciHalGetAnchorPeriod = ACI_HAL_GET_ANCHOR_PERIOD (AnchorPeriod)
}
aci! {
    /// `ACI_HAL_GET_UPDATER_VERSION`.
    AciHalGetUpdaterVersion = ACI_HAL_GET_UPDATER_VERSION (u8)
}
aci! {
    /// [`opcode::ACI_UPDATER_START`]: reboots the chip into its updater.
    AciUpdaterStart = ACI_UPDATER_START (())
}
aci! {
    /// `ACI_HAL_UPDATER_REBOOT`: out of the updater, if the firmware is marked valid.
    AciHalUpdaterReboot = ACI_HAL_UPDATER_REBOOT (())
}
aci! {
    /// `ACI_HAL_GET_UPDATER_BUFSIZE`: the longest [`Block`] the updater takes.
    AciHalGetUpdaterBufsize = ACI_HAL_GET_UPDATER_BUFSIZE (u8)
}
aci! {
    /// [`opcode::ACI_HAL_UPDATER_ERASE_BLUE_FLAG`]: marks the firmware invalid.
    AciHalUpdaterEraseBlueFlag = ACI_HAL_UPDATER_ERASE_BLUE_FLAG (())
}
aci! {
    /// [`opcode::ACI_HAL_UPDATER_RESET_BLUE_FLAG`]: marks the firmware valid.
    AciHalUpdaterResetBlueFlag = ACI_HAL_UPDATER_RESET_BLUE_FLAG (())
}
aci! {
    /// `ACI_HAL_UPDATER_ERASE_SECTOR`: erases the 2 KB sector at an address.
    AciHalUpdaterEraseSector = ACI_HAL_UPDATER_ERASE_SECTOR(u32) (())
}
aci! {
    /// `ACI_HAL_UPDATER_PROG_DATA_BLK`: writes flash.
    AciHalUpdaterProgDataBlk<'a> = ACI_HAL_UPDATER_PROG_DATA_BLK AciHalUpdaterProgDataBlkParams {
        address: u32,
        data: Block<'a>,
    } (())
}
aci! {
    /// `ACI_HAL_UPDATER_CALC_CRC`: the CRC32 of flash.
    AciHalUpdaterCalcCrc = ACI_HAL_UPDATER_CALC_CRC AciHalUpdaterCalcCrcParams {
        address: u32,
        /// Of 2 KB each.
        sectors: u8,
    } (u32)
}
aci! {
    /// `ACI_HAL_UPDATER_HW_VERSION`.
    AciHalUpdaterHwVersion = ACI_HAL_UPDATER_HW_VERSION (u8)
}

aci! {
    /// `ACI_GAP_SET_NON_DISCOVERABLE`: stops advertising.
    AciGapSetNonDiscoverable = ACI_GAP_SET_NON_DISCOVERABLE (())
}
aci! {
    /// `ACI_GAP_SET_DISCOVERABLE`: starts advertising.
    AciGapSetDiscoverable<'a> = ACI_GAP_SET_DISCOVERABLE AciGapSetDiscoverableParams {
        /// One of [`adv_type`](crate::adv_type).
        adv_type: u8,
        adv_interval_min: Duration,
        adv_interval_max: Duration,
        own_addr: OwnAddress,
        /// [`NO_FILTER`](crate::adv_filter_policy::NO_FILTER): the chip refuses a policy that
        /// filters connections.
        filter_policy: u8,
        /// The name's AD type ([`ad`](crate::ad)), then the name; or empty.
        local_name: Value<'a, 31>,
        /// The UUID list's AD type, then the UUIDs; or empty.
        service_uuids: Value<'a, 31>,
        /// The connection interval range to advertise; 0 for neither.
        conn_interval_min: Duration<1_250>,
        conn_interval_max: Duration<1_250>,
    } (())
}
aci! {
    /// `ACI_GAP_SET_IO_CAPABILITY`, one of [`io_capability`](crate::io_capability).
    AciGapSetIoCapability = ACI_GAP_SET_IO_CAPABILITY(u8) (())
}
aci! {
    /// `ACI_GAP_SET_AUTHENTICATION_REQUIREMENT`.
    AciGapSetAuthenticationRequirement
        = ACI_GAP_SET_AUTHENTICATION_REQUIREMENT(AuthenticationRequirement) (())
}
aci! {
    /// `ACI_GAP_PASS_KEY_RESP`: the answer to `GAP_PASS_KEY_REQ`.
    AciGapPassKeyResp = ACI_GAP_PASS_KEY_RESP AciGapPassKeyRespParams {
        handle: ConnHandle,
        pass_key: Passkey,
    } (())
}
aci! {
    /// `ACI_GAP_INIT`: adds the GAP service.
    AciGapInit = ACI_GAP_INIT AciGapInitParams {
        roles: GapRoles,
        privacy: Privacy,
        /// The device name's longest value, in bytes.
        device_name_len: u8,
    } (GapHandles)
}
aci! {
    /// `ACI_GAP_SLAVE_SECURITY_REQ`: asks the central to encrypt.
    AciGapSlaveSecurityReq = ACI_GAP_SLAVE_SECURITY_REQ(ConnHandle) (status)
}
aci! {
    /// [`opcode::ACI_GAP_UPDATE_ADV_DATA`].
    AciGapUpdateAdvData<'a> = ACI_GAP_UPDATE_ADV_DATA AciGapUpdateAdvDataParams {
        data: AdStructure<'a>,
    } (())
}
aci! {
    /// [`opcode::ACI_GAP_DELETE_AD_TYPE`], with one of [`ad`](crate::ad).
    AciGapDeleteAdType = ACI_GAP_DELETE_AD_TYPE(u8) (())
}
aci! {
    /// `ACI_GAP_GET_SECURITY_LEVEL`.
    AciGapGetSecurityLevel = ACI_GAP_GET_SECURITY_LEVEL(ConnHandle) (SecurityLevel)
}
aci! {
    /// `ACI_GAP_TERMINATE`: ends a link.
    AciGapTerminate = ACI_GAP_TERMINATE AciGapTerminateParams {
        handle: ConnHandle,
        /// Any but `PairingWithUnitKeyNotSupported`, which ST does not list.
        reason: DisconnectReason,
    } (status)
}
aci! {
    /// `ACI_GAP_CLEAR_SECURITY_DB`: forgets every bond.
    AciGapClearSecurityDb = ACI_GAP_CLEAR_SECURITY_DB (())
}
aci! {
    /// `ACI_GAP_ALLOW_REBOND`: the answer to `GAP_BOND_LOST`.
    AciGapAllowRebond = ACI_GAP_ALLOW_REBOND(ConnHandle) (())
}
aci! {
    /// `ACI_GAP_START_GENERAL_DISCOVERY_PROC`: scans, until `GAP_PROC_COMPLETE`.
    AciGapStartGeneralDiscoveryProc
        = ACI_GAP_START_GENERAL_DISCOVERY_PROC AciGapStartGeneralDiscoveryProcParams {
        scan_interval: Duration,
        scan_window: Duration,
        own_addr: OwnAddress,
        filter_duplicates: bool,
    } (status)
}
aci! {
    /// `ACI_GAP_CREATE_CONNECTION`: connects to a peripheral.
    AciGapCreateConnection = ACI_GAP_CREATE_CONNECTION AciGapCreateConnectionParams {
        scan_interval: Duration,
        scan_window: Duration,
        peer: Address,
        own_addr: OwnAddress,
        conn_interval_min: Duration<1_250>,
        conn_interval_max: Duration<1_250>,
        /// Connection events the peripheral may skip.
        latency: u16,
        supervision_timeout: Duration<10_000>,
        ce_length_min: Duration,
        ce_length_max: Duration,
    } (status)
}
aci! {
    /// `ACI_GAP_TERMINATE_GAP_PROC`: ends one of [`gap_proc`](crate::gap_proc).
    AciGapTerminateGapProc = ACI_GAP_TERMINATE_GAP_PROC(u8) (())
}
aci! {
    /// `ACI_GAP_START_CONNECTION_UPDATE`: as the central, new parameters for a link.
    AciGapStartConnectionUpdate
        = ACI_GAP_START_CONNECTION_UPDATE AciGapStartConnectionUpdateParams {
        handle: ConnHandle,
        conn_interval_min: Duration<1_250>,
        conn_interval_max: Duration<1_250>,
        /// Connection events the peripheral may skip.
        latency: u16,
        supervision_timeout: Duration<10_000>,
        ce_length_min: Duration,
        ce_length_max: Duration,
    } (status)
}
aci! {
    /// `ACI_GAP_NUMERIC_COMPARISON_VALUE_CONFIRM_YESNO`: the answer to
    /// `GAP_NUMERIC_COMPARISON_VALUE`.
    AciGapNumericComparisonConfirm
        = ACI_GAP_NUMERIC_COMPARISON_CONFIRM AciGapNumericComparisonConfirmParams {
        handle: ConnHandle,
        same: bool,
    } (())
}
aci! {
    /// `ACI_GAP_REMOVE_BONDED_DEVICE`: forgets one bond, by its identity address.
    AciGapRemoveBondedDevice = ACI_GAP_REMOVE_BONDED_DEVICE AciGapRemoveBondedDeviceParams {
        peer: Address,
    } (())
}

aci! {
    /// `ACI_GATT_INIT`: adds the GATT service.
    AciGattInit = ACI_GATT_INIT (())
}
aci! {
    /// `ACI_GATT_ADD_SERVICE`.
    AciGattAddService = ACI_GATT_ADD_SERVICE AciGattAddServiceParams {
        uuid: Uuid,
        service_type: ServiceType,
        /// Room for the service's attributes, its declaration among them.
        max_attribute_records: u8,
    } (ServiceHandle)
}
aci! {
    /// `ACI_GATT_ADD_CHAR`.
    AciGattAddChar = ACI_GATT_ADD_CHAR AciGattAddCharParams {
        service: ServiceHandle,
        uuid: Uuid,
        /// The value's longest length, in bytes.
        value_len: u16,
        properties: Properties,
        permissions: Permissions,
        evt_mask: EvtMask,
        /// Within [`enc_key_size`](crate::enc_key_size).
        enc_key_size: u8,
        /// Whether the value's length varies ([`value_length`](crate::value_length)).
        variable_length: bool,
    } (CharHandle)
}
aci! {
    /// `ACI_GATT_ADD_CHAR_DESC`.
    AciGattAddCharDesc<'a> = ACI_GATT_ADD_CHAR_DESC AciGattAddCharDescParams {
        service: ServiceHandle,
        characteristic: CharHandle,
        uuid: Uuid,
        /// The value's longest length, in bytes.
        value_max_len: u8,
        value: Value<'a, 227>,
        permissions: Permissions,
        access: Access,
        evt_mask: EvtMask,
        /// Within [`enc_key_size`](crate::enc_key_size).
        enc_key_size: u8,
        /// Whether the value's length varies ([`value_length`](crate::value_length)).
        variable_length: bool,
    } (DescHandle)
}
aci! {
    /// `ACI_GATT_SET_DESC_VALUE`.
    AciGattSetDescValue<'a> = ACI_GATT_SET_DESC_VALUE AciGattSetDescValueParams {
        service: ServiceHandle,
        characteristic: CharHandle,
        descriptor: DescHandle,
        offset: u16,
        value: Value<'a, 246>,
    } (())
}
aci! {
    /// `ACI_GATT_WRITE_RESP`: the answer to `GATT_WRITE_PERMIT_REQ` or
    /// `GATT_PREPARE_WRITE_PERMIT_REQ`.
    AciGattWriteResp<'a> = ACI_GATT_WRITE_RESP AciGattWriteRespParams {
        handle: ConnHandle,
        attr: u16,
        answer: WriteAnswer,
        /// The request's data.
        value: Value<'a, 248>,
    } (())
}
aci! {
    /// `ACI_GATT_ALLOW_READ`: an answer to `GATT_READ_PERMIT_REQ` or `GATT_READ_MULTI_PERMIT_REQ`,
    /// due within 30 s.
    AciGattAllowRead = ACI_GATT_ALLOW_READ(ConnHandle) (())
}
aci! {
    /// `ACI_GATT_DENY_READ`: a refusal to `GATT_READ_PERMIT_REQ` or `GATT_READ_MULTI_PERMIT_REQ`.
    AciGattDenyRead = ACI_GATT_DENY_READ AciGattDenyReadParams {
        handle: ConnHandle,
        /// The ATT error for the client: 0x08, or 0x80 to 0x9F for an application's.
        error: u8,
    } (())
}
aci! {
    /// `ACI_GATT_UPDATE_CHAR_VALUE`: sets a value, and sends it to every subscribed peer.
    AciGattUpdateCharValue<'a> = ACI_GATT_UPDATE_CHAR_VALUE AciGattUpdateCharValueParams {
        service: ServiceHandle,
        characteristic: CharHandle,
        offset: u8,
        value: Value<'a, 249>,
    } (())
}
aci! {
    /// `ACI_GATT_UPDATE_CHAR_VALUE_EXT` ([`opcode::ACI_GATT_UPDATE_CHAR_VALUE_EXT`]).
    AciGattUpdateCharValueExt<'a>
        = ACI_GATT_UPDATE_CHAR_VALUE_EXT AciGattUpdateCharValueExtParams {
        /// The link to notify.
        handle: ConnHandle,
        service: ServiceHandle,
        characteristic: CharHandle,
        /// One of [`update_type`](crate::update_type).
        update_type: u8,
        /// The whole value's length.
        value_len: u16,
        offset: u16,
        value: Value<'a, 243>,
    } (())
}
aci! {
    /// `ACI_GATT_DISC_ALL_PRIMARY_SERVICES`.
    AciGattDiscAllPrimaryServices = ACI_GATT_DISC_ALL_PRIMARY_SERVICES(ConnHandle) (status)
}
aci! {
    /// `ACI_GATT_DISC_PRIMARY_SERVICE_BY_UUID`.
    AciGattDiscPrimaryServiceByUuid
        = ACI_GATT_DISC_PRIMARY_SERVICE_BY_UUID AciGattDiscPrimaryServiceByUuidParams {
        handle: ConnHandle,
        uuid: Uuid,
    } (status)
}
aci! {
    /// `ACI_GATT_DISC_ALL_CHAR_OF_SERVICE`.
    AciGattDiscAllCharOfService
        = ACI_GATT_DISC_ALL_CHAR_OF_SERVICE AciGattDiscAllCharOfServiceParams {
        handle: ConnHandle,
        start: u16,
        end: u16,
    } (status)
}
aci! {
    /// `ACI_GATT_DISC_ALL_CHAR_DESC`: the descriptors after a characteristic's value.
    AciGattDiscAllCharDesc = ACI_GATT_DISC_ALL_CHAR_DESC AciGattDiscAllCharDescParams {
        handle: ConnHandle,
        /// The characteristic's value.
        value: u16,
        end: u16,
    } (status)
}
aci! {
    /// `ACI_GATT_READ_CHAR_VALUE`.
    AciGattReadCharValue = ACI_GATT_READ_CHAR_VALUE AciGattReadCharValueParams {
        handle: ConnHandle,
        attr: u16,
    } (status)
}
aci! {
    /// `ACI_GATT_WRITE_CHAR_VALUE`.
    AciGattWriteCharValue<'a> = ACI_GATT_WRITE_CHAR_VALUE AciGattWriteCharValueParams {
        handle: ConnHandle,
        attr: u16,
        value: Value<'a, 250>,
    } (status)
}
aci! {
    /// `ACI_GATT_WRITE_CHAR_DESC`.
    AciGattWriteCharDesc<'a> = ACI_GATT_WRITE_CHAR_DESC AciGattWriteCharDescParams {
        handle: ConnHandle,
        attr: u16,
        value: Value<'a, 250>,
    } (status)
}
aci! {
    /// `ACI_GATT_CONFIRM_INDICATION`: the answer to `GATT_INDICATION`.
    AciGattConfirmIndication = ACI_GATT_CONFIRM_INDICATION(ConnHandle) (())
}

aci! {
    /// `ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_REQ`: as the peripheral, asks the central for new
    /// parameters.
    AciL2capConnectionParameterUpdateReq
        = ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_REQ AciL2capConnectionParameterUpdateReqParams {
        handle: ConnHandle,
        conn_interval_min: Duration<1_250>,
        conn_interval_max: Duration<1_250>,
        /// Connection events the peripheral may skip.
        latency: u16,
        supervision_timeout: Duration<10_000>,
    } (status)
}
aci! {
    /// `ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_RESP`: as the central, the answer to
    /// `L2CAP_CONNECTION_UPDATE_REQ`; accepted, the chip updates the link to these parameters.
    AciL2capConnectionParameterUpdateResp
        = ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_RESP AciL2capConnectionParameterUpdateRespParams {
        handle: ConnHandle,
        conn_interval_min: Duration<1_250>,
        conn_interval_max: Duration<1_250>,
        /// Connection events the peripheral may skip.
        latency: u16,
        supervision_timeout: Duration<10_000>,
        ce_length_min: Duration,
        ce_length_max: Duration,
        /// The request's.
        identifier: u8,
        accept: bool,
    } (())
}
