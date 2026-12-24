use crate::{
    AdvData, AttRef, Cccd, ConnHandle, CoreSpecificationVersion, Failure, Instant, LeConnRole, LinkParams, Micros, OpId, Outcome,
    ParamRange, Payload, PeerAddr, ServerAttr, SixDigits, WriteAsk, MAX_LINKS,
};

/// Everything the radio reports; every chip packet becomes exactly one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioEvent {
    /// The chip came up without a start: a restart, with every link, operation and setting gone.
    /// A start's own ready is [`crate::Radio::start`]'s answer and never this event, so one boot
    /// is reported once.
    Ready(ChipInfo),
    /// The chip reset itself: every link is gone and every pending operation with it.
    ChipReset(ResetCause),
    Done(OpId, Result<Outcome, Failure>),
    /// `params` is `None` when the chip reports the link without its timing.
    LinkUp { link: ConnHandle, role: LeConnRole, peer: PeerAddr, params: Option<LinkParams> },
    LinkDown { link: ConnHandle, reason: Reason },
    /// The chip's stack broke off the link's exchanges and may never end what is under way on it.
    LinkBroken { link: ConnHandle },
    /// A parameter update completed, with an error too.
    Params { link: ConnHandle, result: Result<LinkParams, Failure> },
    /// The central answered this peripheral's parameter request, which ends it; an accepted one's
    /// update, if any, follows.
    ParamsAnswered { link: ConnHandle, accepted: bool },
    /// The central never answered this peripheral's parameter request, and the chip gave up
    /// waiting, which ends it as timed out.
    ParamsUnanswered { link: ConnHandle },
    /// Encrypted or not, or the chip's reason it failed to encrypt.
    Encryption { link: ConnHandle, on: Result<bool, Reason> },
    Pairing(PairingEvent),
    /// A central has no bond the chip had keys for; the chip does not say which link.
    BondLost,
    Mtu(ConnHandle, u16),
    /// The largest link-layer payload each way, in octets and in time on air (Core Vol 6 Part B
    /// §4.5.10).
    DataLength { link: ConnHandle, tx: u16, rx: u16, tx_time: Micros, rx_time: Micros },
    /// As the central, the peer asked for new parameters; answer with
    /// [`crate::Op::AnswerParamRequest`].
    PeerParamRequest { link: ConnHandle, range: ParamRange },
    Notification { link: ConnHandle, att: AttRef, data: Payload },
    /// A peer wrote `data` into a local characteristic's value from `offset`; `more` when the
    /// write's next piece follows in another event.
    ServerWrite { link: ConnHandle, attr: ServerAttr, offset: u16, more: bool, data: Payload },
    ServerWriteAsked(WriteAsk),
    /// A peer turned notifications or indications of a local characteristic on or off.
    ServerSubscribe { link: ConnHandle, attr: ServerAttr, cccd: Cccd },
    Report(AdvReport),
    ScanDone,
    /// Events dropped: the core's view may be wrong until a [`Snapshot`].
    EventsLost(Lost),
    Unknown { raw_code: u16 },
}

/// Why [`RadioEvent::EventsLost`] events were lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lost {
    /// The chip said it dropped them.
    Chip,
    /// The driver dropped them.
    Driver,
    /// A packet from the chip that no decoder can read.
    Malformed,
    /// A peer's value too long for a [`Payload`].
    TooLong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChipInfo {
    pub hci_version: CoreSpecificationVersion,
    pub lmp_version: CoreSpecificationVersion,
    pub manufacturer: u16,
    pub firmware: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResetCause {
    PowerOn,
    Watchdog,
    Lockup,
    Brownout,
    Crash,
    /// It came up in its updater rather than its stack, which answers no normal command; only a
    /// reset through its pin brings the stack back.
    Updater,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PairingEvent {
    pub link: ConnHandle,
    pub step: PairingStep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PairingStep {
    /// Show this value and answer with [`crate::Op::ConfirmNumeric`].
    Numeric(SixDigits),
    /// Answer with [`crate::Op::Passkey`].
    PasskeyWanted,
    /// Keys exchanged, or kept ones used again: [`crate::policy::phone::Action::Paired`] tells which.
    Complete,
    /// With the peer's reason, when the chip gives one.
    Failed(Option<Reason>),
    TimedOut,
    /// Encryption failed: this device no longer holds the key the peer offered, so the peer must
    /// forget it before they can pair again.
    LocalKeyMissing,
    /// Encryption failed: the peer no longer holds this device's key, so it has lost its bond.
    PeerKeyMissing,
}

/// The code a chip gives for a failure: HCI's (Core Vol 1 Part F) for a link or its encryption,
/// SMP's (Vol 3 Part H §3.5.5) for a pairing, and the chip's own beyond them.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Reason(pub u8);

impl Reason {
    pub const HARDWARE_FAILURE: Self = Self(0x03);
    pub const PIN_OR_KEY_MISSING: Self = Self(0x06);
    pub const CONN_TIMEOUT: Self = Self(0x08);
    pub const REMOTE_USER_TERMINATED_CONN: Self = Self(0x13);
    pub const CONN_TERMINATED_BY_LOCAL_HOST: Self = Self(0x16);
    pub const INSTANT_PASSED: Self = Self(0x28);
    pub const CONN_TERMINATED_DUE_TO_MIC_FAILURE: Self = Self(0x3D);
    pub const CONN_FAILED_SYNCHRONIZATION_TIMEOUT: Self = Self(0x3E);
}

impl core::fmt::Debug for Reason {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Reason({:#04x})", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdvReport {
    pub peer: PeerAddr,
    pub rssi: i8,
    pub connectable: bool,
    pub scan_response: bool,
    pub data: AdvData,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LinkStatus {
    pub link: ConnHandle,
    pub role: LeConnRole,
    pub peer: PeerAddr,
    /// Whether the link is encrypted, from chips that report it.
    pub encrypted: Option<bool>,
}

/// The chip's time base and the longest slot free in it, from chips that report it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Anchor {
    pub period: Micros,
    pub max_free_slot: Micros,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Snapshot {
    pub at: Instant,
    pub links: [Option<LinkStatus>; MAX_LINKS],
    pub advertising: bool,
    pub scanning: bool,
    pub initiating: bool,
    pub anchor: Option<Anchor>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fault {
    /// No answer within the driver's deadline.
    Silent,
    Refused(Failure),
    /// The transport to the chip failed.
    Bus,
}
