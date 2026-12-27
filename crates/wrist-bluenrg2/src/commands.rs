//! The core's operations as BlueNRG-2 commands.

use bluenrg2::{ad, adv_filter_policy, adv_type, bonded_devices, filter_duplicates, gap_proc, opcode, uuid_type, AddrKind, Address};
use wrist_ble::bt_hci::cmd::le::{LeSetAddrResolutionEnable, LeSetPrivacyMode};
use wrist_ble::bt_hci::cmd::Cmd as _;
use wrist_ble::bt_hci::param::PrivacyMode;
use wrist_ble::{Admits, AdvParams, BluetoothUuid, BondOp, Cccd, ConnHandle, DisconnectReason, DiscoverWhat, LeConnRole, Op, OpKind, ScanDuty};

use crate::bonds::Listing;
use crate::events::Translator;
use crate::gatt::{self, Handles};

/// The scan an initiation runs while it looks for its peer.
const CONNECT_SCAN: ScanDuty = ScanDuty::new(80, 40).unwrap();

/// Where the peer's address is in `ACI_GAP_CREATE_CONNECTION`'s parameters.
pub const CONNECT_PEER: core::ops::Range<usize> = 5..11;

/// The central's pairing request: handle, force rebond (ST's `bluenrg1_gap_aci.h`).
pub const ACI_GAP_SEND_PAIRING_REQ: u16 = 0xFC9F;

/// Connectable advertising with no data, so no name until [`data_on_air`] adds it: interval min
/// and max, own address type, filter policy (ST's `bluenrg1_gap_aci.h`). `ACI_GAP_SET_DISCOVERABLE` refuses a filter
/// (HARDWARE.md).
pub const ACI_GAP_SET_UNDIRECTED_CONNECTABLE: u16 = 0xFC8C;

/// Connectable advertising directed to one central, with no data: own address type, advertising
/// type, the central's address type and address, interval min and max (ST's
/// `bluenrg1_gap_aci.h`). Beside a link to that central it ends the link (HARDWARE.md).
pub const ACI_GAP_SET_DIRECT_CONNECTABLE: u16 = 0xFC84;

/// Directed advertising at the interval asked, with no end of its own (Core Vol 4 Part E §7.8.5).
const LOW_DUTY_DIRECTED: u8 = 0x04;

/// Advertising data added to what the chip advertises, or put in place of the same AD type's:
/// its length, then the data (ST's `bluenrg1_gap_aci.h`).
pub const ACI_GAP_UPDATE_ADV_DATA: u16 = 0xFC8E;

const SERVICE_AD_LEN: u8 = 17;

/// The sync service's UUID as AD data: an incomplete list, since the console's 128-bit UUID goes
/// unlisted.
const SERVICE_AD: [u8; SERVICE_AD_LEN as usize] = {
    let uuid = wrist_sync_proto::SERVICE.to_le_bytes();
    let mut ad = [ad::UUID128_INCOMPLETE; SERVICE_AD_LEN as usize];
    let mut i = 0;
    while i < uuid.len() {
        ad[i + 1] = uuid[i];
        i += 1;
    }
    ad
};

/// A complete local name that fits the chip's advertisement beside its flags, TX power (PM0257
/// Table 43) and the sync service's UUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name<'a>(&'a [u8]);

impl<'a> Name<'a> {
    pub const NONE: Name<'static> = Name(&[]);

    /// `None` for a name longer than [`MAX_NAME`].
    #[must_use]
    pub const fn new(name: &'a [u8]) -> Option<Self> {
        if name.len() <= MAX_NAME { Some(Self(name)) } else { None }
    }

    #[must_use]
    pub const fn as_bytes(self) -> &'a [u8] {
        self.0
    }

    /// The name as the complete local name, then the sync service's UUID, as AD structures; how
    /// many of the bytes they take.
    #[allow(clippy::cast_possible_truncation, reason = "at most MAX_NAME")]
    fn ad(self) -> ([u8; AD_ROOM], usize) {
        let mut ad = [0; AD_ROOM];
        let n = self.0.len();
        ad[..2].copy_from_slice(&[n as u8 + 1, ad::NAME_COMPLETE]);
        ad[2..2 + n].copy_from_slice(self.0);
        ad[2 + n] = SERVICE_AD_LEN;
        let end = 3 + n + SERVICE_AD.len();
        ad[3 + n..end].copy_from_slice(&SERVICE_AD);
        (ad, end)
    }
}

/// The advertisement's 31 bytes less the chip's flags and TX power (PM0257 Table 43).
const AD_ROOM: usize = 31 - 3 - 3;

/// The command that puts `name` and the sync service's UUID on air, after advertising that
/// carries neither.
#[must_use]
pub fn data_on_air(name: Name) -> Command {
    let (ad, len) = name.ad();
    #[allow(clippy::cast_possible_truncation, reason = "at most AD_ROOM")]
    let Some(c) = Command::new(ACI_GAP_UPDATE_ADV_DATA, &[&[len as u8], &ad[..len]]) else { unreachable!() };
    c
}

/// Scan and connection requests taken only from the whitelist (Core Vol 4 Part E §7.8.5).
const WHITELIST_ONLY: u8 = 0x03;

/// The bonded centrals' addresses put in the chip's whitelist; no parameters (ST's
/// `bluenrg1_gap_aci.h`).
pub const ACI_GAP_CONFIGURE_WHITELIST: u16 = 0xFC92;

/// Bonded centrals put in the chip's resolving list with the keys it keeps of them: how many, each
/// one's identity address type and address, then 1 to clear the list first (ST's
/// `bluenrg1_gap_aci.h`).
pub const ACI_GAP_ADD_DEVICES_TO_RESOLVING_LIST: u16 = 0xFCA9;

/// The commands that carry out [`BondOp::Resolve`] for `bonds`, each with its name for the console,
/// to be sent in order while each is accepted.
pub fn resolving(bonds: &Listing) -> impl Iterator<Item = (&'static str, Command)> + '_ {
    let enable = |on: bool| Command::fixed(RESOLVE, [u8::from(on)]);
    let list = Command::new(ACI_GAP_ADD_DEVICES_TO_RESOLVING_LIST, &[bonds.params(), &[1]]).map(|c| ("list", c));
    // In network privacy mode a listed central's identity address is refused (Core Vol 6 Part B §4.7).
    let mode = |bond: Address| {
        let mut p = [PrivacyMode::Device as u8; 8];
        p[0] = bond.kind.as_raw();
        p[1..7].copy_from_slice(bond.addr.raw());
        ("mode", Command::fixed(LeSetPrivacyMode::OPCODE.to_raw(), p))
    };
    // Off until the last, so that a list left half made is not used.
    [("off", enable(false))].into_iter().chain(list).chain(bonded_devices(bonds.params()).map(mode)).chain([("on", enable(true))])
}

/// Whether `opcode` is one of [`resolving`]'s.
#[must_use]
pub fn resolves(opcode: u16) -> bool {
    [RESOLVE, ACI_GAP_ADD_DEVICES_TO_RESOLVING_LIST, LeSetPrivacyMode::OPCODE.to_raw()].contains(&opcode)
}

const RESOLVE: u16 = LeSetAddrResolutionEnable::OPCODE.to_raw();

/// The longest [`Name`].
pub const MAX_NAME: usize = AD_ROOM - (1 + SERVICE_AD_LEN as usize) - 2;

/// The longest parameters a command carries: their length is one byte (Core Vol 4 Part E §5.4.1).
pub const MAX_PARAMS: usize = 255;

/// A driver command that carries out one of the core's operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Carrier {
    Advertise,
    AdvertiseToBonded,
    AdvertiseToOne,
    StopAdvertising,
    Scan,
    EndScan,
    Connect,
    CancelConnect,
    Disconnect,
    AskParams,
    SetParams,
    AnswerParams,
    AskSecurity,
    Pair,
    AllowRebond,
    Confirm,
    Passkey,
    DiscoverService,
    DiscoverCharacteristics,
    DiscoverDescriptors,
    Subscribe,
    Read,
    Write,
    AdmitBonds,
    ResolveBonds,
}

impl Carrier {
    pub const ALL: [Self; 25] = [
        Self::Advertise,
        Self::AdvertiseToBonded,
        Self::AdvertiseToOne,
        Self::StopAdvertising,
        Self::Scan,
        Self::EndScan,
        Self::Connect,
        Self::CancelConnect,
        Self::Disconnect,
        Self::AskParams,
        Self::SetParams,
        Self::AnswerParams,
        Self::AskSecurity,
        Self::Pair,
        Self::AllowRebond,
        Self::Confirm,
        Self::Passkey,
        Self::DiscoverService,
        Self::DiscoverCharacteristics,
        Self::DiscoverDescriptors,
        Self::Subscribe,
        Self::Read,
        Self::Write,
        Self::AdmitBonds,
        Self::ResolveBonds,
    ];

    /// The command's opcode, and the procedure its first parameter names where the opcode ends
    /// either of two.
    #[must_use]
    pub const fn opcode(self) -> (u16, Option<u8>) {
        match self {
            Self::Advertise => (opcode::ACI_GAP_SET_DISCOVERABLE, None),
            Self::AdvertiseToBonded => (ACI_GAP_SET_UNDIRECTED_CONNECTABLE, None),
            Self::AdvertiseToOne => (ACI_GAP_SET_DIRECT_CONNECTABLE, None),
            Self::StopAdvertising => (opcode::ACI_GAP_SET_NON_DISCOVERABLE, None),
            Self::Scan => (opcode::ACI_GAP_START_GENERAL_DISCOVERY_PROC, None),
            Self::EndScan => (opcode::ACI_GAP_TERMINATE_GAP_PROC, Some(gap_proc::GENERAL_DISCOVERY)),
            Self::Connect => (opcode::ACI_GAP_CREATE_CONNECTION, None),
            Self::CancelConnect => (opcode::ACI_GAP_TERMINATE_GAP_PROC, Some(gap_proc::DIRECT_CONNECTION)),
            Self::Disconnect => (opcode::ACI_GAP_TERMINATE, None),
            Self::AskParams => (opcode::ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_REQ, None),
            Self::SetParams => (opcode::ACI_GAP_START_CONNECTION_UPDATE, None),
            Self::AnswerParams => (opcode::ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_RESP, None),
            Self::AskSecurity => (opcode::ACI_GAP_SLAVE_SECURITY_REQ, None),
            Self::Pair => (ACI_GAP_SEND_PAIRING_REQ, None),
            Self::AllowRebond => (opcode::ACI_GAP_ALLOW_REBOND, None),
            Self::Confirm => (opcode::ACI_GAP_NUMERIC_COMPARISON_CONFIRM, None),
            Self::Passkey => (opcode::ACI_GAP_PASS_KEY_RESP, None),
            Self::DiscoverService => (opcode::ACI_GATT_DISC_PRIMARY_SERVICE_BY_UUID, None),
            Self::DiscoverCharacteristics => (opcode::ACI_GATT_DISC_ALL_CHAR_OF_SERVICE, None),
            Self::DiscoverDescriptors => (opcode::ACI_GATT_DISC_ALL_CHAR_DESC, None),
            Self::Subscribe => (opcode::ACI_GATT_WRITE_CHAR_DESC, None),
            Self::Read => (opcode::ACI_GATT_READ_CHAR_VALUE, None),
            Self::Write => (opcode::ACI_GATT_WRITE_CHAR_VALUE, None),
            Self::AdmitBonds => (ACI_GAP_CONFIGURE_WHITELIST, None),
            Self::ResolveBonds => (RESOLVE, Some(1)),
        }
    }

    #[must_use]
    pub const fn kind(self) -> OpKind {
        match self {
            Self::Advertise | Self::AdvertiseToBonded | Self::AdvertiseToOne | Self::StopAdvertising => OpKind::Advertise,
            Self::Scan | Self::EndScan => OpKind::Scan,
            Self::Connect => OpKind::Connect,
            Self::CancelConnect => OpKind::CancelConnect,
            Self::Disconnect => OpKind::Disconnect,
            Self::AskParams | Self::SetParams => OpKind::UpdateParams,
            Self::AnswerParams => OpKind::AnswerParamRequest,
            Self::AskSecurity | Self::Pair => OpKind::RequestSecurity,
            Self::AllowRebond => OpKind::AllowRebond,
            Self::Confirm => OpKind::ConfirmNumeric,
            Self::Passkey => OpKind::Passkey,
            Self::DiscoverService | Self::DiscoverCharacteristics | Self::DiscoverDescriptors => OpKind::Discover,
            Self::Subscribe => OpKind::Subscribe,
            Self::Read => OpKind::Read,
            Self::Write => OpKind::Write,
            Self::AdmitBonds | Self::ResolveBonds => OpKind::Bonds,
        }
    }

    /// What the command does, in words.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Advertise | Self::AdvertiseToBonded | Self::AdvertiseToOne => "advertise",
            Self::StopAdvertising => "stop advertising",
            Self::Scan => "scan",
            Self::EndScan => "end the scan",
            Self::Connect => "connect",
            Self::CancelConnect => "cancel the connection",
            Self::Disconnect => "disconnect",
            Self::AskParams => "ask the central for parameters",
            Self::SetParams => "set a peripheral's parameters",
            Self::AnswerParams => "answer a peripheral's parameter request",
            Self::AskSecurity => "ask the central to pair",
            Self::Pair => "ask a peripheral to pair",
            Self::AllowRebond => "allow a rebond",
            Self::Confirm => "answer the comparison",
            Self::Passkey => "answer with a passkey",
            Self::DiscoverService => "discover a service",
            Self::DiscoverCharacteristics => "discover a service's characteristics",
            Self::DiscoverDescriptors => "discover a characteristic's descriptors",
            Self::Subscribe => "subscribe",
            Self::Read => "read",
            Self::Write => "write",
            Self::AdmitBonds => "take the bonded centrals",
            Self::ResolveBonds => "resolve the bonded centrals",
        }
    }

    /// The carrier of the command `opcode` with `params`; `None` for a command that carries out
    /// none of the core's operations.
    #[must_use]
    pub fn of(opcode: u16, params: &[u8]) -> Option<Self> {
        Self::ALL.into_iter().find(|c| {
            let (code, procedure) = c.opcode();
            code == opcode && procedure.is_none_or(|p| params.first() == Some(&p))
        })
    }

    /// Whether the chip's reply to `opcode`, which carries no parameters, answers a carrier.
    #[must_use]
    pub fn replies(opcode: u16) -> bool {
        Self::ALL.into_iter().any(|c| c.opcode().0 == opcode)
    }
}

mod carried {
    use super::{Carrier, Command};

    /// A command a [`Carrier`] built.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Carried(Command);

    impl Carrier {
        /// The command with `parts` as its parameters, after the procedure it names.
        pub(super) fn command(self, parts: &[&[u8]]) -> Option<Carried> {
            let (code, procedure) = self.opcode();
            parts.iter().try_fold(Command::new(code, &[procedure.as_slice()])?, |c, part| c.then(part)).map(Carried)
        }
    }

    impl core::ops::Deref for Carried {
        type Target = Command;

        fn deref(&self) -> &Command {
            &self.0
        }
    }

    impl From<Carried> for Command {
        fn from(c: Carried) -> Self {
            c.0
        }
    }
}

pub use carried::Carried;

/// One command: its opcode and its parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    pub opcode: u16,
    params: [u8; MAX_PARAMS],
    len: usize,
}

impl Command {
    #[must_use]
    pub fn params(&self) -> &[u8] {
        &self.params[..self.len]
    }

    /// A command whose parameters fit by their length alone.
    pub(crate) fn fixed<const N: usize>(opcode: u16, params: [u8; N]) -> Self {
        const { assert!(N <= MAX_PARAMS) };
        let mut c = Self { opcode, params: [0; MAX_PARAMS], len: N };
        c.params[..N].copy_from_slice(&params);
        c
    }

    pub(crate) fn new(opcode: u16, parts: &[&[u8]]) -> Option<Self> {
        let c = Self { opcode, params: [0; MAX_PARAMS], len: 0 };
        parts.iter().try_fold(c, |c, part| c.then(part))
    }

    /// The command with `part` after its parameters; `None` past [`MAX_PARAMS`].
    fn then(mut self, part: &[u8]) -> Option<Self> {
        let end = self.len.checked_add(part.len()).filter(|&e| e <= MAX_PARAMS)?;
        self.params[self.len..end].copy_from_slice(part);
        self.len = end;
        Some(self)
    }
}

/// The command that carries `op` out, the watch advertising as `name` (the complete local name),
/// holding each link in the role `role` gives it and serving `server`. `None` for an operation no
/// command here carries out: [`central`]'s, and advertising that
/// takes no connection; for a notification of a
/// characteristic `server` lacks, or of a value longer than [`gatt::NOTIFY_MAX_VALUE`]; and for a
/// disconnect reason ST does not list.
pub fn command(op: &Op, name: Name, role: impl Fn(ConnHandle) -> Option<LeConnRole>, server: Option<&Handles>) -> Option<Command> {
    match op {
        Op::Notify(l, attr, value) => {
            let (service, declaration) = server?.get(*attr)?;
            gatt::notify(*l, service, declaration, value.as_slice())
        }
        Op::AnswerWrite(ask, answer) => {
            gatt::answer_write(ask.link, server?.value(ask.attr)?, ask.data.as_slice(), *answer)
        }
        _ => carried(op, name, role).map(Command::from),
    }
}

/// [`command`] for an operation a [`Carrier`] carries out.
fn carried(op: &Op, name: Name, role: impl Fn(ConnHandle) -> Option<LeConnRole>) -> Option<Carried> {
    let h = |l: &ConnHandle| l.raw().to_le_bytes();
    match op {
        Op::Advertise(Some(p)) if p.filters() => Carrier::AdvertiseToBonded.command(
            &[&p.interval.min().as_u16().to_le_bytes(), &p.interval.max().as_u16().to_le_bytes(), &[AddrKind::RANDOM.as_raw(), WHITELIST_ONLY]],
        ),
        Op::Advertise(Some(AdvParams { interval, admits: Some(Admits::One(to)) })) => Carrier::AdvertiseToOne.command(
            &[
                &[AddrKind::RANDOM.as_raw(), LOW_DUTY_DIRECTED, to.kind.as_raw()],
                to.addr.raw(),
                &interval.min().as_u16().to_le_bytes(),
                &interval.max().as_u16().to_le_bytes(),
            ],
        ),
        Op::Bonds(BondOp::Admit) => Carrier::AdmitBonds.command(&[]),
        // The last of [`resolving`]'s.
        Op::Bonds(BondOp::Resolve) => Carrier::ResolveBonds.command(&[]),
        Op::Advertise(Some(p)) if p.connectable() => {
            let (ad, len) = name.ad();
            // Interval min and max, own address type, filter policy, the name, then the service
            // UUIDs, no slave connection interval.
            Carrier::Advertise.command(
                &[
                    &[adv_type::ADV_IND],
                    &p.interval.min().as_u16().to_le_bytes(),
                    &p.interval.max().as_u16().to_le_bytes(),
                    &[AddrKind::RANDOM.as_raw(), adv_filter_policy::NO_FILTER],
                    &ad[..len],
                    &[0, 0, 0, 0],
                ],
            )
        }
        Op::Advertise(None) => Carrier::StopAdvertising.command(&[]),
        Op::UpdateParams(l, p) if role(*l) == Some(LeConnRole::Peripheral) => Carrier::AskParams.command(
            &[
                &h(l),
                &p.interval_min().as_u16().to_le_bytes(),
                &p.interval_max().as_u16().to_le_bytes(),
                &p.latency().to_le_bytes(),
                &p.timeout().as_u16().to_le_bytes(),
            ],
        ),
        // `ce_len` as both the least and the most.
        Op::UpdateParams(l, p) if role(*l) == Some(LeConnRole::Central) => Carrier::SetParams.command(
            &[
                &h(l),
                &p.interval_min().as_u16().to_le_bytes(),
                &p.interval_max().as_u16().to_le_bytes(),
                &p.latency().to_le_bytes(),
                &p.timeout().as_u16().to_le_bytes(),
                &p.ce_len().as_u16().to_le_bytes(),
                &p.ce_len().as_u16().to_le_bytes(),
            ],
        ),
        Op::RequestSecurity(l) => Carrier::AskSecurity.command(&[&h(l)]),
        Op::AllowRebond(l) => Carrier::AllowRebond.command(&[&h(l)]),
        Op::ConfirmNumeric(l, yes) => Carrier::Confirm.command(&[&h(l), &[u8::from(*yes)]]),
        Op::Passkey(l, key) => Carrier::Passkey.command(&[&h(l), &key.get().to_le_bytes()]),
        // ST doesn't list 0x29 for `ACI_GAP_TERMINATE`, a BR/EDR reason no link here ends with.
        Op::Disconnect(_, DisconnectReason::PairingWithUnitKeyNotSupported) => None,
        Op::Disconnect(l, reason) => Carrier::Disconnect.command(&[&h(l), &[*reason as u8]]),
        _ => None,
    }
}

/// The command that carries `op` out, with the roles and the peers' requests `t` has seen: a
/// central's operation by [`central`], any other by [`command`], a link of a role unseen, as one
/// a resync found, held as the peripheral.
#[must_use]
pub fn command_for(op: &Op, name: Name, t: &Translator) -> Option<Command> {
    central(op, t).map(Command::from).or_else(|| command(op, name, |l| t.role(l).or(Some(LeConnRole::Peripheral)), t.server()))
}

/// The command for an operation only a central sends; `None` for any other, for one on a
/// link not held as central, and for an answer to no request.
#[must_use]
pub fn central(op: &Op, t: &Translator) -> Option<Carried> {
    let handle = |l: &ConnHandle| l.raw().to_le_bytes();
    let central = |l: &ConnHandle| t.role(*l) == Some(LeConnRole::Central);
    match op {
        Op::Connect(peer, p) => Carrier::Connect.command(
            &[
                &CONNECT_SCAN.interval().as_u16().to_le_bytes(),
                &CONNECT_SCAN.window().as_u16().to_le_bytes(),
                &[peer.kind.as_raw()],
                peer.addr.raw(),
                // Own address type (`bonds::static_random_address`).
                &[AddrKind::RANDOM.as_raw()],
                &p.interval_min().as_u16().to_le_bytes(),
                &p.interval_max().as_u16().to_le_bytes(),
                &p.latency().to_le_bytes(),
                &p.timeout().as_u16().to_le_bytes(),
                &p.ce_len().as_u16().to_le_bytes(),
                &p.ce_len().as_u16().to_le_bytes(),
            ],
        ),
        Op::CancelConnect => Carrier::CancelConnect.command(&[]),
        // Own address type (`bonds::static_random_address`).
        Op::Scan(Some(p)) => Carrier::Scan.command(
            &[&p.duty.interval().as_u16().to_le_bytes(), &p.duty.window().as_u16().to_le_bytes(), &[AddrKind::RANDOM.as_raw(), filter_duplicates::ENABLED]],
        ),
        Op::Scan(None) => Carrier::EndScan.command(&[]),
        Op::RequestSecurity(l) if central(l) => Carrier::Pair.command(&[&handle(l), &[0]]),
        // Accepted, the chip updates the link to the parameters given: the link's own.
        Op::AnswerParamRequest(l, kept) => {
            let r = t.request(*l)?;
            let (min, max, latency, timeout) = match kept {
                Some(p) => (p.interval, p.interval, p.latency, p.timeout),
                None => (r.range.interval_min, r.range.interval_max, r.range.latency, r.range.timeout),
            };
            Carrier::AnswerParams.command(
                &[
                    &handle(l),
                    &min.as_u16().to_le_bytes(),
                    &max.as_u16().to_le_bytes(),
                    &latency.to_le_bytes(),
                    &timeout.as_u16().to_le_bytes(),
                    // CE length, least and most.
                    &[0, 0, 0, 0],
                    &[r.identifier, u8::from(kept.is_some())],
                ],
            )
        }
        Op::Discover(l, DiscoverWhat::Service(uuid)) if central(l) => {
            let (kind, bytes, n) = uuid_bytes(uuid);
            Carrier::DiscoverService.command(&[&handle(l), &[kind], &bytes[..n]])
        }
        Op::Discover(l, DiscoverWhat::Characteristic(s, _)) if central(l) => {
            Carrier::DiscoverCharacteristics.command(&[&handle(l), &s.start.0.to_le_bytes(), &s.end.0.to_le_bytes()])
        }
        Op::Discover(l, DiscoverWhat::Cccd(s, c)) if central(l) => {
            Carrier::DiscoverDescriptors.command(&[&handle(l), &c.value.0.to_le_bytes(), &s.end.0.to_le_bytes()])
        }
        Op::Subscribe(l, c, cccd) if central(l) => {
            let value: u16 = match cccd {
                Cccd::Off => 0,
                Cccd::Notify => 1,
                Cccd::Indicate => 2,
            };
            Carrier::Subscribe.command(&[&handle(l), &c.cccd?.0.to_le_bytes(), &[2], &value.to_le_bytes()])
        }
        Op::Read(l, a) if central(l) => Carrier::Read.command(&[&handle(l), &a.0.to_le_bytes()]),
        Op::Write(l, a, value) if central(l) => {
            let len = u8::try_from(value.as_slice().len()).ok()?;
            Carrier::Write.command(&[&handle(l), &a.0.to_le_bytes(), &[len], value.as_slice()])
        }
        _ => None,
    }
}

/// The chip's UUID type and the bytes, little-endian; a 32-bit UUID goes as its 128 bits.
fn uuid_bytes(u: &BluetoothUuid) -> (u8, [u8; 16], usize) {
    match u {
        BluetoothUuid::Uuid16(_) => {
            let mut b = [0; 16];
            b[..2].copy_from_slice(u.as_le_slice());
            (uuid_type::U16, b, 2)
        }
        _ => (uuid_type::U128, u.to_u128().to_le_bytes(), 16),
    }
}
