//! What each packet from the BlueNRG-2 tells the core.

use bluenrg2::{gap_proc, BleStatus, BootReason, Event, PairingStatus, VendorEvent};
use wrist_ble::{
    AttRef, ChipInfo, ConnHandle, Failure, FailureKind, LeConnRole, LinkParams, LinkStatus, Lost, Micros, PairingEvent, PairingStep, ParamRange, Payload,
    PeerAddr, RadioEvent, Reason, ResetCause, SixDigits, WriteAt, MAX_LINKS,
};

use crate::client::{self, Piece, MAX_PIECES};
use crate::gatt::Handles;

/// A peripheral's request for new parameters, kept until it is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub link: ConnHandle,
    pub identifier: u8,
    pub range: ParamRange,
}

/// What a packet tells the driver beyond the core's event.
#[derive(Clone, Copy, Debug, Default)]
pub struct Aside {
    pub gatt: Option<(ConnHandle, [Option<Piece>; MAX_PIECES])>,
    pub read: Option<Payload>,
    pub connect_ended: Option<bluenrg2::BleStatus>,
}

/// The chip's packets as the core's events, keeping what ST's events leave out: the links
/// centrals hold, for their roles, and the local server's handles, for a write.
#[derive(Clone, Copy, Debug, Default)]
pub struct Translator {
    /// The chip's identity once a start has read it; until then a boot is a reset from power-on.
    pub info: Option<ChipInfo>,
    /// The links centrals hold.
    phones: [Option<ConnHandle>; MAX_LINKS],
    server: Option<Handles>,
    /// The links this device holds as the central.
    centrals: [Option<ConnHandle>; MAX_LINKS],
    /// The last request of each peripheral, until it is answered or its link goes.
    requests: [Option<Request>; MAX_LINKS],
    /// The link the last disconnection took down, and the role it was held in.
    gone: Option<(ConnHandle, LeConnRole)>,
    aside: Aside,
}

impl Translator {
    #[must_use]
    pub const fn new(info: ChipInfo) -> Self {
        Self {
            info: Some(info),
            phones: [None; MAX_LINKS],
            server: None,
            centrals: [None; MAX_LINKS],
            requests: [None; MAX_LINKS],
            gone: None,
            aside: Aside { gatt: None, read: None, connect_ended: None },
        }
    }

    /// The role `link` is held in, or was until the last disconnection took it down.
    #[must_use]
    pub fn held_as(&self, link: ConnHandle) -> Option<LeConnRole> {
        self.role(link).or_else(|| self.gone.filter(|&(l, _)| l == link).map(|(_, role)| role))
    }

    /// A snapshot found only `links`, in the roles it gives them.
    pub fn resynced(&mut self, links: &[Option<LinkStatus>]) {
        self.phones = [None; MAX_LINKS];
        for (slot, l) in self.phones.iter_mut().zip(links.iter().flatten().filter(|l| l.role == LeConnRole::Peripheral)) {
            *slot = Some(l.link);
        }
        self.centrals = [None; MAX_LINKS];
        for (slot, l) in self.centrals.iter_mut().zip(links.iter().flatten().filter(|l| l.role == LeConnRole::Central)) {
            *slot = Some(l.link);
        }
        let held = |link: ConnHandle| links.iter().flatten().any(|l| l.link == link);
        for r in &mut self.requests {
            *r = r.filter(|r| held(r.link));
        }
    }

    /// The role this device holds `link` in, of the links it has seen come up.
    #[must_use]
    pub fn role(&self, link: ConnHandle) -> Option<LeConnRole> {
        if self.phones.contains(&Some(link)) {
            Some(LeConnRole::Peripheral)
        } else if self.centrals.contains(&Some(link)) {
            Some(LeConnRole::Central)
        } else {
            None
        }
    }

    /// The peripheral's request on `link` waiting for its answer.
    #[must_use]
    pub fn request(&self, link: ConnHandle) -> Option<Request> {
        self.requests.iter().flatten().find(|r| r.link == link).copied()
    }

    /// What the last packet told the driver beyond its event.
    pub fn aside(&mut self) -> Aside {
        core::mem::take(&mut self.aside)
    }

    fn forget(&mut self, link: ConnHandle) {
        for c in self.phones.iter_mut().chain(&mut self.centrals) {
            if *c == Some(link) {
                *c = None;
            }
        }
        for r in &mut self.requests {
            if r.is_some_and(|r| r.link == link) {
                *r = None;
            }
        }
    }

    /// The local server as the chip built it, until the chip next boots.
    pub fn serve(&mut self, server: Handles) {
        self.server = Some(server);
    }

    #[must_use]
    pub fn server(&self) -> Option<&Handles> {
        self.server.as_ref()
    }

    /// `None` for a command's reply, which belongs to the operation that sent it, for a write
    /// outside the local server, and for the events the core has no use for.
    pub fn event(&mut self, packet: &[u8]) -> Option<RadioEvent> {
        let e = match bluenrg2::parse(packet) {
            Event::CommandComplete { .. } | Event::CommandStatus { .. } | Event::LeAdvertisingReport { .. } => return None,
            Event::LeConnectionComplete { handle: link, role, peer, timing, .. } => {
                self.forget(link);
                self.gone = self.gone.filter(|&(l, _)| l != link);
                let held = if role == LeConnRole::Peripheral { &mut self.phones } else { &mut self.centrals };
                if let Some(free) = held.iter_mut().find(|c| c.is_none()) {
                    *free = Some(link);
                }
                let params = timing.map(|t| LinkParams { interval: t.conn_interval, latency: t.peripheral_latency, timeout: t.supervision_timeout });
                RadioEvent::LinkUp { link, role, peer: PeerAddr { kind: peer.kind, addr: peer.addr }, params }
            }
            // No connection formed: the attempt under way ends with the chip's status.
            Event::LeConnectionFailed { status, .. } => {
                self.aside.connect_ended = Some(status);
                return None;
            }
            Event::LeConnectionUpdateComplete { handle, conn_interval, peripheral_latency, supervision_timeout, .. } => {
                RadioEvent::Params { link: handle, result: Ok(LinkParams { interval: conn_interval, latency: peripheral_latency, timeout: supervision_timeout }) }
            }
            Event::LeConnectionUpdateFailed { handle, status, .. } => {
                RadioEvent::Params { link: handle, result: Err(failure(FailureKind::PeerRejected, status.into_inner())) }
            }
            Event::DisconnectionComplete { handle: link, status: BleStatus::SUCCESS, reason, .. } => {
                self.gone = self.role(link).map(|role| (link, role));
                self.forget(link);
                RadioEvent::LinkDown { link, reason: Reason(reason.into_inner()) }
            }
            e @ (Event::EncryptionChange { status, .. } | Event::EncryptionKeyRefresh { status, .. }) => {
                let (link, on) = e.encryption()?;
                RadioEvent::Encryption { link, on: if status == BleStatus::SUCCESS { Ok(on) } else { Err(Reason(status.into_inner())) } }
            }
            Event::LeDataLengthChange { handle, max_tx_octets, max_tx_time, max_rx_octets, max_rx_time, .. } => RadioEvent::DataLength {
                link: handle,
                tx: max_tx_octets,
                rx: max_rx_octets,
                tx_time: Micros(u32::from(max_tx_time)),
                rx_time: Micros(u32::from(max_rx_time)),
            },
            Event::Vendor(e) => self.vendor(e)?,
            Event::LeUnknown { subevent_code, .. } => RadioEvent::Unknown { raw_code: u16::from_be_bytes([0x3E, subevent_code]) },
            Event::LeLongTermKeyRequest { .. } => RadioEvent::Unknown { raw_code: 0x3E05 },
            // A packet no decoder can read is one the driver drops.
            Event::Malformed(_) => RadioEvent::EventsLost(Lost::Malformed),
            // Another event, or a disconnection that failed.
            _ => RadioEvent::Unknown { raw_code: packet.get(1).map_or(0, |&c| u16::from(c)) },
        };
        Some(e)
    }

    fn vendor(&mut self, e: VendorEvent) -> Option<RadioEvent> {
        Some(match e {
            // Whatever the reason, the chip's links are gone; `wrist_ble::Radio::start` consumes a start's own boot.
            VendorEvent::BlueInitialized { reason, .. } => {
                self.phones = [None; MAX_LINKS];
                self.server = None;
                self.centrals = [None; MAX_LINKS];
                self.requests = [None; MAX_LINKS];
                self.gone = None;
                RadioEvent::ChipReset(match reason {
                    Some(BootReason::STARTED) => return Some(self.info.map_or(RadioEvent::ChipReset(ResetCause::PowerOn), RadioEvent::Ready)),
                    Some(BootReason::WATCHDOG) => ResetCause::Watchdog,
                    Some(BootReason::LOCKUP) => ResetCause::Lockup,
                    Some(BootReason::BROWNOUT) => ResetCause::Brownout,
                    Some(BootReason::CRASH) => ResetCause::Crash,
                    Some(r) if r.is_updater() => ResetCause::Updater,
                    _ => ResetCause::Other,
                })
            }
            VendorEvent::EventsLost { .. } => RadioEvent::EventsLost(Lost::Chip),
            VendorEvent::NumericComparison { handle, value, .. } => RadioEvent::Pairing(PairingEvent { link: handle, step: PairingStep::Numeric(SixDigits::from_low_digits(value.get())) }),
            VendorEvent::PassKeyRequest { handle, .. } => RadioEvent::Pairing(PairingEvent { link: handle, step: PairingStep::PasskeyWanted }),
            VendorEvent::PairingComplete { handle, status, reason, .. } => {
                let step = match status {
                    PairingStatus::SUCCESS => PairingStep::Complete,
                    PairingStatus::TIMEOUT => PairingStep::TimedOut,
                    PairingStatus::LTK_MISSING_LOCAL => PairingStep::LocalKeyMissing,
                    PairingStatus::LTK_MISSING_PEER => PairingStep::PeerKeyMissing,
                    _ => PairingStep::Failed(reason.map(|r| Reason(r.into_inner()))),
                };
                RadioEvent::Pairing(PairingEvent { link: handle, step })
            }
            VendorEvent::BondLost => RadioEvent::BondLost,
            VendorEvent::ExchangeMtuResponse { handle, server_mtu, .. } => RadioEvent::Mtu(handle, server_mtu),
            VendorEvent::AttributeModified { handle, attr, offset, more, data, .. } => self.server.as_ref()?.written(handle, attr, offset, more, data)?,
            VendorEvent::WritePermitRequest { handle, attr, data, .. } => self.server.as_ref()?.asked(handle, attr, WriteAt::Value, data)?,
            VendorEvent::PrepareWritePermitRequest { handle, attr, data, .. } => self.server.as_ref()?.asked(handle, attr, WriteAt::Queued, data)?,
            VendorEvent::L2capUpdateResponse { handle, accepted, .. } => RadioEvent::ParamsAnswered { link: handle, accepted },
            VendorEvent::L2capProcTimeout { handle, .. } => RadioEvent::ParamsUnanswered { link: handle },
            VendorEvent::L2capUpdateRequest { handle, identifier, interval_min, interval_max, latency, timeout, .. } => {
                let range = ParamRange { interval_min, interval_max, latency, timeout };
                self.requests.iter_mut().for_each(|r| *r = r.filter(|r| r.link != handle));
                if let Some(free) = self.requests.iter_mut().find(|r| r.is_none()) {
                    *free = Some(Request { link: handle, identifier, range });
                }
                RadioEvent::PeerParamRequest { link: handle, range }
            }
            VendorEvent::Notification { handle, attr, value, .. } => {
                Payload::new(value).map_or(RadioEvent::EventsLost(Lost::TooLong), |data| RadioEvent::Notification { link: handle, att: AttRef(attr), data })
            }
            VendorEvent::GapProcComplete { procedure: gap_proc::GENERAL_DISCOVERY, .. } => RadioEvent::ScanDone,
            VendorEvent::GapProcComplete { procedure, status, .. } => {
                if procedure == gap_proc::DIRECT_CONNECTION {
                    self.aside.connect_ended = Some(status);
                }
                return None;
            }
            e @ (VendorEvent::FindByTypeValueResponse { .. }
            | VendorEvent::ReadByTypeResponse { .. }
            | VendorEvent::FindInfoResponse { .. }
            | VendorEvent::ReadResponse { .. }
            | VendorEvent::GattErrorResponse { .. }
            | VendorEvent::GattProcComplete { .. }
            | VendorEvent::GattProcTimeout { .. }) => {
                if let (Some(link), pieces) = client::pieces(&e) {
                    self.aside.gatt = Some((link, pieces));
                    self.aside.read = client::value(&e);
                }
                return None;
            }
            e @ VendorEvent::Unknown { .. } => {
                client::broken(&e).map_or(RadioEvent::Unknown { raw_code: e.code() }, |link| RadioEvent::LinkBroken { link })
            }
            VendorEvent::SlaveSecurityInitiated | VendorEvent::TxPoolAvailable { .. } | VendorEvent::ServerConfirmation { .. } => return None,
            e => RadioEvent::Unknown { raw_code: e.code() },
        })
    }
}

fn failure(kind: FailureKind, native: u8) -> Failure {
    Failure { kind, native: u16::from(native) }
}
