#![no_std]

//! Bluetooth without a radio: the boundary a chip driver implements above GAP and GATT, the core
//! that decides over it ([`policy`]), and sensor profiles as bytes ([`profiles`]).

pub mod conformance;
mod event;
mod gatt;
mod op;
pub mod policy;
pub mod profiles;
mod schedule;
mod time;

pub use event::{AdvReport, Anchor, ChipInfo, Fault, LinkStatus, Lost, PairingEvent, PairingStep, RadioEvent, Reason, ResetCause, Snapshot};
pub use gatt::{AttRef, CharDecl, CharRef, Check, Permission, Props, ServerAttr, ServerTable, ServiceDecl, ServiceRef, Write, Writes};
pub use op::{BondOp, Cccd, Digits, DiscoverWhat, Failure, FailureKind, Op, OpKind, Outcome, Refusal, SixDigits, WriteAnswer, WriteAsk, WriteAt};
pub use schedule::{
    Activities, Admitted, Capabilities, CentralSlot, Change, Exclusion, GattLimits, ParamAnswer, RoleSet, SchedKind, Schedule,
};
pub use time::{Instant, Micros, Millis, Uptime};

pub use bt_hci;
pub use bt_hci::param::{AddrKind, BdAddr, ConnHandle, CoreSpecificationVersion, DisconnectReason, Duration, LeConnRole};
pub use bt_hci::uuid::BluetoothUuid;

use core::fmt;
use core::num::NonZeroU16;

/// The most links any driver reports; a chip's own limit is [`Capabilities::max_links`].
pub const MAX_LINKS: usize = 8;

/// `None` past the largest connection handle (Core Vol 4 Part E 5.4.2).
fn conn_handle(raw: u16) -> Option<ConnHandle> {
    (raw <= 0x0EFF).then(|| ConnHandle::new(raw))
}

/// An accepted operation, until its terminal [`RadioEvent::Done`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OpId(pub u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PeerAddr {
    pub kind: AddrKind,
    pub addr: BdAddr,
}

impl PeerAddr {
    /// The bytes a bond would list the peer under: none for a private address, whose two top bits
    /// are not `11` (Bluetooth Core, Vol 6 Part B, 1.3.2), or the zeros of a link never seen to
    /// connect.
    #[must_use]
    pub fn identity(&self) -> Option<BdAddr> {
        let private = self.kind == AddrKind::RANDOM && self.addr.raw()[5] >> 6 != 0b11;
        (!private && self.addr != BdAddr::new([0; 6])).then_some(self.addr)
    }
}

/// Up to `N` bytes held inline.
#[derive(Clone, Copy)]
pub struct Bytes<const N: usize> {
    len: u8,
    data: [u8; N],
}

impl<const N: usize> Bytes<N> {
    pub const EMPTY: Self = Self { len: 0, data: [0; N] };

    /// `None` if `bytes` is longer than `N`.
    #[must_use]
    pub fn new(bytes: &[u8]) -> Option<Self> {
        let len = u8::try_from(bytes.len()).ok().filter(|&l| usize::from(l) <= N)?;
        let mut data = [0; N];
        data[..bytes.len()].copy_from_slice(bytes);
        Some(Self { len, data })
    }

    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.data[..usize::from(self.len)]
    }
}

impl<const N: usize> PartialEq for Bytes<N> {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<const N: usize> Eq for Bytes<N> {}

impl<const N: usize> fmt::Debug for Bytes<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}

/// The ATT MTU a [`Payload`] is sized for.
pub const ATT_MAX_MTU: usize = 247;
/// The longest attribute value [`ATT_MAX_MTU`] carries, after the opcode and handle (Core Vol 3
/// Part F §3.2.9).
pub const ATT_MAX_VALUE: usize = ATT_MAX_MTU - 3;
/// An attribute value.
pub type Payload = Bytes<ATT_MAX_VALUE>;

/// Legacy advertising or scan response data (Core Vol 6 Part B §2.3).
pub type AdvData = Bytes<31>;

/// A connection interval, in its 1.25 ms units.
pub type Interval = Duration<1_250>;

/// A supervision timeout, in its 10 ms units.
pub type Timeout = Duration<10_000>;

/// Advertising and scan timing, and connection event length, in 0.625 ms units.
pub type Slots = Duration<625>;

/// Connection parameters asked for, always ones Core 6.0 Vol 4 Part E §7.8.12 and Vol 6 Part B
/// §4.5.1–§4.5.2 allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConnParams {
    interval_min: u16,
    interval_max: u16,
    latency: u16,
    timeout: u16,
    ce_len: NonZeroU16,
}

impl ConnParams {
    /// In [`Interval`], [`Timeout`] and [`Slots`] units; `None` for parameters the specification
    /// doesn't allow, or an event length of 0.
    #[must_use]
    pub const fn new(interval_min: u16, interval_max: u16, latency: u16, timeout: u16, ce_len: u16) -> Option<Self> {
        let Some(ce_len) = NonZeroU16::new(ce_len) else { return None };
        let supervised = timeout as u32 * 4 > (1 + latency as u32) * interval_max as u32;
        if 6 <= interval_min && interval_min <= interval_max && interval_max <= 3_200 && latency < 500 && 10 <= timeout && timeout <= 3_200 && supervised {
            Some(Self { interval_min, interval_max, latency, timeout, ce_len })
        } else {
            None
        }
    }

    #[must_use]
    pub const fn interval_min(&self) -> Interval {
        Interval::from_u16(self.interval_min)
    }

    #[must_use]
    pub const fn interval_max(&self) -> Interval {
        Interval::from_u16(self.interval_max)
    }

    #[must_use]
    pub const fn latency(&self) -> u16 {
        self.latency
    }

    #[must_use]
    pub const fn timeout(&self) -> Timeout {
        Timeout::from_u16(self.timeout)
    }

    #[must_use]
    pub const fn ce_len(&self) -> Slots {
        Slots::from_u16(self.ce_len.get())
    }
}

/// A link's parameters as granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LinkParams {
    pub interval: Interval,
    pub latency: u16,
    pub timeout: Timeout,
}

/// What a peer asked for in a connection parameter request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParamRange {
    pub interval_min: Interval,
    pub interval_max: Interval,
    pub latency: u16,
    pub timeout: Timeout,
}

impl ParamRange {
    /// Whether a link already running `p` gives what was asked: its interval in the range, its
    /// latency and supervision timeout no more than asked.
    #[must_use]
    pub fn holds(&self, p: &LinkParams) -> bool {
        (self.interval_min.as_u16()..=self.interval_max.as_u16()).contains(&p.interval.as_u16())
            && p.latency <= self.latency
            && p.timeout.as_u16() <= self.timeout.as_u16()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AdvParams {
    pub interval: AdvInterval,
    /// Whose connection the advertising takes; `None` for advertising that takes none.
    pub admits: Option<Admits>,
}

impl AdvParams {
    #[must_use]
    pub const fn connectable(&self) -> bool {
        self.admits.is_some()
    }

    /// Whether the chip's whitelist decides who may connect.
    #[must_use]
    pub const fn filters(&self) -> bool {
        matches!(self.admits, Some(Admits::Bonded))
    }

    /// Whether only bonded centrals may connect, all of them or one.
    #[must_use]
    pub const fn bonded_only(&self) -> bool {
        matches!(self.admits, Some(Admits::Bonded | Admits::One(_)))
    }
}

/// How often advertising goes out, always an interval Core 6.0 Vol 4 Part E §7.8.5 allows; whom
/// it admits is the planner's choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AdvInterval {
    min: u16,
    max: u16,
}

impl AdvInterval {
    /// In [`Slots`]; `None` for an interval the specification doesn't allow.
    #[must_use]
    pub const fn new(min: u16, max: u16) -> Option<Self> {
        if 0x20 <= min && min <= max && max <= 0x4000 {
            Some(Self { min, max })
        } else {
            None
        }
    }

    #[must_use]
    pub const fn min(&self) -> Slots {
        Slots::from_u16(self.min)
    }

    #[must_use]
    pub const fn max(&self) -> Slots {
        Slots::from_u16(self.max)
    }

    /// Advertising at this interval that takes `admits`' connections.
    #[must_use]
    pub const fn admitting(self, admits: Admits) -> AdvParams {
        AdvParams { interval: self, admits: Some(admits) }
    }
}

/// Whose connection connectable advertising takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Admits {
    /// Any central's, which finds this device by its name: one with no bond can connect and pair.
    Anyone,
    /// Only a bonded central's, which knows this device already: the chip answers no other.
    Bonded,
    /// Only this central's: directed advertising, which carries no name and draws no scan requests.
    One(PeerAddr),
}

/// A scan's duty: every `interval`, listen for `window`; always one Core 6.0 Vol 4 Part E §7.8.10
/// allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScanDuty {
    interval: u16,
    window: u16,
}

impl ScanDuty {
    /// In [`Slots`]; `None` for a duty the specification doesn't allow, such as a window longer
    /// than its interval.
    #[must_use]
    pub const fn new(interval: u16, window: u16) -> Option<Self> {
        if 4 <= window && window <= interval && interval <= 0x4000 {
            Some(Self { interval, window })
        } else {
            None
        }
    }

    #[must_use]
    pub const fn interval(&self) -> Slots {
        Slots::from_u16(self.interval)
    }

    #[must_use]
    pub const fn window(&self) -> Slots {
        Slots::from_u16(self.window)
    }
}

/// A scan; it ends with [`RadioEvent::ScanDone`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScanParams {
    pub duty: ScanDuty,
    pub active: bool,
    pub duration: Millis,
}

/// Implemented by each chip driver.
///
/// Every accepted operation reaches a terminal outcome by [`Capabilities::op_deadline`], every
/// chip packet becomes exactly one [`RadioEvent`], and no call holds the executor while the chip
/// works on air.
#[allow(async_fn_in_trait, reason = "single-threaded executor; no Send bound is wanted")]
pub trait Radio {
    /// Fixed once `start` returns.
    fn capabilities(&self) -> &Capabilities;

    fn schedule(&self) -> &dyn Schedule;

    /// Reset, configure and register `server`. The chip's own report that it is up, for this
    /// start, is consumed here and answered as the return value, never passed on by
    /// [`Radio::next`] as well: a [`RadioEvent::Ready`] means a boot nobody asked for.
    ///
    /// # Errors
    ///
    /// The chip did not come up, or refused the table.
    async fn start(&mut self, server: &ServerTable) -> Result<ChipInfo, Fault>;

    /// Accepted or refused at once; completion arrives as an event.
    ///
    /// # Errors
    ///
    /// The chip refused the operation without starting it.
    async fn submit(&mut self, op: Op) -> Result<OpId, Refusal>;

    async fn next(&mut self) -> RadioEvent;

    /// The chip's own account of its links, for resync and audit.
    ///
    /// # Errors
    ///
    /// The chip did not answer.
    async fn snapshot(&mut self) -> Result<Snapshot, Fault>;
}
