use crate::{
    AdvParams, AttRef, BluetoothUuid, CharRef, ConnHandle, ConnParams, DisconnectReason, LinkParams, Payload, PeerAddr, SchedKind, ScanParams,
    ServerAttr, ServiceRef,
};

/// Six decimal digits, 0 to 999999: a passkey (Core Vol 3 Part H 2.3.5.3), or the number a numeric
/// comparison shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SixDigits(u32);

impl SixDigits {
    /// The six least significant digits of `n` (Core Vol 3 Part H 2.2.9).
    #[must_use]
    pub const fn from_low_digits(n: u32) -> Self {
        Self(n % 1_000_000)
    }

    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    #[must_use]
    pub const fn digits(self) -> Digits {
        let mut out = [b'0'; 6];
        let (mut n, mut i) = (self.0, 6);
        while i > 0 {
            i -= 1;
            #[allow(clippy::cast_possible_truncation, reason = "one decimal digit")]
            let d = (n % 10) as u8;
            out[i] = b'0' + d;
            n /= 10;
        }
        Digits(out)
    }
}

/// [`SixDigits`] as shown: six ASCII digits, leading zeros kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Digits([u8; 6]);

impl Digits {
    #[must_use]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.0).unwrap_or("")
    }
}

impl core::fmt::Display for SixDigits {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.digits().as_str())
    }
}

/// One thing the core asks of the radio, ending in [`crate::RadioEvent::Done`] or in the typed
/// event [`OpKind::ends_with_event`] names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// `None` stops advertising.
    Advertise(Option<AdvParams>),
    /// `None` stops a scan early.
    Scan(Option<ScanParams>),
    Connect(PeerAddr, ConnParams),
    CancelConnect,
    Disconnect(ConnHandle, DisconnectReason),
    /// As the central, a link-layer update; as the peripheral, a request to the central, ended by
    /// its answer: [`crate::RadioEvent::Done`] for an acceptance, which a central that changes
    /// nothing follows with no update.
    UpdateParams(ConnHandle, ConnParams),
    /// As the central, answer a peer's [`crate::RadioEvent::PeerParamRequest`]: accepted with
    /// the link's own parameters, so nothing changes, or refused (`None`).
    AnswerParamRequest(ConnHandle, Option<LinkParams>),
    RequestSecurity(ConnHandle),
    /// Let a peer whose bond the chip lost pair again.
    AllowRebond(ConnHandle),
    ConfirmNumeric(ConnHandle, bool),
    Passkey(ConnHandle, SixDigits),
    Discover(ConnHandle, DiscoverWhat),
    Read(ConnHandle, AttRef),
    Write(ConnHandle, AttRef, Payload),
    Subscribe(ConnHandle, CharRef, Cccd),
    Notify(ConnHandle, ServerAttr, Payload),
    AnswerWrite(WriteAsk, WriteAnswer),
    Bonds(BondOp),
}

/// A peer's write of `data` into a [`crate::Check::Before`] characteristic's value, waiting on
/// the firmware's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteAsk {
    pub link: ConnHandle,
    pub attr: ServerAttr,
    pub at: WriteAt,
    pub data: Payload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WriteAt {
    /// The whole value, landing once taken.
    Value,
    /// A piece of a long write, landing only if the peer executes its queue.
    Queued,
}

impl WriteAsk {
    #[must_use]
    pub const fn answer(self, answer: WriteAnswer) -> Op {
        Op::AnswerWrite(self, answer)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WriteAnswer {
    Take,
    /// With the ATT error (Core Vol 3 Part F 3.4.1.1) a write request is answered with.
    Refuse(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpKind {
    Advertise,
    Scan,
    Connect,
    CancelConnect,
    Disconnect,
    UpdateParams,
    AnswerParamRequest,
    RequestSecurity,
    AllowRebond,
    ConfirmNumeric,
    Passkey,
    Discover,
    Read,
    Write,
    Subscribe,
    Notify,
    AnswerWrite,
    Bonds,
}

impl Op {
    #[must_use]
    pub const fn kind(&self) -> OpKind {
        match self {
            Op::Advertise(_) => OpKind::Advertise,
            Op::Scan(_) => OpKind::Scan,
            Op::Connect(..) => OpKind::Connect,
            Op::CancelConnect => OpKind::CancelConnect,
            Op::Disconnect(..) => OpKind::Disconnect,
            Op::UpdateParams(..) => OpKind::UpdateParams,
            Op::AnswerParamRequest(..) => OpKind::AnswerParamRequest,
            Op::RequestSecurity(_) => OpKind::RequestSecurity,
            Op::AllowRebond(_) => OpKind::AllowRebond,
            Op::ConfirmNumeric(..) => OpKind::ConfirmNumeric,
            Op::Passkey(..) => OpKind::Passkey,
            Op::Discover(..) => OpKind::Discover,
            Op::Read(..) => OpKind::Read,
            Op::Write(..) => OpKind::Write,
            Op::Subscribe(..) => OpKind::Subscribe,
            Op::Notify(..) => OpKind::Notify,
            Op::AnswerWrite(..) => OpKind::AnswerWrite,
            Op::Bonds(_) => OpKind::Bonds,
        }
    }

    /// The link the operation acts on, if it acts on one.
    #[must_use]
    pub const fn link(&self) -> Option<ConnHandle> {
        match *self {
            Op::Disconnect(l, _)
            | Op::UpdateParams(l, _)
            | Op::AnswerParamRequest(l, _)
            | Op::RequestSecurity(l)
            | Op::AllowRebond(l)
            | Op::ConfirmNumeric(l, _)
            | Op::Passkey(l, _)
            | Op::Discover(l, _)
            | Op::Read(l, _)
            | Op::Write(l, _, _)
            | Op::Subscribe(l, _, _)
            | Op::Notify(l, _, _)
            | Op::AnswerWrite(WriteAsk { link: l, .. }, _) => Some(l),
            Op::Advertise(_) | Op::Scan(_) | Op::Connect(..) | Op::CancelConnect | Op::Bonds(_) => None,
        }
    }
}

impl OpKind {
    /// Kinds whose success is the typed event rather than `Done`: `Connect` ends in
    /// `LinkUp`, `Disconnect` in `LinkDown`, `UpdateParams` in `Params` (or, as the peripheral, in
    /// the central's answer, [`Op::UpdateParams`]), `RequestSecurity` in `Encryption` or a pairing
    /// step; a failure of any of them is still `Done` with an error.
    #[must_use]
    pub const fn ends_with_event(self) -> bool {
        matches!(self, OpKind::Connect | OpKind::Disconnect | OpKind::UpdateParams | OpKind::RequestSecurity)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiscoverWhat {
    /// A primary service by UUID: [`Outcome::Service`].
    Service(BluetoothUuid),
    /// A characteristic within a service, with its configuration descriptor if the chip finds
    /// that in the same procedure: [`Outcome::Characteristic`].
    Characteristic(ServiceRef, BluetoothUuid),
    /// A characteristic's configuration descriptor, between its value and the next declaration
    /// in its service: [`Outcome::Characteristic`] with it.
    Cccd(ServiceRef, CharRef),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cccd {
    Off,
    Notify,
    Indicate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BondOp {
    /// [`Outcome::Bonds`] counts them.
    List,
    Forget(PeerAddr),
    ForgetAll,
    /// The bonds as they stand made the centrals [`crate::Admits::Bonded`] advertising takes, in
    /// place of those it took before.
    Admit,
    /// Those centrals taken from the private addresses their keys resolve too, each still taken
    /// from its identity address.
    Resolve,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "no allocation: a value travels inline")]
pub enum Outcome {
    Done,
    /// `None`: the peer has no such service.
    Service(Option<ServiceRef>),
    /// `None`: the service has no such characteristic.
    Characteristic(Option<CharRef>),
    Value(Payload),
    Bonds(u8),
}

/// A refusal or failure, chip codes left behind in the driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Failure {
    pub kind: FailureKind,
    /// The chip's own code, for logs and counters only.
    pub native: u16,
}

/// What [`crate::Radio::submit`] returns when the chip will not start an operation.
pub type Refusal = Failure;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FailureKind {
    /// The chip's scheduler would not fit it.
    Schedule(SchedKind),
    /// Not allowed in the chip's current mode, as advertising while initiating.
    ModeExclusion,
    /// The chip answered that it is busy.
    Busy,
    /// The chip never took the command: not sent, or it restarted first.
    NotTaken,
    NotConnected,
    PeerRejected,
    NoResources,
    /// No outcome by the driver's deadline.
    Timeout,
    /// Refused on this link until it goes, as a security request or a parameter ask after the
    /// chip's timeout of one there (HARDWARE.md): no outcome follows.
    Spent,
    /// The link failed as it was being set up (HCI 0x3E).
    NotEstablished,
    Unknown,
}
